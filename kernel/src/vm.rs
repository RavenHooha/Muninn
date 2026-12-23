//! Ring 3's virtual memory: the kernel half of `VirtualAlloc`,
//! `VirtualFree`, `VirtualProtect`, `VirtualQuery`, `MapViewOfFile` and
//! `GetWriteWatch`.
//!
//! `vad.rs` keeps the map - which ranges are reserved, which pages are
//! committed, with what protection. This file makes the page tables agree
//! with it, takes faults, and keeps the count of memory promised.
//!
//! **The address space.** A process has one top-level slot, 512 GiB
//! starting at `USER_BASE` (8 TiB). The loader keeps three fixed stretches
//! of it - the image, the shim, the old heaps and the window views in the
//! first 160 MiB; the card's window, the libraries and the thread slots
//! from 1 GiB to 6 GiB; and the import traps in the last 4 GiB - and
//! everything between is the map's to hand out: about 503 GiB, in two
//! pieces. Windows gives a program 128 TiB; 503 GiB is far beyond what a
//! game reserves (Unity's largest single reservation is 4 GiB) and costs
//! nothing to have, and growing past one slot would mean a second
//! top-level entry per process - possible later, not needed now.
//!
//! **Committing is a promise, not a frame.** A committed page gets its
//! frame the first time it is touched: the fault lands here, the page is
//! looked up, and a zeroed frame is mapped. That is what Windows does
//! (a commit charges the commit limit; the working set grows on touch),
//! and it is what lets a program commit generously - a heap committing a
//! run, a thread stack, a 256 MiB pool it fills slowly - without the
//! machine paying for pages nobody reads. The promise is still kept: a
//! commit is refused unless the free frames cover every page committed
//! and not yet touched across the machine, so a touch never finds the
//! cupboard bare. There is no paging file, so the commit limit is the
//! memory there is.
//!
//! The kernel touching a program's memory goes through `user::readable`
//! and `user::writable`, which ask `probe` here and so fault pages in
//! too; a kernel access that skips those and lands on an untouched page
//! is resolved by the same fault path, from ring 0.
//!
//! **Protection is the page table's.** Readable pages are present and
//! user-accessible, writable ones writable, and only executable ones lack
//! the no-execute bit. A page that may not be touched at all - NOACCESS,
//! or a guard page - keeps its frame but loses the user bit, so ring 3
//! faults on it and the kernel can still copy it if asked. A guard page
//! faults once: the fault clears the guard, and the program is handed
//! STATUS_GUARD_PAGE_VIOLATION.
//!
//! **Locking.** One lock per process, held with preemption off and never
//! across anything that touches a program's memory or waits for another
//! core: the fault handler takes it with interrupts off, so a holder that
//! waited for a TLB shootdown would wait for a core that is waiting for
//! it. Mappings are taken away under the lock; every core is told after
//! it is dropped; frames go back only after that.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, Mapper, Page, PageTableFlags as F, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::process::{AddressSpace, Process, SHARED, SLOT_SIZE, USER_BASE};
use crate::vad::{self, Error, Info, Query, Space, State, GRANULE, PAGE};

/// The system call: `vm(op, a, b, c, d)`.
pub const SYS_VM: u64 = 70;

pub const OP_ALLOC: u64 = 0;
pub const OP_FREE: u64 = 1;
pub const OP_PROTECT: u64 = 2;
pub const OP_QUERY: u64 = 3;
pub const OP_VIEW: u64 = 4;
pub const OP_UNVIEW: u64 = 5;
pub const OP_STATS: u64 = 6;
pub const OP_WATCH: u64 = 7;

/// A failure, as the Win32 error in the low half of this.
pub const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_ADDRESS: u32 = 487;
const ERROR_MAPPED_ALIGNMENT: u32 = 1132;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;
const ERROR_COMMITMENT_LIMIT: u32 = 1455;
const ERROR_NOACCESS: u32 = 998;

/// What a process's lock guards: the map, and the guard pages set on the
/// loader's ranges (a thread stack, say), which have no region to carry
/// the mark.
pub struct Vm {
    pub space: Space,
    guards: Vec<(u64, u32)>,
}

impl Vm {
    pub fn new() -> Vm {
        let low_end = crate::user::PE_VIEWS + crate::user::PE_VIEW_SPAN;
        let threads_end = crate::user::PE_THREADS
            + crate::user::PE_MAX_THREADS * crate::user::PE_THREAD_SLOT;
        let system = [
            (USER_BASE, low_end),
            (crate::gpu::MEMORY_AT, threads_end),
            (crate::user::PE_TRAPS, USER_BASE + SLOT_SIZE),
        ];
        Vm { space: Space::new(USER_BASE, USER_BASE + SLOT_SIZE, &system), guards: Vec::new() }
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

/// The lock, with preemption held off for as long as it is held. The
/// guard drops before the preemption hold does: fields drop in order.
struct Held<'a> {
    vm: spin::MutexGuard<'a, Vm>,
    _np: crate::thread::NoPreempt,
}

fn hold(p: &Process) -> Held<'_> {
    let np = crate::thread::NoPreempt::new();
    Held { vm: p.vm.lock(), _np: np }
}

/// Whether this process's tables are the ones loaded, which every page
/// table change here needs: they are made through the live tables.
fn live(p: &Process) -> bool {
    Cr3::read().0 == p.space.frame()
}

// ---- the count of what has been promised -----------------------------

/// Pages committed across the machine and not yet given a frame. A
/// commit is refused when the free frames would not cover these.
static UNBACKED: AtomicU64 = AtomicU64::new(0);

/// Frames kept back from the promise for the kernel's own needs: page
/// tables, buffers, the heap.
const SLACK_PAGES: u64 = 8192;

fn free_pages() -> u64 {
    crate::memory::frame_stats().0 / PAGE
}

fn charge(p: &Process, pages: u64) -> bool {
    if pages == 0 {
        return true;
    }
    let free = free_pages();
    let mut u = UNBACKED.load(Ordering::Relaxed);
    loop {
        if u + pages + SLACK_PAGES > free {
            return false;
        }
        match UNBACKED.compare_exchange(u, u + pages, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => break,
            Err(now) => u = now,
        }
    }
    p.vm_unbacked.fetch_add(pages, Ordering::Relaxed);
    true
}

fn sub(counter: &AtomicU64, pages: u64) {
    let mut v = counter.load(Ordering::Relaxed);
    while let Err(now) =
        counter.compare_exchange(v, v.saturating_sub(pages), Ordering::AcqRel, Ordering::Relaxed)
    {
        v = now;
    }
}

fn uncharge(p: &Process, pages: u64) {
    sub(&UNBACKED, pages);
    sub(&p.vm_unbacked, pages);
}

/// A process is gone: whatever it had promised and never touched is
/// promised no longer. Its frames go with its tables.
pub fn forget(p: &Process) {
    sub(&UNBACKED, p.vm_unbacked.swap(0, Ordering::AcqRel));
}

// ---- page tables -------------------------------------------------------

const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
const NX: u64 = 1 << 63;

/// The level-one entry for an address in the live tables, or - where a
/// table above it is missing - the first address the next table could
/// cover, so a walk can step over the hole in one go.
fn leaf(at: u64) -> Result<*mut u64, u64> {
    let off = crate::memory::phys_offset().as_u64();
    let mut table = Cr3::read().0.start_address().as_u64();
    for shift in [39u32, 30, 21] {
        let index = (at >> shift) & 0x1FF;
        let e = unsafe { core::ptr::read_volatile((off + table + index * 8) as *const u64) };
        let span = 1u64 << shift;
        if e & PRESENT == 0 || (shift != 39 && e & (1 << 7) != 0) {
            return Err((at & !(span - 1)) + span);
        }
        table = e & ADDRESS;
    }
    Ok((off + table + ((at >> 12) & 0x1FF) * 8) as *mut u64)
}

fn entry(at: u64) -> u64 {
    match leaf(at) {
        Ok(p) => unsafe { core::ptr::read_volatile(p) },
        Err(_) => 0,
    }
}

/// The page table bits for a protection. Pages that may not be touched
/// keep `PRESENT` without `USER`, which ring 3 faults on.
fn flags_for(protect: u32) -> F {
    let mut f = F::PRESENT;
    if vad::can_read(protect) || vad::can_execute(protect) {
        f |= F::USER_ACCESSIBLE;
    }
    if vad::can_write(protect) {
        f |= F::WRITABLE;
    }
    if !vad::can_execute(protect) {
        f |= F::NO_EXECUTE;
    }
    if protect & vad::PAGE_NOCACHE != 0 {
        f |= F::NO_CACHE;
    }
    f
}

/// What a present entry allows, as a protection.
fn protect_of(e: u64) -> u32 {
    if e & USER == 0 {
        return vad::PAGE_NOACCESS;
    }
    match (e & WRITABLE != 0, e & NX != 0) {
        (true, true) => vad::PAGE_READWRITE,
        (true, false) => vad::PAGE_EXECUTE_READWRITE,
        (false, true) => vad::PAGE_READONLY,
        (false, false) => vad::PAGE_EXECUTE_READ,
    }
}

/// Maps a zeroed frame at a page that has none.
fn map_fresh(at: u64, flags: F) -> bool {
    let mut frames = crate::memory::GlobalFrames;
    let Some(frame) = frames.allocate_frame() else { return false };
    unsafe {
        core::ptr::write_bytes(
            (crate::memory::phys_offset() + frame.start_address().as_u64()).as_mut_ptr::<u8>(),
            0,
            PAGE as usize,
        );
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        match m.map_to_with_table_flags(
            Page::<Size4KiB>::containing_address(VirtAddr::new(at)),
            frame,
            flags,
            AddressSpace::parent_flags(),
            &mut frames,
        ) {
            Ok(f) => {
                f.flush();
                true
            }
            Err(_) => {
                frames.deallocate_frame(frame);
                false
            }
        }
    }
}

/// Maps a frame somebody else owns, marked so the process ending leaves it.
fn map_shared(at: u64, frame: PhysFrame<Size4KiB>, flags: F) -> bool {
    let mut frames = crate::memory::GlobalFrames;
    unsafe {
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        m.map_to_with_table_flags(
            Page::<Size4KiB>::containing_address(VirtAddr::new(at)),
            frame,
            flags | SHARED,
            AddressSpace::parent_flags(),
            &mut frames,
        )
        .map(|f| f.flush())
        .is_ok()
    }
}

/// Takes away every mapping in `[from, to)`. Frames that were the
/// process's own are added to `freed`, to go back once every core has
/// been told; shared ones are left to their owner. Returns how many
/// entries went.
fn clear(from: u64, to: u64, freed: &mut Vec<PhysFrame<Size4KiB>>) -> u64 {
    let mut at = from;
    let mut n = 0;
    while at < to {
        match leaf(at) {
            Err(next) => at = next,
            Ok(p) => {
                let e = unsafe { core::ptr::read_volatile(p) };
                if e & PRESENT != 0 {
                    if e & SHARED.bits() == 0 {
                        freed.push(PhysFrame::containing_address(PhysAddr::new(e & ADDRESS)));
                    }
                    unsafe { core::ptr::write_volatile(p, 0) };
                    n += 1;
                }
                at += PAGE;
            }
        }
    }
    n
}

/// Gives every present page in `[from, to)` new permissions, keeping its
/// frame, its shared mark and what the processor recorded about it.
/// Returns how many changed.
fn reflag(from: u64, to: u64, flags: F) -> u64 {
    let keep = ADDRESS | ACCESSED | DIRTY | SHARED.bits();
    let mut at = from;
    let mut n = 0;
    while at < to {
        match leaf(at) {
            Err(next) => at = next,
            Ok(p) => {
                let e = unsafe { core::ptr::read_volatile(p) };
                if e & PRESENT != 0 {
                    let want = (e & keep) | flags.bits();
                    if want != e {
                        unsafe { core::ptr::write_volatile(p, want) };
                        n += 1;
                    }
                }
                at += PAGE;
            }
        }
    }
    n
}

fn present_in(from: u64, to: u64) -> u64 {
    let mut at = from;
    let mut n = 0;
    while at < to {
        match leaf(at) {
            Err(next) => at = next,
            Ok(p) => {
                if unsafe { core::ptr::read_volatile(p) } & PRESENT != 0 {
                    n += 1;
                }
                at += PAGE;
            }
        }
    }
    n
}

/// Every core told that `[from, to)` changed. A few pages one at a time;
/// more than that, everything cached under the process's tag.
fn tell_everyone(p: &Process, from: u64, to: u64) {
    let pages = (to - from) / PAGE;
    if pages <= 16 {
        let mut at = from;
        while at < to {
            crate::tlb::page_changed(at);
            at += PAGE;
        }
    } else if p.space.tag() != 0 {
        crate::tlb::abandon(p.space.tag());
    } else {
        crate::tlb::everything();
    }
}

fn give_back(frames: Vec<PhysFrame<Size4KiB>>) {
    let mut g = crate::memory::GlobalFrames;
    for f in frames {
        unsafe { g.deallocate_frame(f) };
    }
}

// ---- the calls ---------------------------------------------------------

fn win32(e: Error) -> u32 {
    e.win32()
}

/// Gives a committed page its frame, and the promise its due.
fn materialize(p: &Process, at: u64, protect: u32) -> bool {
    if !map_fresh(at, flags_for(protect)) {
        return false;
    }
    uncharge(p, 1);
    true
}

/// `VirtualAlloc`. Returns where, or a Win32 error.
pub fn allocate(p: &Process, at: u64, size: u64, kind: u32, protect: u32) -> Result<u64, u32> {
    use vad::*;
    let known = MEM_COMMIT | MEM_RESERVE | MEM_RESET | MEM_RESET_UNDO | MEM_TOP_DOWN
        | MEM_WRITE_WATCH | MEM_LARGE_PAGES;
    if kind & !known != 0 || size == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if kind & (MEM_RESET | MEM_RESET_UNDO) != 0 {
        // The contents may be thrown away, and keeping them is a way of
        // throwing nothing away: the range only has to be committed.
        if kind & (MEM_COMMIT | MEM_RESERVE) != 0 || at == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let vm = hold(p);
        let r = vm.vm.space.region_at(at).ok_or(ERROR_INVALID_ADDRESS)?;
        let to = (at + size).next_multiple_of(PAGE).min(r.end());
        if r.committed_in(at & !(PAGE - 1), to) != (to - (at & !(PAGE - 1))) / PAGE {
            return Err(ERROR_INVALID_ADDRESS);
        }
        return Ok(at & !(PAGE - 1));
    }
    if kind & (MEM_COMMIT | MEM_RESERVE) == 0 || !valid_protect(protect) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if kind & MEM_LARGE_PAGES != 0 {
        // Windows asks for a privilege a program has to be granted;
        // nobody has been granted it here, and every caller falls back.
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let commit = kind & MEM_COMMIT != 0;
    let reserve = kind & MEM_RESERVE != 0 || at == 0;
    if kind & MEM_WRITE_WATCH != 0 && kind & MEM_RESERVE == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut vm = hold(p);
    if reserve {
        let base = vm.vm.space
            .reserve(if at == 0 { None } else { Some(at) }, size, kind & MEM_TOP_DOWN != 0,
                     MEM_PRIVATE, protect, kind & MEM_WRITE_WATCH != 0, 0)
            .map_err(win32)?;
        if commit {
            let whole = vm.vm.space.region_at(base).map(|r| r.size).unwrap_or(0);
            if !charge(p, whole / PAGE) {
                let _ = vm.vm.space.release(base, 0);
                return Err(ERROR_COMMITMENT_LIMIT);
            }
            vm.vm.space.commit(base, whole, protect).map_err(win32)?;
        }
        return Ok(base);
    }

    // Committing inside a reservation that exists.
    let from = at & !(PAGE - 1);
    let to = at.checked_add(size).ok_or(ERROR_INVALID_PARAMETER)?.next_multiple_of(PAGE);
    let r = vm.vm.space.region_at(from).ok_or(ERROR_INVALID_ADDRESS)?;
    if to > r.end() || r.kind != MEM_PRIVATE {
        return Err(ERROR_INVALID_ADDRESS);
    }
    let newly = (to - from) / PAGE - r.committed_in(from, to);
    if !charge(p, newly) {
        return Err(ERROR_COMMITMENT_LIMIT);
    }
    vm.vm.space.commit(from, to - from, protect).map_err(win32)?;
    // Pages that were committed and touched already take the new
    // protection now.
    let changed = reflag(from, to, flags_for(protect));
    drop(vm);
    if changed != 0 {
        tell_everyone(p, from, to);
    }
    Ok(from)
}

/// `VirtualFree`.
pub fn free(p: &Process, at: u64, size: u64, kind: u32) -> Result<(), u32> {
    use vad::*;
    if kind != MEM_RELEASE && kind != MEM_DECOMMIT {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut freed = Vec::new();
    let (lo, hi);
    {
        let mut vm = hold(p);
        let ranges = if kind == MEM_RELEASE {
            let r = vm.vm.space.release(at, size).map_err(win32)?;
            r.runs_in(r.base, r.end())
                .filter(|x| x.2 == State::Committed)
                .map(|x| (x.0, x.1))
                .collect::<Vec<_>>()
        } else {
            vm.vm.space.decommit(at, size).map_err(win32)?
        };
        let committed: u64 = ranges.iter().map(|(a, b)| (b - a) / PAGE).sum();
        let mut present = 0;
        for &(a, b) in &ranges {
            present += clear(a, b, &mut freed);
        }
        uncharge(p, committed.saturating_sub(present));
        lo = ranges.first().map_or(0, |r| r.0);
        hi = ranges.last().map_or(0, |r| r.1);
    }
    if !freed.is_empty() {
        tell_everyone(p, lo, hi);
        give_back(freed);
    }
    Ok(())
}

/// `VirtualProtect`. Returns the protection the first page had.
pub fn protect(p: &Process, at: u64, size: u64, protect: u32) -> Result<u32, u32> {
    if !vad::valid_protect(protect) || size == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let from = at & !(PAGE - 1);
    let to = at.checked_add(size).ok_or(ERROR_INVALID_PARAMETER)?.next_multiple_of(PAGE);
    let mut vm = hold(p);
    let old;
    let changed;
    match vm.vm.space.query(from) {
        Query::Known(info) if info.state != vad::MEM_FREE => {
            old = vm.vm.space.protect(from, to - from, protect).map_err(win32)?;
            changed = reflag(from, to, flags_for(protect));
        }
        Query::System { end, .. } => {
            // One of the loader's ranges: an image, a stack. Every page
            // must be there, as every page of a region must be committed.
            if to > end || present_in(from, to) != (to - from) / PAGE {
                return Err(ERROR_INVALID_ADDRESS);
            }
            let first = entry(from);
            old = match vm.vm.guards.iter().find(|g| g.0 == from) {
                Some(g) => g.1 | vad::PAGE_GUARD,
                None => protect_of(first),
            };
            let mut page = from;
            while page < to {
                vm.vm.guards.retain(|g| g.0 != page);
                if protect & vad::PAGE_GUARD != 0 {
                    vm.vm.guards.push((page, protect & !vad::PAGE_GUARD));
                }
                page += PAGE;
            }
            changed = reflag(from, to, flags_for(protect));
        }
        _ => return Err(ERROR_INVALID_ADDRESS),
    }
    drop(vm);
    if changed != 0 {
        tell_everyone(p, from, to);
    }
    Ok(old)
}

/// `VirtualQuery`.
pub fn query(p: &Process, at: u64) -> Result<Info, u32> {
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let vm = hold(p);
    match vm.vm.space.query(at) {
        Query::Known(info) => Ok(info),
        Query::System { start, end } => Ok(system_info(p, &vm.vm, at, start, end)),
        Query::Outside => Err(ERROR_INVALID_PARAMETER),
    }
}

/// What the page tables say about a page in one of the loader's ranges,
/// as (state, protection, type).
fn describe(e: u64, image: bool, guard: Option<u32>) -> (u32, u32, u32) {
    if e & PRESENT == 0 {
        return (vad::MEM_RESERVE, 0, vad::MEM_PRIVATE);
    }
    let protect = match guard {
        Some(base) => base | vad::PAGE_GUARD,
        None => protect_of(e),
    };
    let kind = if e & SHARED.bits() != 0 {
        vad::MEM_MAPPED
    } else if image {
        vad::MEM_IMAGE
    } else {
        vad::MEM_PRIVATE
    };
    (vad::MEM_COMMIT, protect, kind)
}

/// `VirtualQuery` over the loader's ranges, answered from the page
/// tables: a run of pages that look alike, the image an address is in as
/// its allocation, and the unmapped parts as reserved - they are, by the
/// loader, and nothing may be put there.
/// The image an address is in: the program, a library, or the kernel32
/// shim - which is a flat image rather than a PE, and is kernel32 as far
/// as the program can tell, so it is reported as an image too.
fn image_at(p: &Process, at: u64) -> Option<crate::process::Module> {
    p.module_at(at).or_else(|| {
        let shim = crate::user::PE_SHIM;
        (at >= shim && at < crate::user::HEAP).then_some(crate::process::Module {
            base: shim,
            size: (crate::user::HEAP - shim) as u32,
            functions_rva: 0,
            functions_size: 0,
        })
    })
}

fn system_info(p: &Process, vm: &Vm, at: u64, start: u64, end: u64) -> Info {
    let page = at & !(PAGE - 1);
    let module = image_at(p, page);
    let guard_of = |a: u64| vm.guards.iter().find(|g| g.0 == a).map(|g| g.1);
    let in_image = |a: u64| module.is_some_and(|m| m.holds(a));
    let here = describe(entry(page), in_image(page), guard_of(page));
    let limit = match module {
        Some(m) => end.min((m.base + m.size as u64).next_multiple_of(PAGE)),
        None => end,
    };
    let mut e = page + PAGE;
    while e < limit {
        if here.0 == vad::MEM_RESERVE {
            match leaf(e) {
                Err(next) => {
                    e = next;
                    continue;
                }
                Ok(ptr) => {
                    if unsafe { core::ptr::read_volatile(ptr) } & PRESENT != 0 {
                        break;
                    }
                }
            }
        } else {
            // An image's neighbour is not the image, whatever it looks
            // like.
            if module.is_none() && image_at(p, e).is_some() {
                break;
            }
            if describe(entry(e), in_image(e), guard_of(e)) != here {
                break;
            }
        }
        e += PAGE;
    }
    let e = e.min(limit);
    let (alloc_base, alloc_protect) = match (module, here.0) {
        (Some(m), _) => (m.base, vad::PAGE_EXECUTE_WRITECOPY),
        (None, vad::MEM_RESERVE) => (start, vad::PAGE_NOACCESS),
        (None, _) => {
            // The start of the stretch of mapped pages this is in: a
            // thread's stack reports its bottom, as Windows reports the
            // stack's reservation.
            let mut b = page;
            let mut steps = 0;
            while b > start && steps < 16384 {
                let prev = entry(b - PAGE);
                if prev & PRESENT == 0 || describe(prev, false, None).2 != here.2 {
                    break;
                }
                b -= PAGE;
                steps += 1;
            }
            (b, vad::PAGE_READWRITE)
        }
    };
    Info {
        base: page,
        alloc_base,
        alloc_protect,
        size: e - page,
        state: here.0,
        protect: here.1,
        kind: here.2,
    }
}

/// What `MapViewOfFile` asks for: `section` is a shared region's handle,
/// or zero for a view whose pages are its own (a file read into it).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ViewArgs {
    pub at: u64,
    pub size: u64,
    pub protect: u32,
    pub pad: u32,
    pub section: u64,
    pub offset: u64,
}

pub fn map_view(p: &Process, v: ViewArgs) -> Result<u64, u32> {
    use vad::*;
    if !valid_protect(v.protect) || v.protect & PAGE_GUARD != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let at = if v.at == 0 { None } else { Some(v.at) };
    if v.section == 0 {
        if v.size == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut vm = hold(p);
        let base = vm.vm.space.reserve(at, v.size, false, MEM_MAPPED, v.protect, false, 0)
            .map_err(win32)?;
        let pages = vm.vm.space.region_at(base).map(|r| r.size / PAGE).unwrap_or(0);
        if !charge(p, pages) {
            let _ = vm.vm.space.unmap_view(base);
            return Err(ERROR_COMMITMENT_LIMIT);
        }
        vm.vm.space.commit_view(base, v.protect).map_err(win32)?;
        return Ok(base);
    }

    let frames = crate::shm::frames(v.section).ok_or(ERROR_INVALID_HANDLE)?;
    if v.offset % GRANULE != 0 {
        return Err(ERROR_MAPPED_ALIGNMENT);
    }
    let total = frames.len() as u64 * PAGE;
    if v.offset >= total {
        return Err(ERROR_ACCESS_DENIED);
    }
    let size = if v.size == 0 { total - v.offset } else { v.size };
    if v.offset + size > total {
        return Err(ERROR_ACCESS_DENIED);
    }
    // A copy-on-write view of a shared region is a private copy, made
    // now rather than a page at a time on the first write.
    let private = matches!(v.protect & 0xFF, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY);
    let mut vm = hold(p);
    let base = vm.vm.space
        .reserve(at, size, false, MEM_MAPPED, v.protect, false, if private { 0 } else { v.section })
        .map_err(win32)?;
    vm.vm.space.commit_view(base, v.protect).map_err(win32)?;
    let first = (v.offset / PAGE) as usize;
    let pages = size.div_ceil(PAGE) as usize;
    let flags = flags_for(v.protect);
    for i in 0..pages {
        let page = base + i as u64 * PAGE;
        let ok = if private {
            let ok = map_fresh(page, flags);
            if ok {
                let src = crate::memory::phys_offset() + frames[first + i].start_address().as_u64();
                let dst = entry(page) & ADDRESS;
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        src.as_ptr::<u8>(),
                        (crate::memory::phys_offset() + dst).as_mut_ptr::<u8>(),
                        PAGE as usize,
                    );
                }
            }
            ok
        } else {
            map_shared(page, frames[first + i], flags)
        };
        if !ok {
            let mut freed = Vec::new();
            clear(base, page, &mut freed);
            let _ = vm.vm.space.unmap_view(base);
            drop(vm);
            tell_everyone(p, base, page.max(base + PAGE));
            give_back(freed);
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
    }
    drop(vm);
    if !private {
        // The view holds the region open, as a view holds a section on
        // Windows: closing the mapping handle while a view is mapped is
        // what IL2CPP does with its metadata.
        crate::shm::hold(v.section);
        p.mappings.lock().push(v.section);
    }
    Ok(base)
}

pub fn unmap_view(p: &Process, at: u64) -> Result<(), u32> {
    if !live(p) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut freed = Vec::new();
    let (base, end, section);
    {
        let mut vm = hold(p);
        let r = vm.vm.space.unmap_view(at).map_err(win32)?;
        let present = clear(r.base, r.end(), &mut freed);
        if r.section == 0 {
            // A private view: its untouched pages were promised.
            uncharge(p, (r.size / PAGE).saturating_sub(present));
        }
        base = r.base;
        end = r.end();
        section = r.section;
    }
    tell_everyone(p, base, end);
    give_back(freed);
    if section != 0 {
        {
            let mut held = p.mappings.lock();
            if let Some(i) = held.iter().position(|h| *h == section) {
                held.remove(i);
            }
        }
        crate::shm::close(section);
    }
    Ok(())
}

/// `GetWriteWatch` and `ResetWriteWatch`: the pages of a write-watched
/// region written since the last reset, read off the processor's dirty
/// bits. Up to `room` addresses go into `into`; with `reset`, the pages
/// reported start clean again. Returns how many were reported.
pub fn write_watch(p: &Process, at: u64, size: u64, into: Option<&mut Vec<u64>>, room: u64,
                   reset: bool) -> Result<u64, u32> {
    if !live(p) || size == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let from = at & !(PAGE - 1);
    let to = at.checked_add(size).ok_or(ERROR_INVALID_PARAMETER)?.next_multiple_of(PAGE);
    let mut found = 0u64;
    let mut cleared = false;
    {
        let vm = hold(p);
        let r = vm.vm.space.region_at(from).ok_or(ERROR_INVALID_PARAMETER)?;
        if !r.write_watch || to > r.end() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut list = into;
        let mut page = from;
        while page < to && (list.is_none() || found < room) {
            match leaf(page) {
                Err(next) => {
                    page = next.min(to);
                    continue;
                }
                Ok(ptr) => {
                    let e = unsafe { core::ptr::read_volatile(ptr) };
                    if e & PRESENT != 0 && e & DIRTY != 0 {
                        if let Some(l) = list.as_deref_mut() {
                            l.push(page);
                            found += 1;
                        }
                        if reset {
                            unsafe { core::ptr::write_volatile(ptr, e & !DIRTY) };
                            cleared = true;
                        }
                    }
                }
            }
            page += PAGE;
        }
    }
    if cleared {
        tell_everyone(p, from, to);
    }
    Ok(found)
}

// ---- faults --------------------------------------------------------------

pub enum Fault {
    /// Put right; go back and run the instruction again.
    Resolved,
    /// A guard page, now an ordinary one: the program is told.
    Guard,
    /// Not ours to fix: an access violation.
    No,
}

/// Whether an entry already allows the access a fault was for.
fn allows(e: u64, write: bool, exec: bool, user: bool) -> bool {
    e & PRESENT != 0
        && (!user || e & USER != 0)
        && (!write || e & WRITABLE != 0)
        && (!exec || e & NX == 0)
}

/// A page fault on an address in user space, from either ring. Called
/// with interrupts off, first thing in the handler.
pub fn fault(at: u64, error: u64, user: bool) -> Fault {
    if at < USER_BASE || at >= USER_BASE + SLOT_SIZE {
        return Fault::No;
    }
    let Some(p) = crate::process::current() else { return Fault::No };
    if !live(p) {
        return Fault::No;
    }
    let write = error & 2 != 0;
    let exec = error & 0x10 != 0;
    let page = at & !(PAGE - 1);
    let mut vm = hold(p);
    let e = entry(page);
    match vm.vm.space.lookup(page) {
        Some((State::Committed, protect, _)) => {
            if protect & vad::PAGE_GUARD != 0 {
                vm.vm.space.clear_guard(page);
                let base = protect & !vad::PAGE_GUARD;
                let ok = if e & PRESENT != 0 {
                    reflag(page, page + PAGE, flags_for(base));
                    true
                } else {
                    materialize(p, page, base)
                };
                drop(vm);
                x86_64::instructions::tlb::flush(VirtAddr::new(page));
                if !ok {
                    return Fault::No;
                }
                return if user { Fault::Guard } else { Fault::Resolved };
            }
            let allowed = if exec {
                vad::can_execute(protect)
            } else if write {
                vad::can_write(protect)
            } else {
                vad::can_read(protect) || vad::can_execute(protect)
            };
            if !allowed {
                return Fault::No;
            }
            if e & PRESENT != 0 {
                // Another thread got here first, or this core held an
                // old translation: make the entry what it should be.
                reflag(page, page + PAGE, flags_for(protect));
                drop(vm);
                x86_64::instructions::tlb::flush(VirtAddr::new(page));
                return Fault::Resolved;
            }
            if materialize(p, page, protect) {
                Fault::Resolved
            } else {
                crate::log_println!("  vm: no frame for a committed page at {:#x} - every frame is in use",
                                    page);
                Fault::No
            }
        }
        Some(_) => Fault::No,
        None => {
            if let Some(i) = vm.vm.guards.iter().position(|g| g.0 == page) {
                let base = vm.vm.guards.remove(i).1;
                reflag(page, page + PAGE, flags_for(base));
                drop(vm);
                x86_64::instructions::tlb::flush(VirtAddr::new(page));
                return if user { Fault::Guard } else { Fault::Resolved };
            }
            drop(vm);
            if allows(e, write, exec, user) {
                x86_64::instructions::tlb::flush(VirtAddr::new(page));
                return Fault::Resolved;
            }
            Fault::No
        }
    }
}

/// Whether the kernel may read (or write) every page of `[start, end)`
/// on a program's behalf - faulting committed pages in as it goes, the
/// way the program's own access would. For `user::readable` and
/// `user::writable`.
pub fn probe(start: u64, end: u64, write: bool) -> bool {
    let p = crate::process::current().filter(|p| live(p));
    let mut page = start & !(PAGE - 1);
    while page < end {
        if !allows(entry(page), write, false, true) {
            let Some(p) = p else { return false };
            if !touch(p, page, write) {
                return false;
            }
        }
        page += PAGE;
    }
    true
}

fn touch(p: &Process, page: u64, write: bool) -> bool {
    let vm = hold(p);
    match vm.vm.space.lookup(page) {
        Some((State::Committed, protect, _)) => {
            let ok = if write { vad::can_write(protect) } else { vad::can_read(protect) };
            if !ok {
                return false;
            }
            let e = entry(page);
            if e & PRESENT != 0 {
                return allows(e, write, false, true);
            }
            materialize(p, page, protect)
        }
        _ => false,
    }
}

// ---- the system call -----------------------------------------------------

/// What `OP_STATS` writes: sixteen words.
pub const STATS_WORDS: usize = 16;

fn stats(p: &Process) -> [u64; STATS_WORDS] {
    let (free, total, _) = crate::memory::frame_stats();
    let unbacked = UNBACKED.load(Ordering::Relaxed) * PAGE;
    let vm = hold(p);
    let s = &vm.vm.space;
    [
        PAGE,
        GRANULE,
        USER_BASE,
        USER_BASE + SLOT_SIZE - GRANULE - 1,
        total,
        free.saturating_sub(unbacked),
        total,
        free.saturating_sub(unbacked + SLACK_PAGES * PAGE),
        s.committed_pages() * PAGE,
        p.vm_unbacked.load(Ordering::Relaxed) * PAGE,
        s.high() - s.low(),
        s.free_bytes(),
        free,
        unbacked,
        // The cores this process's threads run on: one, today - a
        // process's threads stay together on the core it was placed on.
        1,
        s.region_count() as u64,
    ]
}

fn out<T>(r: Result<T, u32>, f: impl FnOnce(T) -> u64) -> u64 {
    match r {
        Ok(v) => f(v),
        Err(e) => FAILED | e as u64,
    }
}

/// `vm(op, a, b, c, d)`, from the dispatcher.
pub fn call(op: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let Some(p) = crate::process::current() else { return FAILED | ERROR_INVALID_PARAMETER as u64 };
    match op {
        OP_ALLOC => out(allocate(p, a, b, c as u32, d as u32), |v| v),
        OP_FREE => out(free(p, a, b, c as u32), |_| 0),
        OP_PROTECT => out(protect(p, a, b, c as u32), |v| v as u64),
        OP_QUERY => {
            let info = match query(p, a) {
                Ok(i) => i,
                Err(e) => return FAILED | e as u64,
            };
            if !crate::user::writable(b, 48) {
                return FAILED | ERROR_NOACCESS as u64;
            }
            // MEMORY_BASIC_INFORMATION, the 64-bit layout.
            unsafe {
                let m = b as *mut u8;
                core::ptr::write_bytes(m, 0, 48);
                (m as *mut u64).write_unaligned(info.base);
                (m.add(8) as *mut u64).write_unaligned(info.alloc_base);
                (m.add(16) as *mut u32).write_unaligned(info.alloc_protect);
                (m.add(24) as *mut u64).write_unaligned(info.size);
                (m.add(32) as *mut u32).write_unaligned(info.state);
                (m.add(36) as *mut u32).write_unaligned(info.protect);
                (m.add(40) as *mut u32).write_unaligned(info.kind);
            }
            0
        }
        OP_VIEW => {
            if !crate::user::readable(a, core::mem::size_of::<ViewArgs>() as u64) {
                return FAILED | ERROR_NOACCESS as u64;
            }
            let v = unsafe { (a as *const ViewArgs).read_unaligned() };
            out(map_view(p, v), |v| v)
        }
        OP_UNVIEW => out(unmap_view(p, a), |_| 0),
        OP_STATS => {
            let bytes = (STATS_WORDS * 8) as u64;
            if !crate::user::writable(a, bytes) {
                return FAILED | ERROR_NOACCESS as u64;
            }
            let s = stats(p);
            unsafe {
                core::ptr::copy_nonoverlapping(s.as_ptr() as *const u8, a as *mut u8, bytes as usize)
            };
            0
        }
        OP_WATCH => {
            // c: where the addresses go (zero to reset without asking);
            // d: room for how many, and bit 63 to reset what is reported.
            let reset = d >> 63 != 0;
            let room = d & 0xFFFF_FFFF;
            if c == 0 {
                return out(write_watch(p, a, b, None, 0, true), |v| v);
            }
            let mut list = Vec::new();
            match write_watch(p, a, b, Some(&mut list), room, reset) {
                Ok(n) => {
                    if n != 0 && !crate::user::writable(c, n * 8) {
                        return FAILED | ERROR_NOACCESS as u64;
                    }
                    for (i, page) in list.iter().enumerate() {
                        unsafe { ((c + i as u64 * 8) as *mut u64).write_unaligned(*page) };
                    }
                    n
                }
                Err(e) => FAILED | e as u64,
            }
        }
        _ => FAILED | ERROR_INVALID_PARAMETER as u64,
    }
}
