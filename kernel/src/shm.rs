//! Memory two processes can both see.
//!
//! Every other region a process has is its own: the loader maps private
//! frames into a private address space, which is the whole point of
//! having address spaces. This is the deliberate exception - the same
//! physical frames mapped into two of them, so a write by one is a read
//! by the other with nothing in between.
//!
//! It exists because a program asked. `busybox`'s shell has no `fork` on
//! Windows, so it re-runs itself and hands the child the state it would
//! have inherited - through a named mapping, created by the parent and
//! opened by the child. Without this the shell runs a single command and
//! then says it cannot spawn a shell.
//!
//! A region is named, and a name is how the two sides find each other:
//! there is no inheritance to carry a handle across, and asking for the
//! same string is the only thing a parent and a child reliably agree on.
//!
//! What this is not: file-backed. Windows calls these file mappings and
//! can back one with a file on disk; these are backed by nothing but
//! frames, which is the case every caller here actually uses - a mapping
//! handle of `INVALID_HANDLE_VALUE` means "page file", and the page file
//! is where this stops.

use alloc::string::String;
use alloc::vec::Vec;
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB};

/// One named region, and who still wants it.
struct Region {
    name: String,
    /// The frames themselves, in order. Held here rather than in either
    /// process, because the region outlives whichever one made it.
    frames: Vec<PhysFrame<Size4KiB>>,
    /// How many handles are open on it. The frames go back when this
    /// reaches zero and not before - a parent that exits while its
    /// child is still reading would otherwise hand the child's memory
    /// to the next allocation.
    holders: usize,
}

static REGIONS: crate::lock::Mutex<Vec<Option<Region>>> = crate::lock::Mutex::new(Vec::new());

/// Makes a region, or takes another handle on one that exists.
///
/// Returns a handle, how many bytes it is, and whether it was there
/// already - which `CreateFileMapping` reports as ERROR_ALREADY_EXISTS.
/// The size is reported because an existing region keeps the size it was
/// made with: a second caller asking for more does not get more, and
/// silently handing back a smaller region than asked for is how a program
/// writes past the end of one.
///
/// The handle is the whole system's - an index here. A program never sees
/// it: the system call gives the program a number in its own table
/// (`Process::mappings`), so one program cannot name another's region.
pub fn create(name: &str, bytes: u64) -> Option<(u64, u64, bool)> {
    let pages = bytes.div_ceil(0x1000).max(1);

    let mut regions = REGIONS.lock();
    if let Some(i) = regions
        .iter()
        .position(|r| r.as_ref().is_some_and(|r| r.name == name))
    {
        let region = regions[i].as_mut()?;
        region.holders += 1;
        let size = region.frames.len() as u64 * 0x1000;
        return Some((i as u64 + 1, size, true));
    }

    // A bound, because the size comes from a program and nothing else
    // limits it: a gigabyte. And the frames must be ones nobody was
    // promised: committed memory not yet touched has a claim on the free
    // frames (`vm::take`), and taking them here would leave a later touch
    // with nothing.
    if pages > 1 << 18 || !crate::vm::take(pages) {
        return None;
    }
    let mut frames = Vec::new();
    for _ in 0..pages {
        match crate::memory::GlobalFrames.allocate_frame() {
            Some(f) => {
                // Zeroed before anybody can see it. A shared region
                // handed over holding the last process's bytes is the
                // same leak the loader zeroes its regions to avoid, and
                // worse here because two processes see it.
                unsafe {
                    let at = crate::memory::phys_offset() + f.start_address().as_u64();
                    core::ptr::write_bytes(at.as_mut_ptr::<u8>(), 0, 0x1000);
                }
                frames.push(f);
            }
            None => {
                // Give back what was taken. A half-made region is worse
                // than none: it holds frames nothing will ever free.
                for f in frames {
                    unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
                }
                return None;
            }
        }
    }

    let size = frames.len() as u64 * 0x1000;
    let slot = regions.iter().position(|r| r.is_none()).unwrap_or_else(|| {
        regions.push(None);
        regions.len() - 1
    });
    regions[slot] = Some(Region {
        name: String::from(name),
        frames,
        holders: 1,
    });
    Some((slot as u64 + 1, size, false))
}

/// Takes another handle on a region that already exists, and nothing
/// else - this is `OpenFileMapping`, which must not create one. A child
/// that creates the region it meant to open gets a region of zeroes and
/// no indication that the parent's is somewhere else.
pub fn open(name: &str) -> Option<(u64, u64)> {
    let mut regions = REGIONS.lock();
    let i = regions
        .iter()
        .position(|r| r.as_ref().is_some_and(|r| r.name == name))?;
    let region = regions[i].as_mut()?;
    region.holders += 1;
    Some((i as u64 + 1, region.frames.len() as u64 * 0x1000))
}

/// Takes another handle on a region by its index rather than its name,
/// for inheriting: a child gets a holder on each of its parent's, and
/// the parent is then free to close its own.
pub fn hold(handle: u64) -> bool {
    let Some(index) = handle.checked_sub(1) else {
        return false;
    };
    let mut regions = REGIONS.lock();
    match regions.get_mut(index as usize).and_then(|r| r.as_mut()) {
        Some(region) => {
            region.holders += 1;
            true
        }
        None => false,
    }
}

/// The frames of a region, with a holder taken on it in the same breath,
/// for a caller about to map them. The view the frames go into is what
/// holds the region from then on; taking the hold after mapping left a
/// moment where the last handle closing freed frames already mapped.
pub fn frames_and_hold(handle: u64) -> Option<Vec<PhysFrame<Size4KiB>>> {
    let mut regions = REGIONS.lock();
    let region = regions.get_mut((handle.checked_sub(1)?) as usize)?.as_mut()?;
    region.holders += 1;
    Some(region.frames.clone())
}

/// Drops a handle, and the region with the last of them.
pub fn close(handle: u64) -> bool {
    let Some(index) = handle.checked_sub(1) else {
        return false;
    };
    let mut regions = REGIONS.lock();
    let Some(slot) = regions.get_mut(index as usize) else {
        return false;
    };
    let Some(region) = slot.as_mut() else {
        return false;
    };
    region.holders -= 1;
    if region.holders > 0 {
        return true;
    }
    let taken = slot.take();
    // The lock is dropped before the frames go back, because the frame
    // allocator takes locks of its own and holding two in one order here
    // and the other order elsewhere is how a kernel stops.
    drop(regions);
    if let Some(region) = taken {
        for f in region.frames {
            unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
        }
    }
    true
}

/// How many regions exist, for the prompt and for a check.
pub fn count() -> usize {
    REGIONS.lock().iter().filter(|r| r.is_some()).count()
}
