//! The heap: `HeapAlloc` and its family, and through them every
//! `malloc` the C runtime hands out.
//!
//! What was here walked a list of every block from the first one on each
//! allocation, under no lock, inside 64 MiB. A Unity player makes
//! hundreds of thousands of allocations across several threads and holds
//! hundreds of megabytes of them, which that could not survive.
//!
//! Now: segregated size classes. A request is rounded up to one of sixty
//! block sizes - every sixteen bytes up to 256, then four steps per
//! doubling up to 640 KiB, so no block is more than a quarter larger than
//! asked for. Each class keeps a list of its free blocks, threaded
//! through the blocks themselves, so allocating and freeing are a pop and
//! a push. When a class has nothing free it carves the next block off a
//! *run* of its own size, and runs are cut from *arenas*: large ranges
//! reserved with `VirtualAlloc` and committed a run at a time. Committed
//! memory costs no frame until it is touched (see the kernel's `vm.rs`),
//! so a run carved and only half used costs half a run.
//!
//! Anything over 508 KiB - Windows' own threshold - is not a heap block
//! at all: it gets a reservation of its own, released when it is freed,
//! with room behind it so that growing it with `HeapReAlloc` is usually a
//! commit rather than a copy.
//!
//! Every block carries sixteen bytes in front: the size that was asked
//! for (`HeapSize` reports exactly that) and a tag saying it is a heap
//! block, which heap, which class, and whether it is in use. A pointer
//! that is not a block, or a block freed twice, is refused rather than
//! threaded into a free list.
//!
//! One lock per heap, taken recursively because `HeapLock` followed by
//! `HeapAlloc` on the same thread is legal; skipped for a heap made with
//! `HEAP_NO_SERIALIZE` or a call that passes it.
//!
//! Freed memory goes back to its class, not to the system: the heap's
//! footprint is its high-water mark. Large blocks are the exception and
//! are released at once.
//!
//! The system calls are behind `heap_os`, so that `tools/memcheck` can
//! build this file as it is and test it on the build machine.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::heap_os as os;

pub const HEAP_NO_SERIALIZE: u32 = 0x01;
pub const HEAP_GENERATE_EXCEPTIONS: u32 = 0x04;
pub const HEAP_ZERO_MEMORY: u32 = 0x08;
pub const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x10;

const PAGE: usize = 0x1000;
const GRANULE: usize = 0x1_0000;
const HEADER: usize = 16;

/// The largest request served from size classes. Above it a block is a
/// reservation of its own - 0x7F000 is where Windows switches too.
pub const MOST_SMALL: usize = 0x7F000 - HEADER;

/// Block sizes, header included.
const CLASSES: usize = 60;
const fn class_table() -> [usize; CLASSES] {
    let mut t = [0usize; CLASSES];
    let mut i = 0;
    // 32, 48, ... 256.
    while i < 15 {
        t[i] = 32 + i * 16;
        i += 1;
    }
    // Then four per doubling: 320, 384, 448, 512, 640, ...
    let mut p = 256usize;
    while i < CLASSES {
        let step = p / 4;
        let mut k = 1;
        while k <= 4 && i < CLASSES {
            t[i] = p + k * step;
            i += 1;
            k += 1;
        }
        p *= 2;
    }
    t
}
pub const CLASS_SIZE: [usize; CLASSES] = class_table();
const _: () = assert!(CLASS_SIZE[CLASSES - 1] >= MOST_SMALL + HEADER);

/// The class whose blocks hold `total` bytes (header included).
pub fn class_of(total: usize) -> usize {
    if total <= 32 {
        return 0;
    }
    if total <= 256 {
        return (total + 15) / 16 - 2;
    }
    let p = (usize::BITS - 1 - (total - 1).leading_zeros()) as usize; // 2^p < total <= 2^(p+1)
    let step = 1usize << (p - 2);
    let k = (total - (1 << p)).div_ceil(step); // 1..=4
    15 + (p - 8) * 4 + (k - 1)
}

/// How big a run of one class is: sixty-four kilobytes, or four blocks
/// for classes too large for that, in whole granules.
fn run_bytes(class: usize) -> usize {
    (CLASS_SIZE[class] * 4).max(GRANULE).next_multiple_of(GRANULE)
}

// ---- the tag in every header -------------------------------------------

const MAGIC: usize = 0x4845_4150; // "HEAP"
const USED: usize = 1;
const FREE: usize = 2;
const LARGE: usize = 3;

fn tag(slot: usize, state: usize, class: usize) -> usize {
    (MAGIC << 32) | (slot << 16) | (state << 8) | class
}

fn tag_ok(t: usize) -> bool {
    t >> 32 == MAGIC
}

fn tag_slot(t: usize) -> usize {
    (t >> 16) & 0xFFFF
}

fn tag_state(t: usize) -> usize {
    (t >> 8) & 0xFF
}

fn tag_class(t: usize) -> usize {
    t & 0xFF
}

/// In front of a run: the next run of the heap (for walking), its class,
/// how far it was carved when it stopped being the one carved from, and
/// where it ends.
#[repr(C)]
struct RunHeader {
    next: usize,
    class: usize,
    carved: usize,
    end: usize,
}
const RUN_HEADER: usize = 32;

/// In front of a large block, ahead of its ordinary header: the heap's
/// list of large blocks, and how much is reserved and committed.
#[repr(C)]
struct LargeHeader {
    prev: usize,
    next: usize,
    reserved: usize,
    committed: usize,
}
/// From a large block's reservation to its payload: the large header,
/// padding, and the ordinary header - sixty-four bytes, so the payload
/// starts on a cache line.
const LARGE_FRONT: usize = 64;

const MAX_ARENAS: usize = 48;
const FIRST_ARENA: usize = 64 << 20;
const BIGGEST_ARENA: usize = 4 << 30;

#[repr(C)]
pub struct Heap {
    magic: usize,
    lock: AtomicU32,
    owner: AtomicU32,
    depth: u32,
    /// HeapCreate's options.
    flags: u32,
    /// For a fixed-size heap, its size; zero for one that grows.
    max: usize,
    slot: usize,
    free: [usize; CLASSES],
    bump: [usize; CLASSES],
    limit: [usize; CLASSES],
    current: [usize; CLASSES],
    runs: usize,
    large: usize,
    arena_next: usize,
    arena_end: usize,
    arenas: [(usize, usize); MAX_ARENAS],
    arena_count: usize,
    /// Bytes committed for runs and large blocks.
    pub committed: usize,
    /// Bytes of blocks in use, rounded up to their class.
    pub in_use: usize,
    /// Blocks in use.
    pub blocks: usize,
}

const HEAP_MAGIC: usize = 0x4D55_4E49_4E48_4541; // "MUNINHEA"

impl Heap {
    const fn empty() -> Heap {
        Heap {
            magic: 0,
            lock: AtomicU32::new(0),
            owner: AtomicU32::new(0),
            depth: 0,
            flags: 0,
            max: 0,
            slot: 0,
            free: [0; CLASSES],
            bump: [0; CLASSES],
            limit: [0; CLASSES],
            current: [0; CLASSES],
            runs: 0,
            large: 0,
            arena_next: 0,
            arena_end: 0,
            arenas: [(0, 0); MAX_ARENAS],
            arena_count: 0,
            committed: 0,
            in_use: 0,
            blocks: 0,
        }
    }
}

struct Cell(UnsafeCell<Heap>);
unsafe impl Sync for Cell {}

/// The process heap, which needs nothing from the system to exist.
static PROCESS: Cell = Cell(UnsafeCell::new(Heap::empty()));

/// Every live heap by slot, slot zero the process heap. A block's tag
/// names its slot, which is how a block is freed to the heap it came from
/// whatever handle the caller passes - msvcrt passes none at all.
const MAX_HEAPS: usize = 128;
static HEAPS: [AtomicUsize; MAX_HEAPS] = [const { AtomicUsize::new(0) }; MAX_HEAPS];

pub fn process_heap() -> *mut Heap {
    let h = PROCESS.0.get();
    if HEAPS[0].load(Ordering::Acquire) == 0 {
        unsafe {
            if (*h).magic == 0 {
                (*h).magic = HEAP_MAGIC;
            }
        }
        HEAPS[0].store(h as usize, Ordering::Release);
    }
    h
}

/// The heap a handle names, or the process heap for one that names none:
/// msvcrt passes null, and a program that passes a handle this did not
/// make is better served by the process heap than by a refusal.
pub fn heap_of(handle: usize) -> *mut Heap {
    let p = process_heap();
    if handle == 0 || handle == p as usize {
        return p;
    }
    if handle != usize::MAX && HEAPS.iter().any(|h| h.load(Ordering::Acquire) == handle) {
        return handle as *mut Heap;
    }
    p
}

/// Whether a handle is one this made and has not destroyed.
pub fn is_heap(handle: usize) -> bool {
    // usize::MAX holds a slot while HeapCreate fills it; it is no heap.
    handle != 0 && handle != usize::MAX && (handle == process_heap() as usize
        || HEAPS.iter().any(|h| h.load(Ordering::Acquire) == handle))
}

fn heap_in_slot(slot: usize) -> Option<*mut Heap> {
    match HEAPS.get(slot)?.load(Ordering::Acquire) {
        0 | usize::MAX => None,
        h => Some(h as *mut Heap),
    }
}

/// Every live heap's handle, for GetProcessHeaps.
pub fn all_heaps(into: &mut [usize]) -> usize {
    process_heap();
    let mut n = 0;
    for h in HEAPS.iter() {
        let v = h.load(Ordering::Acquire);
        if v != 0 && v != usize::MAX {
            if n < into.len() {
                into[n] = v;
            }
            n += 1;
        }
    }
    n
}

/// Whether a heap was made with HEAP_GENERATE_EXCEPTIONS.
pub fn generates(h: *mut Heap) -> bool {
    unsafe { (*h).flags & HEAP_GENERATE_EXCEPTIONS != 0 }
}

// ---- the lock ------------------------------------------------------------

fn serialized(h: *mut Heap, flags: u32) -> bool {
    unsafe { ((*h).flags | flags) & HEAP_NO_SERIALIZE == 0 }
}

unsafe fn enter(h: *mut Heap) {
    unsafe {
        let me = os::thread_id();
        if (*h).owner.load(Ordering::Relaxed) == me {
            (*h).depth += 1;
            return;
        }
        os::lock(&(*h).lock);
        (*h).owner.store(me, Ordering::Relaxed);
        (*h).depth = 1;
    }
}

unsafe fn leave(h: *mut Heap) {
    unsafe {
        (*h).depth -= 1;
        if (*h).depth == 0 {
            (*h).owner.store(0, Ordering::Relaxed);
            os::unlock(&(*h).lock);
        }
    }
}

/// Holds a heap's lock for a scope, if the heap and the call want it.
struct Held(*mut Heap, bool);
impl Held {
    fn new(h: *mut Heap, flags: u32) -> Held {
        let on = serialized(h, flags);
        if on {
            unsafe { enter(h) };
        }
        Held(h, on)
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        if self.1 {
            unsafe { leave(self.0) };
        }
    }
}

// ---- making and unmaking heaps --------------------------------------------

/// HeapCreate. `max` of zero is a heap that grows; otherwise it is the
/// heap's whole size, reserved at once.
pub fn create(options: u32, max: usize) -> *mut Heap {
    process_heap();
    let size = if max == 0 { FIRST_ARENA } else { max.max(GRANULE).next_multiple_of(GRANULE) + GRANULE };
    let base = os::reserve(size);
    if base == 0 {
        return core::ptr::null_mut();
    }
    // The heap's own record lives in the first granule of its first
    // arena; runs start after it.
    if !os::commit(base, PAGE) {
        os::release(base);
        return core::ptr::null_mut();
    }
    let Some(slot) = (1..MAX_HEAPS).find(|&i| {
        HEAPS[i].compare_exchange(0, usize::MAX, Ordering::AcqRel, Ordering::Relaxed).is_ok()
    }) else {
        os::release(base);
        return core::ptr::null_mut();
    };
    let h = base as *mut Heap;
    unsafe {
        h.write(Heap::empty());
        (*h).magic = HEAP_MAGIC;
        (*h).flags = options;
        (*h).max = max;
        (*h).slot = slot;
        (*h).arenas[0] = (base, size);
        (*h).arena_count = 1;
        (*h).arena_next = base + GRANULE;
        (*h).arena_end = base + size;
    }
    HEAPS[slot].store(h as usize, Ordering::Release);
    h
}

/// HeapDestroy: every block and every arena back to the system at once.
/// The process heap is not destroyed.
pub fn destroy(h: *mut Heap) -> bool {
    if h == process_heap() || !is_heap(h as usize) {
        return false;
    }
    unsafe {
        HEAPS[(*h).slot].store(0, Ordering::Release);
        let mut l = (*h).large;
        while l != 0 {
            let next = (*(l as *const LargeHeader)).next;
            os::release(l);
            l = next;
        }
        let n = (*h).arena_count;
        let arenas = (*h).arenas;
        // The record is in the first arena, so that one goes last.
        for i in (0..n).rev() {
            os::release(arenas[i].0);
        }
    }
    true
}

// ---- carving -------------------------------------------------------------

/// `bytes` (whole granules) of committed memory from the heap's arenas,
/// reserving another arena when the current one is spent.
unsafe fn take(h: *mut Heap, bytes: usize) -> Option<usize> {
    unsafe {
        if (*h).arena_next + bytes > (*h).arena_end {
            if (*h).max != 0 || (*h).arena_count >= MAX_ARENAS {
                return None;
            }
            let last = if (*h).arena_count == 0 { 0 } else { (*h).arenas[(*h).arena_count - 1].1 };
            let size = (last * 2).clamp(FIRST_ARENA, BIGGEST_ARENA).max(bytes.next_multiple_of(GRANULE));
            let base = os::reserve(size);
            if base == 0 {
                return None;
            }
            (*h).arenas[(*h).arena_count] = (base, size);
            (*h).arena_count += 1;
            (*h).arena_next = base;
            (*h).arena_end = base + size;
        }
        let at = (*h).arena_next;
        if !os::commit(at, bytes) {
            return None;
        }
        (*h).arena_next += bytes;
        (*h).committed += bytes;
        Some(at)
    }
}

/// A block of a class nobody has freed one of: the next off the class's
/// run, or the first off a new run.
unsafe fn carve(h: *mut Heap, class: usize) -> Option<usize> {
    unsafe {
        let size = CLASS_SIZE[class];
        if (*h).bump[class] + size <= (*h).limit[class] && (*h).bump[class] != 0 {
            let b = (*h).bump[class];
            (*h).bump[class] += size;
            return Some(b);
        }
        let bytes = run_bytes(class);
        let run = take(h, bytes)?;
        let old = (*h).current[class];
        if old != 0 {
            (*(old as *mut RunHeader)).carved = (*h).bump[class];
        }
        (run as *mut RunHeader).write(RunHeader {
            next: (*h).runs,
            class,
            carved: run + RUN_HEADER,
            end: run + bytes,
        });
        (*h).runs = run;
        (*h).current[class] = run;
        let first = run + RUN_HEADER;
        (*h).limit[class] = first + (bytes - RUN_HEADER) / size * size;
        (*h).bump[class] = first + size;
        Some(first)
    }
}

// ---- allocation ------------------------------------------------------------

/// HeapAlloc. Null for no memory; the caller decides what that means.
pub fn alloc(h: *mut Heap, flags: u32, bytes: usize) -> *mut u8 {
    if bytes > MOST_SMALL {
        return large_alloc(h, flags, bytes);
    }
    let total = (bytes + HEADER + 15) & !15;
    let class = class_of(total);
    let block = {
        let _held = Held::new(h, flags);
        unsafe {
            let mut b = (*h).free[class];
            if b != 0 {
                // The next free block is kept in the first word of this
                // one's payload.
                (*h).free[class] = ((b + HEADER) as *const usize).read();
            } else {
                match carve(h, class) {
                    Some(c) => b = c,
                    None => return core::ptr::null_mut(),
                }
            }
            let hd = b as *mut usize;
            hd.write(bytes);
            hd.add(1).write(tag((*h).slot, USED, class));
            (*h).in_use += CLASS_SIZE[class];
            (*h).blocks += 1;
            b
        }
    };
    let p = (block + HEADER) as *mut u8;
    if flags & HEAP_ZERO_MEMORY != 0 {
        unsafe { os::zero(p, bytes) };
    }
    p
}

fn large_alloc(h: *mut Heap, _flags: u32, bytes: usize) -> *mut u8 {
    unsafe {
        if (*h).max != 0 {
            // Fixed-size heaps do not grant blocks this large, on Windows
            // either.
            return core::ptr::null_mut();
        }
        let Some(total) = bytes.checked_add(LARGE_FRONT) else { return core::ptr::null_mut() };
        let commit = total.next_multiple_of(PAGE);
        let room = total.next_multiple_of(GRANULE);
        // As much again behind it, up to a quarter of a gigabyte, so that
        // growing it is a commit. Address space is what that costs.
        let reserve = room.saturating_add(room.min(256 << 20));
        let base = os::reserve(reserve);
        if base == 0 {
            return core::ptr::null_mut();
        }
        if !os::commit(base, commit) {
            os::release(base);
            return core::ptr::null_mut();
        }
        let _held = Held::new(h, 0);
        let l = base as *mut LargeHeader;
        l.write(LargeHeader { prev: 0, next: (*h).large, reserved: reserve, committed: commit });
        if (*h).large != 0 {
            (*((*h).large as *mut LargeHeader)).prev = base;
        }
        (*h).large = base;
        let hd = (base + LARGE_FRONT - HEADER) as *mut usize;
        hd.write(bytes);
        hd.add(1).write(tag((*h).slot, LARGE, 0));
        (*h).committed += commit;
        (*h).in_use += commit;
        (*h).blocks += 1;
        // Fresh pages are zero already, which is what HEAP_ZERO_MEMORY
        // asks for.
        (base + LARGE_FRONT) as *mut u8
    }
}

/// The tag in front of a payload, if the payload looks like one of ours.
fn tag_at(p: *const u8) -> Option<usize> {
    let a = p as usize;
    if a == 0 || a % 16 != 0 {
        return None;
    }
    // A payload at the start of a page has its header on the page before,
    // which for a real block is the same run's. For a pointer that is not
    // a block - a VirtualAlloc'd base handed to free - that page may not
    // exist, and reading it would be a fault instead of a refusal.
    if a % PAGE == 0 && !os::readable(a - 8) {
        return None;
    }
    let t = unsafe { ((a - 8) as *const usize).read() };
    if tag_ok(t) { Some(t) } else { None }
}

/// HeapFree. False for a pointer that is not a block in use.
pub fn free(p: *mut u8) -> bool {
    if p.is_null() {
        return true;
    }
    let Some(t) = tag_at(p) else { return false };
    let Some(h) = heap_in_slot(tag_slot(t)) else { return false };
    let block = p as usize - HEADER;
    match tag_state(t) {
        USED => {
            let class = tag_class(t);
            if class >= CLASSES {
                return false;
            }
            let _held = Held::new(h, 0);
            unsafe {
                // Read again under the lock: two threads freeing the same
                // block must not both push it.
                let now = ((block + 8) as *const usize).read();
                if now != t {
                    return false;
                }
                ((block + 8) as *mut usize).write(tag((*h).slot, FREE, class));
                ((block + HEADER) as *mut usize).write((*h).free[class]);
                (*h).free[class] = block;
                (*h).in_use -= CLASS_SIZE[class];
                (*h).blocks -= 1;
            }
            true
        }
        LARGE => {
            let base = p as usize - LARGE_FRONT;
            unsafe {
                {
                    let _held = Held::new(h, 0);
                    if ((block + 8) as *const usize).read() != t {
                        return false;
                    }
                    ((block + 8) as *mut usize).write(0);
                    let l = base as *mut LargeHeader;
                    let (prev, next) = ((*l).prev, (*l).next);
                    if prev != 0 {
                        (*(prev as *mut LargeHeader)).next = next;
                    } else {
                        (*h).large = next;
                    }
                    if next != 0 {
                        (*(next as *mut LargeHeader)).prev = prev;
                    }
                    (*h).committed -= (*l).committed;
                    (*h).in_use -= (*l).committed;
                    (*h).blocks -= 1;
                }
                os::release(base);
            }
            true
        }
        _ => false,
    }
}

/// HeapSize: what was asked for.
pub fn size(p: *const u8) -> Option<usize> {
    let t = tag_at(p)?;
    if !matches!(tag_state(t), USED | LARGE) {
        return None;
    }
    Some(unsafe { ((p as usize - HEADER) as *const usize).read() })
}

/// How many bytes a block can hold without moving.
fn capacity(p: *const u8, t: usize) -> usize {
    match tag_state(t) {
        USED => CLASS_SIZE.get(tag_class(t)).map_or(0, |c| c - HEADER),
        LARGE => unsafe {
            let l = (p as usize - LARGE_FRONT) as *const LargeHeader;
            (*l).reserved - LARGE_FRONT
        },
        _ => 0,
    }
}

/// HeapReAlloc. In place when the block's class or reservation already
/// has room; otherwise a new block, a copy, and the old one freed -
/// unless the caller said in place only. Null leaves the old block as it
/// was.
pub fn realloc(h: *mut Heap, flags: u32, p: *mut u8, bytes: usize) -> *mut u8 {
    let Some(t) = tag_at(p) else { return core::ptr::null_mut() };
    if !matches!(tag_state(t), USED | LARGE) {
        return core::ptr::null_mut();
    }
    let old = unsafe { ((p as usize - HEADER) as *const usize).read() };
    let small_fits = tag_state(t) == USED && bytes <= capacity(p, t);
    let large_fits = tag_state(t) == LARGE && bytes > MOST_SMALL && bytes <= capacity(p, t);
    if small_fits || large_fits {
        if large_fits {
            // Commit whatever the new size reaches that is not yet.
            let owner = heap_in_slot(tag_slot(t)).unwrap_or(h);
            unsafe {
                let base = p as usize - LARGE_FRONT;
                let l = base as *mut LargeHeader;
                let need = (bytes + LARGE_FRONT).next_multiple_of(PAGE);
                if need > (*l).committed {
                    if !os::commit(base + (*l).committed, need - (*l).committed) {
                        return core::ptr::null_mut();
                    }
                    let _held = Held::new(owner, flags);
                    (*owner).committed += need - (*l).committed;
                    (*owner).in_use += need - (*l).committed;
                    (*l).committed = need;
                }
            }
        }
        unsafe { ((p as usize - HEADER) as *mut usize).write(bytes) };
        if flags & HEAP_ZERO_MEMORY != 0 && bytes > old {
            unsafe { os::zero(p.add(old), bytes - old) };
        }
        return p;
    }
    if flags & HEAP_REALLOC_IN_PLACE_ONLY != 0 {
        return core::ptr::null_mut();
    }
    let fresh = alloc(h, flags & !HEAP_ZERO_MEMORY, bytes);
    if fresh.is_null() {
        return fresh;
    }
    unsafe { core::ptr::copy_nonoverlapping(p, fresh, old.min(bytes)) };
    if flags & HEAP_ZERO_MEMORY != 0 && bytes > old {
        unsafe { os::zero(fresh.add(old), bytes - old) };
    }
    free(p);
    fresh
}

// ---- looking inside ----------------------------------------------------

/// One block as HeapWalk reports it: where its payload is, how much of
/// it there is, and whether it is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub data: usize,
    pub size: usize,
    pub overhead: usize,
    pub busy: bool,
}

/// The block after `after` (a payload address, zero to start), walking
/// every run and then every large block. None at the end.
///
/// Each step finds the run it is in by walking the list of runs, which is
/// slow for a heap of thousands of runs and is what a walk that is only
/// for diagnostics can afford.
pub fn walk(h: *mut Heap, after: usize) -> Option<Entry> {
    let _held = Held::new(h, 0);
    unsafe {
        let carved = |run: usize| -> usize {
            let r = run as *const RunHeader;
            if (*h).current[(*r).class] == run { (*h).bump[(*r).class] } else { (*r).carved }
        };
        let entry_at = |block: usize, class: usize| -> Entry {
            let t = ((block + 8) as *const usize).read();
            let busy = tag_state(t) == USED;
            let size = if busy { (block as *const usize).read() } else { CLASS_SIZE[class] - HEADER };
            Entry { data: block + HEADER, size, overhead: CLASS_SIZE[class] - size, busy }
        };
        // Where to start: the first run, or the block after `after`.
        let (mut run, mut block) = (0usize, 0usize);
        if after == 0 {
            run = (*h).runs;
            block = run + RUN_HEADER;
        } else {
            let mut r = (*h).runs;
            while r != 0 {
                let rh = r as *const RunHeader;
                if after > r && after < (*rh).end {
                    run = r;
                    block = after - HEADER + CLASS_SIZE[(*rh).class];
                    break;
                }
                r = (*rh).next;
            }
            if run == 0 {
                // A large block: the next in the list.
                let l = (after - LARGE_FRONT) as *const LargeHeader;
                let next = (*l).next;
                if next == 0 {
                    return None;
                }
                return Some(Entry {
                    data: next + LARGE_FRONT,
                    size: ((next + LARGE_FRONT - HEADER) as *const usize).read(),
                    overhead: LARGE_FRONT,
                    busy: true,
                });
            }
        }
        while run != 0 {
            let rh = run as *const RunHeader;
            if block + CLASS_SIZE[(*rh).class] <= carved(run) {
                return Some(entry_at(block, (*rh).class));
            }
            run = (*rh).next;
            block = run + RUN_HEADER;
        }
        let l = (*h).large;
        if l == 0 {
            return None;
        }
        Some(Entry {
            data: l + LARGE_FRONT,
            size: ((l + LARGE_FRONT - HEADER) as *const usize).read(),
            overhead: LARGE_FRONT,
            busy: true,
        })
    }
}

/// HeapValidate: one block, or with `p` null every block of the heap.
pub fn validate(h: *mut Heap, p: *const u8) -> bool {
    if !p.is_null() {
        return size(p).is_some();
    }
    let mut at = 0;
    let mut n = 0usize;
    while let Some(e) = walk(h, at) {
        let t = unsafe { ((e.data - 8) as *const usize).read() };
        if !tag_ok(t) {
            return false;
        }
        at = e.data;
        n += 1;
        if n > 1 << 28 {
            return false;
        }
    }
    true
}

pub fn lock(h: *mut Heap) {
    unsafe { enter(h) }
}

pub fn unlock(h: *mut Heap) -> bool {
    unsafe {
        if (*h).owner.load(Ordering::Relaxed) != os::thread_id() {
            return false;
        }
        leave(h);
    }
    true
}

/// Bytes in use and bytes committed, across every heap.
#[allow(dead_code)]
pub fn totals() -> (usize, usize) {
    process_heap();
    let mut used = 0;
    let mut committed = 0;
    for h in HEAPS.iter() {
        let v = h.load(Ordering::Acquire);
        if v != 0 && v != usize::MAX {
            unsafe {
                used += (*(v as *const Heap)).in_use;
                committed += (*(v as *const Heap)).committed;
            }
        }
    }
    (used, committed)
}
