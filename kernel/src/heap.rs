//! The kernel heap, and the allocator behind it.
//!
//! It was one sorted free list of a fixed 256 MiB, and stopped the machine
//! three times in five days for want of one large block of it, on a laptop
//! with 15 GB (`MISTAKES.md`, 2026-12-25 to 12-29). Every free walked that
//! list to its place. Now (`pool.rs` has the two kinds of list):
//!
//! ```text
//!   up to 2 KiB   a stack of cells for each size, a set for each core
//!   up to 1 MiB   MIDDLE, a sorted list, 32 MiB and more by steps of 2
//!   above that    LARGE, the same, the rest of the 256 and more from the
//!                 frame allocator for as long as there is any
//!   a page        asked for whole and on its own boundary: one frame from
//!                 the frame allocator, and back to it (`page`)
//! ```
//!
//! In that order, and each lets go of its lock before it asks the next.
//! Handlers of interrupts are not to allocate; one that does while it has
//! interrupted an allocation gets something anyway, or nothing, and never
//! waits.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{compiler_fence, AtomicBool, AtomicUsize, Ordering};
use crate::lock::Mutex;
use crate::pool::{align_up, class_of, size_of_class, Cells, List, Shared, MIN};
use crate::thread::NoPreempt;
use x86_64::registers::control::{Efer, EferFlags};
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTableFlags, Size2MiB, Size4KiB,
};
use x86_64::VirtAddr;

use crate::memory::{FrameAlloc, HUGE};

/// 2MiB-aligned, so the heap can be backed by a single huge page. Nothing
/// maps the page below this or above the end, so running off either edge
/// faults instead of quietly corrupting whatever was next door.
pub const HEAP_START: usize = 0x_4444_4440_0000;
/// Large enough for a working set past the last-level cache. A 16 MiB
/// L3 means an 8 MiB heap could never produce a DRAM measurement, which
/// is why the latency sweep topped out in cache and the spread was
/// reported as 11x rather than whatever it really is.
/// A hundred and twenty-eight megabytes was sized when the machines
/// this ran on were smaller, and sixteen cores with a QHD screen spend
/// it: thirty megabytes of screen shadow, sixty of neighbour buffers in
/// one measurement alone, and what is left could not hold a
/// twenty-four megabyte request. The laptop has fifteen gigabytes.
///
/// Raised rather than rationed, because the alternative is every
/// measurement being written around a budget - and the huge-page
/// reservation it comes out of is raised with it, since a heap larger
/// than the reservation falls back to four kilobyte pages and quietly
/// costs translation entries it does not need to.
///
/// It is what the heap begins with, and no longer all it can have.
pub const HEAP_SIZE: usize = 256 * 1024 * 1024;

pub fn init(mapper: &mut OffsetPageTable<'static>, frames: &mut FrameAlloc) -> Result<bool, &'static str> {
    // NO_EXECUTE is ignored — and setting it is an error — unless this is
    // on. Enabling it here rather than assuming the bootloader did.
    unsafe { Efer::update(|f| f.insert(EferFlags::NO_EXECUTE_ENABLE)) };

    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    let mut done = 0usize;
    let mut used_huge = false;

    // Huge pages first. A 2MiB heap behind one page is one TLB entry
    // instead of five hundred and twelve.
    while done + HUGE as usize <= HEAP_SIZE {
        let Some(frame) = frames.allocate_huge() else { break };
        let page: Page<Size2MiB> =
            Page::containing_address(VirtAddr::new((HEAP_START + done) as u64));
        unsafe {
            mapper
                .map_to(page, frame, flags, frames)
                .map_err(|_| "huge page mapping failed")?
                .flush();
        }
        done += HUGE as usize;
        used_huge = true;
    }

    while done < HEAP_SIZE {
        let frame = frames.allocate_frame().ok_or("out of physical frames")?;
        let page: Page<Size4KiB> =
            Page::containing_address(VirtAddr::new((HEAP_START + done) as u64));
        unsafe {
            mapper
                .map_to(page, frame, flags, frames)
                .map_err(|_| "page mapping failed")?
                .flush();
        }
        done += 4096;
    }

    unsafe {
        MIDDLE.lock().add(HEAP_START, MIDDLE_FIRST);
        KEPT_BACK.store(HEAP_START + MIDDLE_FIRST, Ordering::Release);
        LARGE.lock().add(HEAP_START + MIDDLE_FIRST + STEP, HEAP_SIZE - MIDDLE_FIRST - STEP);
    }
    Ok(used_huge)
}

// ---------------------------------------------------------------------

/// What the kernel allocates from. Small things from the core's own cells,
/// most of the time without a lock; what is larger from `MIDDLE`; and what
/// is larger than a megabyte from `LARGE`, which grows. Each is filled from
/// the one below it.
pub struct Allocator;

#[global_allocator]
pub static ALLOCATOR: Allocator = Allocator;

/// The start of what is mapped in `init`; the rest is reached through the
/// kernel's view of all of physical memory, so nothing is ever mapped or
/// taken out again, and no other core has to be told.
static MIDDLE: Mutex<List> = Mutex::new(List::new());
static LARGE: Mutex<List> = Mutex::new(List::new());
static SHARED: Mutex<Shared> = Mutex::new(Shared::new());

/// What `MIDDLE` has to begin with, and what it takes more of at a time.
const MIDDLE_FIRST: usize = 32 << 20;
const STEP: usize = HUGE as usize;
/// From here on it is `LARGE`'s.
const BIG: usize = 1 << 20;
/// How finely the two are cut.
const GRAIN: usize = 64;
const BIG_GRAIN: usize = 4096;
const SLAB: usize = 1 << 16;

/// One step of memory for the day there is no more: where it is, until it
/// has been used.
static KEPT_BACK: AtomicUsize = AtomicUsize::new(0);
/// Bytes taken from the frame allocator and not given back.
static GROWN: AtomicUsize = AtomicUsize::new(0);
/// Whether it may grow. A check that fills the heap says no.
static MAY_GROW: AtomicBool = AtomicBool::new(true);
static MIDDLE_LIVE: AtomicUsize = AtomicUsize::new(0);
static LARGE_LIVE: AtomicUsize = AtomicUsize::new(0);
static MIDDLE_HAS: AtomicUsize = AtomicUsize::new(MIDDLE_FIRST);
/// How many pages are out that are frames (`page`).
static PAGES: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// The largest single request there has been.
static LARGEST: AtomicUsize = AtomicUsize::new(0);
/// Allocations and frees by a handler that interrupted one.
static NESTED: AtomicUsize = AtomicUsize::new(0);

/// Each core's cells, and whether it is in the middle of using them.
struct PerCore {
    cells: UnsafeCell<Cells>,
    busy: AtomicBool,
}
unsafe impl Sync for PerCore {}
static CORES: [PerCore; crate::percpu::MAX_CPUS] =
    [const { PerCore { cells: UnsafeCell::new(Cells::new()), busy: AtomicBool::new(false) } }; crate::percpu::MAX_CPUS];

impl PerCore {
    /// This core's cells, for as long as `f` runs. Not to be preempted
    /// meanwhile, so nobody else is in here - but for a handler that
    /// interrupted it, which gets None. No handler is supposed to allocate;
    /// one that prints does.
    #[inline(always)]
    fn with<T>(&self, f: impl FnOnce(&mut Cells) -> T) -> Option<T> {
        if self.busy.load(Ordering::Relaxed) {
            return None;
        }
        self.busy.store(true, Ordering::Relaxed);
        compiler_fence(Ordering::Acquire);
        let t = f(unsafe { &mut *self.cells.get() });
        compiler_fence(Ordering::Release);
        self.busy.store(false, Ordering::Relaxed);
        Some(t)
    }
}

/// Size and alignment as `MIDDLE` and `LARGE` know them.
#[inline]
fn adjust(l: Layout) -> (usize, usize) {
    let grain = if l.size() > BIG { BIG_GRAIN } else { GRAIN };
    (align_up(l.size().max(MIN), grain), l.align().max(GRAIN))
}

unsafe impl GlobalAlloc for Allocator {
    // Not preemptible. A thread switched out mid-allocation leaves a list
    // locked, and the next thread to allocate - which on this kernel is the
    // next thread to do almost anything - spins on it forever.
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let np = NoPreempt::new();
        let Some(class) = class_of(layout.size(), layout.align()) else { return other(layout) };
        match CORES[np.core()].with(|c| c.pop(class)) {
            Some(Some(cell)) => cell,
            Some(None) => refill(np.core(), class),
            None => nested(class),
        }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let np = NoPreempt::new();
        let Some(class) = class_of(layout.size(), layout.align()) else { return give_back(ptr, layout) };
        match CORES[np.core()].with(|c| unsafe { c.push(class, ptr) }) {
            Some(false) => {}
            Some(true) => spill(np.core(), class),
            // Lost rather than waited for: whoever was interrupted has what
            // this needs.
            None if crate::ending::here() => last_back(ptr, size_of_class(class)),
            None => { NESTED.fetch_add(1, Ordering::Relaxed); }
        }
    }

    /// In place where the block it has is already of the new size.
    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        let same = match (class_of(layout.size(), layout.align()), class_of(size, layout.align())) {
            (Some(a), Some(b)) => a == b,
            (None, None) => adjust(layout) == adjust(new) && (size > BIG) == (layout.size() > BIG),
            _ => false,
        };
        if same {
            return ptr;
        }
        unsafe {
            let to = self.alloc(new);
            if !to.is_null() {
                core::ptr::copy_nonoverlapping(ptr, to, layout.size().min(size));
                self.dealloc(ptr, layout);
            }
            to
        }
    }
}

/// This core has no cell of the class: a batch from the rest, a new slab if
/// they have none, a single page if there is no slab.
#[cold]
fn refill(core: usize, class: usize) -> *mut u8 {
    // The lock for as long as the batch takes and no longer; the slab is
    // got without it. `None` is a handler's, which does not come here.
    let filled = |core: usize| {
        let mut shared = SHARED.lock();
        CORES[core].with(|c| c.fill(class, &mut shared) .then(|| c.pop(class)).flatten()).flatten()
    };
    if let Some(cell) = filled(core) {
        return cell;
    }
    let slab = middle(SLAB, SLAB).map(|at| (at, SLAB)).or_else(|| {
        use x86_64::structures::paging::FrameAllocator;
        let f = crate::memory::GlobalFrames.allocate_frame()?;
        GROWN.fetch_add(4096, Ordering::Relaxed);
        Some(((crate::memory::phys_offset() + f.start_address().as_u64()).as_u64() as usize, 4096))
    });
    let Some((at, bytes)) = slab else { return core::ptr::null_mut() };
    unsafe { SHARED.lock().slab(class, at, bytes) };
    filled(core).unwrap_or(core::ptr::null_mut())
}

#[cold]
fn spill(core: usize, class: usize) {
    let mut shared = SHARED.lock();
    CORES[core].with(|c| c.spill(class, &mut shared));
}

/// For a handler that interrupted an allocation: a block of its own from
/// `MIDDLE`, if that is not what it interrupted. It comes back as a cell.
#[cold]
fn nested(class: usize) -> *mut u8 {
    if crate::ending::here() {
        return last(size_of_class(class), size_of_class(class));
    }
    NESTED.fetch_add(1, Ordering::Relaxed);
    let size = size_of_class(class);
    MIDDLE.try_lock().and_then(|mut m| m.take(size.max(GRAIN), size.max(GRAIN)))
        .map_or(core::ptr::null_mut(), |at| at as *mut u8)
}

/// Something done with every list held: for `crash`.
pub fn held<T>(f: impl FnOnce() -> T) -> T {
    let _held = (MIDDLE.lock(), LARGE.lock(), SHARED.lock());
    f()
}

/// For the core that is ending the machine (`ending.rs`): its cells count as
/// in use from here on, so everything it asks for goes past them to `last`,
/// and what it gives back is let lie. Whoever had a list locked is not
/// coming back, or is this very core.
pub fn ending() {
    CORES[crate::percpu::core_index()].busy.store(true, Ordering::Relaxed);
}

/// What the end is said with: front to back, and back again by whoever gives
/// back what it took last, which is what printing a line does.
const REST_SIZE: usize = 512 << 10;
#[repr(align(4096))]
struct Rest(UnsafeCell<[u8; REST_SIZE]>);
unsafe impl Sync for Rest {}
static REST: Rest = Rest(UnsafeCell::new([0; REST_SIZE]));
static REST_USED: AtomicUsize = AtomicUsize::new(0);

#[cold]
fn last(size: usize, align: usize) -> *mut u8 {
    let base = REST.0.get() as usize;
    let at = align_up(base + REST_USED.load(Ordering::Relaxed), align);
    if align > 4096 || size > (base + REST_SIZE).saturating_sub(at) {
        return core::ptr::null_mut();
    }
    REST_USED.store(at + size - base, Ordering::Relaxed);
    at as *mut u8
}

#[cold]
fn last_back(ptr: *mut u8, size: usize) {
    let at = (ptr as usize).wrapping_sub(REST.0.get() as usize);
    if at < REST_SIZE && at + size == REST_USED.load(Ordering::Relaxed) {
        REST_USED.store(at, Ordering::Relaxed);
    }
}

/// What is not small.
#[cold]
fn other(layout: Layout) -> *mut u8 {
    if crate::ending::here() {
        return last(layout.size(), layout.align());
    }
    if whole_page(layout) {
        return page();
    }
    LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
    let (size, align) = adjust(layout);
    let got = if layout.size() > BIG {
        let got = large(size, align);
        if got.is_some() {
            LARGE_LIVE.fetch_add(size, Ordering::Relaxed);
            // Counting everybody's is a walk over all the cores, so the
            // most there has been is looked at here and when it is asked.
            used();
        }
        got
    } else {
        let got = middle(size, align);
        if got.is_some() {
            MIDDLE_LIVE.fetch_add(size, Ordering::Relaxed);
        }
        got
    };
    got.map_or(core::ptr::null_mut(), |at| at as *mut u8)
}

#[cold]
fn give_back(ptr: *mut u8, layout: Layout) {
    if crate::ending::here() {
        return last_back(ptr, layout.size());
    }
    if whole_page(layout) {
        return page_back(ptr);
    }
    let (size, _) = adjust(layout);
    if layout.size() > BIG {
        LARGE_LIVE.fetch_sub(size, Ordering::Relaxed);
        unsafe { LARGE.lock().add(ptr as usize, size) };
    } else {
        MIDDLE_LIVE.fetch_sub(size, Ordering::Relaxed);
        unsafe { MIDDLE.lock().add(ptr as usize, size) };
    }
}

/// Whether this is a page asked for whole and on its own boundary.
fn whole_page(l: Layout) -> bool {
    adjust(l) == (4096, 4096)
}

/// One frame of the machine's memory, by the kernel's view of all of it.
///
/// What a stick has in memory is in these (`pages.rs`), and that is as much
/// as the machine can spare. In `MIDDLE` each one given back walked the
/// list of what is free to its place, among all the holes the others had
/// left; and what `MIDDLE` has grown by it never gives back. A frame costs
/// the same whatever is out, and is everybody's again the moment it is
/// let go of.
///
/// Null when memory is short, as anything here may be: never a frame that
/// a program was promised (`vm::fits`). Whoever asks for a page like this
/// must be able to do without.
fn page() -> *mut u8 {
    use x86_64::structures::paging::FrameAllocator;
    let offset = crate::memory::phys_offset().as_u64();
    if offset == 0 || !crate::vm::fits(1) {
        return core::ptr::null_mut();
    }
    match crate::memory::GlobalFrames.allocate_frame() {
        Some(f) => {
            PAGES.fetch_add(1, Ordering::Relaxed);
            (offset + f.start_address().as_u64()) as *mut u8
        }
        None => core::ptr::null_mut(),
    }
}

fn page_back(ptr: *mut u8) {
    use x86_64::structures::paging::{FrameDeallocator, PhysFrame, Size4KiB};
    let offset = crate::memory::phys_offset().as_u64();
    let f: PhysFrame<Size4KiB> = PhysFrame::containing_address(x86_64::PhysAddr::new(ptr as u64 - offset));
    unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    PAGES.fetch_sub(1, Ordering::Relaxed);
}

fn middle(size: usize, align: usize) -> Option<usize> {
    if let Some(at) = MIDDLE.lock().take(size, align) {
        return Some(at);
    }
    // More of it, in pieces that are never given back: what is in them is
    // small and would not all go at once.
    let more = align_up(size + align, STEP);
    if let Some(at) = large(more, STEP) {
        MIDDLE_HAS.fetch_add(more, Ordering::Relaxed);
        let mut m = MIDDLE.lock();
        unsafe { m.add(at, more) };
        return m.take(size, align);
    }
    // The last there is.
    let kept = KEPT_BACK.swap(0, Ordering::AcqRel);
    if kept == 0 {
        return None;
    }
    MIDDLE_HAS.fetch_add(STEP, Ordering::Relaxed);
    let mut m = MIDDLE.lock();
    unsafe { m.add(kept, STEP) };
    m.take(size, align)
}

fn large(size: usize, align: usize) -> Option<usize> {
    if let Some(at) = LARGE.lock().take(size, align) {
        return Some(at);
    }
    // A run from memory nobody has had yet. Runs follow one another, so the
    // new one joins the last. Not what programs have been promised.
    let more = align_up(size.checked_add(if align > STEP { align } else { 0 })?, STEP);
    let pages = (more / 4096) as u64;
    if !MAY_GROW.load(Ordering::Relaxed) || !crate::vm::take(pages) {
        return None;
    }
    let run = crate::memory::allocate_run(pages, HUGE)?;
    let at = (crate::memory::phys_offset() + run.start_address().as_u64()).as_u64() as usize;
    GROWN.fetch_add(more, Ordering::Relaxed);
    let mut l = LARGE.lock();
    unsafe { l.add(at, more) };
    l.take(size, align)
}

/// Gives pages it grew by and does not use back to everybody, `pages` of
/// them or what there are. How many.
pub fn trim(pages: u64) -> u64 {
    use x86_64::structures::paging::{FrameDeallocator, PhysFrame, Size4KiB};
    let offset = crate::memory::phys_offset().as_u64() as usize;
    if GROWN.load(Ordering::Relaxed) == 0 || offset == 0 {
        return 0;
    }
    let _np = NoPreempt::new();
    let mut list = LARGE.lock();
    // What `init` mapped lies elsewhere, and stays.
    let grown = if HEAP_START > offset { offset..HEAP_START } else { offset..usize::MAX };
    let given = list.give_up(grown, 4096, (pages as usize).saturating_mul(4096), |at| {
        let f: PhysFrame<Size4KiB> =
            PhysFrame::containing_address(x86_64::PhysAddr::new((at - offset) as u64));
        unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    });
    GROWN.fetch_sub(given.min(GROWN.load(Ordering::Relaxed)), Ordering::Relaxed);
    given as u64 / 4096
}

/// Whether it may take more from the frame allocator, for a check that
/// wants to see it full. What it was.
pub fn may_grow(yes: bool) -> bool {
    MAY_GROW.swap(yes, Ordering::AcqRel)
}

/// `len` zeroed bytes, or None when there is no memory for them.
///
/// `vec!` stops the machine there. That is right for the few bytes the
/// kernel cannot go on without, and wrong for a buffer whose size a file
/// or a program chose: those are refused instead.
pub fn zeroed(len: usize) -> Option<alloc::vec::Vec<u8>> {
    filled(len, 0)
}

/// The same of anything.
pub fn filled<T: Clone>(len: usize, with: T) -> Option<alloc::vec::Vec<T>> {
    let mut v = alloc::vec::Vec::new();
    v.try_reserve_exact(len).ok()?;
    v.resize(len, with);
    Some(v)
}

/// Takes `len` bytes, writes to the first page and the last, and gives them
/// back. For a check that wants to do it a thousand times.
pub fn zeroed_page_at_least(len: usize) -> bool {
    let mut v = alloc::vec::Vec::<u8>::new();
    if v.try_reserve_exact(len).is_err() || len == 0 {
        return false;
    }
    let at = v.as_mut_ptr();
    unsafe {
        at.write_volatile(1);
        at.add(len - 1).write_volatile(2);
        at.read_volatile() == 1
    }
}

/// Bytes in use, and the most there have been when somebody looked, which is
/// here and at every large allocation.
///
/// Exact when nobody else allocates meanwhile: each core counts its own.
pub fn used() -> (usize, usize) {
    let small: isize = CORES.iter().map(|c| unsafe { (*c.cells.get()).live }).sum();
    let live = MIDDLE_LIVE.load(Ordering::Relaxed) + LARGE_LIVE.load(Ordering::Relaxed) + small.max(0) as usize
        + PAGES.load(Ordering::Relaxed) * 4096;
    let peak = PEAK.fetch_max(live, Ordering::Relaxed).max(live);
    (live, peak)
}

/// How it stands, for `mem` and the checks.
pub struct Standing {
    pub small: usize,
    pub slabs: usize,
    pub middle: usize,
    pub middle_has: usize,
    pub middle_blocks: usize,
    pub middle_walked: usize,
    pub large: usize,
    pub large_has: usize,
    pub large_blocks: usize,
    pub large_walked: usize,
    pub grown: usize,
    pub largest: usize,
    pub nested: usize,
    pub kept_back: bool,
}

pub fn standing() -> Standing {
    let _np = NoPreempt::new();
    let small: isize = CORES.iter().map(|c| unsafe { (*c.cells.get()).live }).sum();
    let slabs = SHARED.lock().slabs;
    let (middle_blocks, middle_walked) = { let m = MIDDLE.lock(); (m.blocks, m.walked) };
    let (free, large_blocks, large_walked) = { let l = LARGE.lock(); (l.free, l.blocks, l.walked) };
    let large = LARGE_LIVE.load(Ordering::Relaxed);
    Standing {
        small: small.max(0) as usize, slabs,
        middle: MIDDLE_LIVE.load(Ordering::Relaxed), middle_has: MIDDLE_HAS.load(Ordering::Relaxed),
        middle_blocks, middle_walked, large, large_has: large + free, large_blocks, large_walked,
        grown: GROWN.load(Ordering::Relaxed), largest: LARGEST.load(Ordering::Relaxed),
        nested: NESTED.load(Ordering::Relaxed), kept_back: KEPT_BACK.load(Ordering::Relaxed) != 0,
    }
}

/// What there is without growing: bytes free in total, and the largest
/// single block.
///
/// The two are not the same number and the difference is the whole
/// story when an allocation fails. A free list holding sixty megabytes
/// in scattered pieces cannot satisfy a request for twenty-four in one,
/// and "allocation of 25165824 bytes failed" says nothing about which
/// of the two it ran into. This is what makes that message answerable.
pub fn room() -> (usize, usize) {
    let _np = NoPreempt::new();
    let (a, b) = { let m = MIDDLE.lock(); (m.free, m.largest()) };
    let (c, d) = { let l = LARGE.lock(); (l.free, l.largest()) };
    (a + c, b.max(d))
}
