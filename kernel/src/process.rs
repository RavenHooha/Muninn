//! An address space of its own.
//!
//! Up to now ring 3 lived in a hole in the kernel's page tables. The
//! processor stopped it reading kernel memory, which is most of what
//! isolation means and not all of it: one program, at one fixed set of
//! addresses, visible in every page table there was. Two programs could
//! not both exist, and neither could be put anywhere but there.
//!
//! So each process gets its own top-level table. The kernel's entries
//! are copied into it - every one of them, because interrupts, system
//! calls and faults all execute with the process's tables loaded and
//! would fault on the first instruction otherwise. One slot is left
//! out of that copy and built fresh, and that slot is the process.
//!
//! Sharing the kernel's entries by copying the top level means the
//! kernel's mappings are the same physical tables in every address
//! space, so a change the kernel makes to its own memory is seen
//! everywhere without walking a list of processes. It also means a
//! process cannot be given anything outside its own slot, which is the
//! property that matters.

use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, OffsetPageTable, PageTable, PageTableFlags,
    PhysFrame, Size4KiB,
};
use x86_64::VirtAddr;

use crate::memory::FrameAlloc;

/// Which of the 512 top-level slots belongs to user space.
///
/// Each covers 512 GiB. Everything the kernel has - its image, its
/// stacks, its heap and the window onto physical memory - is in slot 0
/// on this machine, so a process cannot be given a private slice of
/// that one without splitting it. It gets a different slot entirely.
pub const USER_SLOT: usize = 16;

/// How much one top-level slot covers.
pub const SLOT_SIZE: u64 = 1 << 39;

/// The first address in that slot: slot number times 512 GiB.
pub const USER_BASE: u64 = (USER_SLOT as u64) << 39;

pub struct AddressSpace {
    pml4: PhysFrame,
    phys_offset: VirtAddr,
}

impl AddressSpace {
    /// Builds one, sharing the kernel and owning nothing else.
    pub fn new(phys_offset: VirtAddr, frames: &mut FrameAlloc) -> Option<Self> {
        let pml4 = frames.allocate_frame()?;
        let table = unsafe { &mut *table_at(phys_offset, pml4) };
        table.zero();

        let (active, _) = Cr3::read();
        let kernel = unsafe { &*table_at(phys_offset, active) };

        for (i, entry) in kernel.iter().enumerate() {
            if i == USER_SLOT {
                // Whatever the kernel has here, the process does not
                // inherit it. If the kernel ever starts using this
                // slot, that is a collision and silently sharing it
                // would be the worst possible way to find out.
                if !entry.is_unused() {
                    crate::serial_println!(
                        "  slot {} is not free - user space has nowhere to live",
                        USER_SLOT
                    );
                    return None;
                }
                continue;
            }
            table[i] = entry.clone();
        }

        Some(Self { pml4, phys_offset })
    }

    /// A mapper onto this space rather than the running one.
    ///
    /// # Safety
    /// The returned mapper writes page tables for an address space that
    /// may not be loaded. Mapping something into it is fine; reading
    /// through those mappings is not, until it is.
    pub unsafe fn mapper(&mut self) -> OffsetPageTable<'_> {
        let table = unsafe { &mut *table_at(self.phys_offset, self.pml4) };
        unsafe { OffsetPageTable::new(table, self.phys_offset) }
    }

    /// The flags every level of a user mapping needs.
    ///
    /// The processor ANDs the user bit down the hierarchy, so a page
    /// marked user-accessible underneath a table that is not might as
    /// well not be - and the fault says "protection violation" without
    /// a hint that the entry three levels up is the problem.
    pub fn parent_flags() -> PageTableFlags {
        PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
    }

    /// Loads it. Returns the one that was loaded before, to put back.
    ///
    /// # Safety
    /// Everything executing at the moment of the switch has to be
    /// mapped in the new space too, which for this kernel means its
    /// slot 0 entries were copied - they are, in `new`.
    pub unsafe fn activate(&self) -> PhysFrame {
        let (old, flags) = Cr3::read();
        unsafe { Cr3::write(self.pml4, flags) };
        old
    }

    /// # Safety
    /// `frame` must be a top-level table that maps the code about to
    /// run - in practice, whatever `activate` handed back.
    pub unsafe fn restore(frame: PhysFrame) {
        let (_, flags) = Cr3::read();
        unsafe { Cr3::write(frame, flags) };
    }

    /// Hands the frames back. Only the ones this space owns: the
    /// kernel's tables are shared and freeing those would take the
    /// machine down with every other address space.
    ///
    /// # Safety
    /// The space must not be loaded on any core.
    pub unsafe fn release(self, frames: &mut FrameAlloc) {
        let table = unsafe { &*table_at(self.phys_offset, self.pml4) };
        let slot = &table[USER_SLOT];
        if !slot.is_unused() {
            unsafe { self.free_below(slot.frame().ok(), 3, frames) };
        }
        unsafe { frames.deallocate_frame(self.pml4) };
    }

    /// Walks down the process's own subtree, freeing as it goes.
    ///
    /// `level` is how many levels of table are still below this frame:
    /// 3 at the page-directory-pointer, 0 at a leaf.
    unsafe fn free_below(
        &self,
        frame: Option<PhysFrame>,
        level: u8,
        frames: &mut FrameAlloc,
    ) {
        let Some(frame) = frame else { return };
        if level > 0 {
            let table = unsafe { &*table_at(self.phys_offset, frame) };
            for entry in table.iter() {
                if entry.is_unused() {
                    continue;
                }
                if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
                    unsafe { frames.deallocate_frame(entry.frame().unwrap()) };
                    continue;
                }
                unsafe { self.free_below(entry.frame().ok(), level - 1, frames) };
            }
        }
        unsafe { frames.deallocate_frame(frame) };
    }
}

fn table_at(phys_offset: VirtAddr, frame: PhysFrame<Size4KiB>) -> *mut PageTable {
    (phys_offset + frame.start_address().as_u64()).as_mut_ptr()
}

