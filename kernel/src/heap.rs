//! The kernel heap, and the allocator behind it.
//!
//! The allocator is a sorted free list with coalescing. The plan names this
//! as a shortcut that gets replaced by slab once allocation patterns are
//! visible, so it is deliberately small and sits behind `GlobalAlloc` —
//! swapping it touches one file.

use core::alloc::{GlobalAlloc, Layout};
use core::mem::{align_of, size_of};
use core::ptr;
use crate::lock::Mutex;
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
/// What is the size of a screen does not come from here any more, except
/// the console's own shadow and the wallpaper: a desktop's sessions and
/// windows take their surfaces from the frame allocator
/// (`screen::Pages::frames`), after a third image a window filled this.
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

    unsafe { ALLOCATOR.0.lock().add(HEAP_START, HEAP_SIZE) };
    Ok(used_huge)
}

// ---------------------------------------------------------------------

/// A free block. Lives inside the free memory it describes, so the list
/// costs nothing of its own.
struct Free {
    size: usize,
    next: *mut Free,
}

const MIN: usize = size_of::<Free>();

pub struct Heap {
    head: *mut Free,
    pub live: usize,
    pub peak: usize,
}

// The pointers only ever refer to heap memory, and every path through them
// is behind the global lock.
unsafe impl Send for Heap {}

const fn align_up(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

/// Every block is at least large enough to become a free-list node again,
/// and aligned enough to hold one.
fn adjust(l: Layout) -> (usize, usize) {
    let align = l.align().max(align_of::<Free>());
    let size = align_up(l.size(), align).max(MIN);
    (size, align)
}

impl Heap {
    pub const fn new() -> Self {
        Self { head: ptr::null_mut(), live: 0, peak: 0 }
    }

    /// Returns a region to the list, keeping it sorted by address and
    /// merging with either neighbour it touches. Without the merge the
    /// list fragments into unusable dust within minutes.
    pub unsafe fn add(&mut self, addr: usize, size: usize) {
        if size < MIN {
            return;
        }
        let node = addr as *mut Free;
        unsafe {
            (*node).size = size;
            (*node).next = ptr::null_mut();
        }

        let mut prev: *mut Free = ptr::null_mut();
        let mut cur = self.head;
        while !cur.is_null() && (cur as usize) < addr {
            prev = cur;
            cur = unsafe { (*cur).next };
        }

        unsafe {
            (*node).next = cur;
            if prev.is_null() {
                self.head = node;
            } else {
                (*prev).next = node;
            }

            if !cur.is_null() && addr + size == cur as usize {
                (*node).size += (*cur).size;
                (*node).next = (*cur).next;
            }
            if !prev.is_null() && prev as usize + (*prev).size == addr {
                (*prev).size += (*node).size;
                (*prev).next = (*node).next;
            }
        }
    }

    unsafe fn take(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = adjust(layout);
        let mut prev: *mut Free = ptr::null_mut();
        let mut cur = self.head;

        while !cur.is_null() {
            let base = cur as usize;
            let avail = unsafe { (*cur).size };
            // A gap too small to become a free block would be lost for
            // good. The first version of this skipped such a region
            // rather than leak it, which is correct about the leak and
            // catastrophic as a policy: once the list collapses to one
            // large block, if that block's base sits a few bytes off the
            // requested boundary, every aligned allocation is refused
            // while the whole heap stands free. That is what it did -
            // 320 bytes aligned to 64 failed with 128 MiB available,
            // because the one free block began 8 bytes off and 8 is too
            // small to be a node.
            //
            // So move forward to the next boundary that leaves a gap big
            // enough to return. That wastes up to one alignment of a
            // block instead of refusing the block.
            let mut start = align_up(base, align);
            let mut pad = start - base;
            if pad != 0 && pad < MIN {
                start = align_up(base + MIN, align);
                pad = start - base;
            }

            if avail >= pad + size {
                let next = unsafe { (*cur).next };
                if prev.is_null() {
                    self.head = next;
                } else {
                    unsafe { (*prev).next = next };
                }
                let tail = avail - pad - size;
                if pad >= MIN {
                    unsafe { self.add(base, pad) };
                }
                if tail >= MIN {
                    unsafe { self.add(start + size, tail) };
                }
                self.live += size;
                self.peak = self.peak.max(self.live);
                return start as *mut u8;
            }
            prev = cur;
            cur = unsafe { (*cur).next };
        }
        ptr::null_mut()
    }
}

pub struct Locked(Mutex<Heap>);

unsafe impl GlobalAlloc for Locked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Not preemptible. A thread switched out mid-allocation leaves
        // the free list locked, and the next thread to allocate - which
        // on this kernel is the next thread to do almost anything -
        // spins on it forever.
        let _np = crate::thread::NoPreempt::new();
        unsafe { self.0.lock().take(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _np = crate::thread::NoPreempt::new();
        let (size, _) = adjust(layout);
        let mut h = self.0.lock();
        h.live -= size;
        unsafe { h.add(ptr as usize, size) };
    }
}

#[global_allocator]
pub static ALLOCATOR: Locked = Locked(Mutex::new(Heap::new()));

/// `len` zeroed bytes, or None when the heap has no block that large.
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

/// Bytes in use, and the most there have been at once.
///
/// Copied out, so that nobody prints with the heap locked: printing
/// allocates, and `mem` at the prompt stopped the machine that way.
pub fn used() -> (usize, usize) {
    let _np = crate::thread::NoPreempt::new();
    let h = ALLOCATOR.0.lock();
    (h.live, h.peak)
}

/// What the heap has left: bytes free in total, and the largest single
/// block.
///
/// The two are not the same number and the difference is the whole
/// story when an allocation fails. A free list holding sixty megabytes
/// in scattered pieces cannot satisfy a request for twenty-four in one,
/// and "allocation of 25165824 bytes failed" says nothing about which
/// of the two it ran into. This is what makes that message answerable.
pub fn room() -> (usize, usize) {
    let _np = crate::thread::NoPreempt::new();
    let held = ALLOCATOR.0.lock();
    let mut total = 0usize;
    let mut largest = 0usize;
    let mut at = held.head;
    // Bounded: a corrupt list must not make reporting the heap hang.
    for _ in 0..100_000 {
        if at.is_null() {
            break;
        }
        let block = unsafe { &*at };
        total += block.size;
        largest = largest.max(block.size);
        at = block.next;
    }
    (total, largest)
}
