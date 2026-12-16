//! Message-signalled interrupts, which is how modern devices interrupt.
//!
//! The old way is a wire. A device pulls a pin, something routes the pin
//! to an interrupt controller, and the controller tells a core. The
//! trouble is that the pin says only that *something* happened: four
//! devices often share one, so every driver on it has to be asked
//! whether this was theirs, in order, every time. And a device with
//! sixteen queues has one pin for all of them.
//!
//! MSI replaced the wire with a memory write. The device writes a value
//! to an address, and on x86 that address range is wired to the local
//! APICs: the low bits of the address say which core, and the value
//! written says which vector. So a device can have as many distinct
//! interrupts as it has entries in its table, each landing on a vector
//! of its own, on a core of its own, with nothing shared and nobody to
//! ask. MSI-X is the same idea with the table in device memory rather
//! than in configuration space, which is what makes two thousand of them
//! possible.
//!
//! Every device this kernel will ever want needs this. A disk wants one
//! interrupt per queue so that completions do not serialise through one
//! core. A network card wants one per receive ring. A graphics adapter
//! will not work any other way at all.
//!
//! What this does not do: interrupt remapping. On a machine with an IOMMU
//! the addresses below can be made to go through a table that the kernel
//! controls, which is what stops a device writing an arbitrary interrupt
//! to an arbitrary core. Without it, a device that misbehaves - or one
//! told to misbehave - can raise any vector it likes. That is a real gap
//! and it is named here rather than left to be discovered.

use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

/// The capability id for MSI-X in the PCI capability list.
const MSIX: u8 = 0x11;

/// Message Control is the top half of the dword the capability starts
/// with, so it is read by shifting rather than by a separate offset.
const CONTROL_ENABLE: u32 = 1 << 15;
const CONTROL_FUNCTION_MASK: u32 = 1 << 14;
const CONTROL_SIZE: u32 = 0x7FF;

/// Table offset and which BAR it is in.
const TABLE: u8 = 0x04;

/// Where device tables get mapped, next to the register windows the
/// network cards already use.
pub const WINDOW: u64 = 0x_7777_0000_0000 + 0xA_0000;
/// Room for each device's table, so two devices do not land on one
/// another.
pub const WINDOW_STRIDE: u64 = 0x1_0000;

/// Where the local APICs answer. Not a choice: the processor decodes
/// this range itself.
const APIC_WINDOW: u64 = 0xFEE0_0000;

/// One device's table, mapped and ready to be programmed.
pub struct Table {
    at: crate::pci::Address,
    capability: u8,
    /// Where the entries are, in this kernel's address space.
    entries: *mut u32,
    pub count: usize,
}

impl Table {
    /// Finds the capability, maps the table, and leaves it disabled with
    /// every entry masked.
    ///
    /// Disabled and masked is the only safe state to be in while the
    /// entries hold whatever the firmware left there. A device enabled
    /// before its entries are written would raise an interrupt on a
    /// vector nobody claimed, to a core that may not exist.
    pub fn open(
        device: &crate::pci::Device,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl x86_64::structures::paging::FrameAllocator<Size4KiB> + ?Sized),
        window: VirtAddr,
    ) -> Option<Table> {
        let capability = device.capability(MSIX)?;
        let control = device.at.read(capability) >> 16;
        let count = ((control & CONTROL_SIZE) + 1) as usize;

        let table = device.at.read(capability + TABLE);
        let which_bar = (table & 0x7) as u8;
        let offset = (table & !0x7) as u64;
        let bar = device.bar(which_bar)?;

        // The table may straddle a page, and a device may have hundreds
        // of entries - sixteen bytes each.
        let first = (bar + offset) & !0xFFF;
        let span = (bar + offset + (count * 16) as u64) - first;
        let pages = span.div_ceil(4096);

        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_CACHE
            | PageTableFlags::WRITE_THROUGH;
        for page in 0..pages {
            let at = window + page * 4096;
            let frame =
                PhysFrame::containing_address(PhysAddr::new(first + page * 4096));
            let page: Page<Size4KiB> = Page::containing_address(at);
            unsafe {
                match mapper.map_to(page, frame, flags, frames) {
                    Ok(flush) => flush.flush(),
                    // Already mapped is not a failure - a second device
                    // behind the same BAR page would do this.
                    Err(_) => {}
                }
            }
        }

        let entries = (window + ((bar + offset) & 0xFFF)).as_mut_ptr::<u32>();

        // What is actually at that address, before anything is written.
        // At reset every entry's vector control says masked, which is a
        // one, and the address words are zero. Anything else means the
        // offset was decoded wrong and these writes are going into the
        // device's registers - which reads back exactly the same way, so
        // reading back what was written proves nothing on its own.
        crate::diag!(
            "msi-x: capability at {:#04x}, table dword {:#010x} -> bar {} offset {:#x}, \
bar {:#x}, entry 0 at {:#x}; reset state {:#010x} {:#010x} {:#010x} {:#010x}",
            capability, table, which_bar, offset, bar, bar + offset,
            unsafe { entries.read_volatile() },
            unsafe { entries.add(1).read_volatile() },
            unsafe { entries.add(2).read_volatile() },
            unsafe { entries.add(3).read_volatile() },
        );

        // Mask the whole function before anything else, then every entry
        // individually, so that enabling later cannot deliver anything
        // that has not been deliberately set up.
        let built = Table {
            at: device.at,
            capability,
            entries,
            count,
        };
        built.set_control(CONTROL_FUNCTION_MASK);
        for index in 0..count {
            built.mask(index, true);
        }
        Some(built)
    }

    fn set_control(&self, bits: u32) {
        // Message Control is the top half of the dword that starts the
        // capability, and configuration space is written a dword at a
        // time - so the capability id and the next pointer in the low
        // half have to be preserved.
        let whole = self.at.read(self.capability);
        self.at
            .write(self.capability, (whole & 0x0000_FFFF) | (bits << 16));
    }

    fn control(&self) -> u32 {
        self.at.read(self.capability) >> 16
    }

    fn entry(&self, index: usize) -> *mut u32 {
        unsafe { self.entries.add(index * 4) }
    }

    /// Points one entry at a vector on a core.
    ///
    /// The address says which core and the data says which vector, which
    /// is the whole of the format. Delivery mode is left at zero -
    /// fixed, edge triggered - because every other mode exists for cases
    /// this does not have: lowest priority needs the hardware to pick a
    /// core, and NMI and SMI are not interrupts a driver should be able
    /// to raise.
    pub fn aim(&self, index: usize, apic_id: u32, vector: u8) {
        if index >= self.count {
            return;
        }
        let entry = self.entry(index);
        unsafe {
            // Masked while it is being changed. An entry half written -
            // new address, old vector - would deliver to the wrong
            // handler, and the window is small rather than absent.
            entry.add(3).write_volatile(1);
            entry.write_volatile((APIC_WINDOW | ((apic_id as u64) << 12)) as u32);
            entry.add(1).write_volatile(0);
            entry.add(2).write_volatile(vector as u32);
        }
    }

    pub fn mask(&self, index: usize, masked: bool) {
        if index >= self.count {
            return;
        }
        unsafe {
            self.entry(index)
                .add(3)
                .write_volatile(if masked { 1 } else { 0 })
        };
    }

    /// Lets the device deliver. Call once the entries that matter are
    /// aimed and unmasked.
    pub fn enable(&self) {
        // The legacy pin has to be turned off, or a device may signal
        // both ways and the pin interrupt will never be acknowledged.
        // Only the command half. The top half is status, whose bits are
        // cleared by writing one to them - so writing the register back
        // whole acknowledges errors nobody has looked at.
        let command = self.at.read(0x04) & 0xFFFF;
        self.at.write(0x04, command | (1 << 10));
        self.set_control(CONTROL_ENABLE);
    }

    pub fn disable(&self) {
        self.set_control(CONTROL_FUNCTION_MASK);
    }

    pub fn is_enabled(&self) -> bool {
        self.control() & CONTROL_ENABLE != 0
    }

    /// What one entry currently holds, for reporting. A driver that is
    /// not being interrupted is usually a table that was not written
    /// where it was thought to have been.
    pub fn describe(&self, index: usize) -> (u32, u32, u32) {
        if index >= self.count {
            return (0, 0, 0);
        }
        let entry = self.entry(index);
        unsafe {
            (
                entry.read_volatile(),
                entry.add(2).read_volatile(),
                entry.add(3).read_volatile(),
            )
        }
    }
}

// The table is device memory reached through a kernel mapping, which is
// the same on every core. Sending one between threads is no less safe
// than the pointer arithmetic already is.
unsafe impl Send for Table {}
unsafe impl Sync for Table {}
