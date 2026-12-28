//! The other bus a keyboard can be on.
//!
//! Not everything with keys is on USB. Laptops increasingly hang their
//! internal keyboard and trackpad off an I2C bus instead, speaking a
//! protocol called HID-over-I2C, because it costs less board area and
//! less power than a USB hub nobody can unplug. On those machines the
//! xHCI driver finds a webcam, a bluetooth radio and nothing to type on.
//!
//! The controller is Synopsys DesignWare, licensed into both AMD and
//! Intel platforms, and the two expose it differently. Intel puts it on
//! the PCI bus where it can be found. AMD does not put it anywhere
//! findable without an AML interpreter — the firmware describes it in
//! the DSDT and nothing else — so the four windows it has used since
//! Family 17h are probed directly and the component type register is
//! asked whether anything is actually there.
//!
//! Probing a fixed address is the kind of shortcut that is either fine
//! or a fault, with nothing in between. It is fine here because the
//! register being read is a signature: a DesignWare I2C controller
//! answers 0x44570140 and nothing else does, so a wrong guess reads as
//! absence rather than as a controller that then misbehaves.

use alloc::vec::Vec;
use crate::lock::Mutex;
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

use crate::time;

// DesignWare I2C registers.
const IC_CON: u64 = 0x00;
const IC_TAR: u64 = 0x04;
const IC_DATA_CMD: u64 = 0x10;
const IC_FS_SCL_HCNT: u64 = 0x1C;
const IC_FS_SCL_LCNT: u64 = 0x20;
const IC_RAW_INTR_STAT: u64 = 0x34;
const IC_RX_TL: u64 = 0x38;
const IC_TX_TL: u64 = 0x3C;
const IC_CLR_TX_ABRT: u64 = 0x54;
const IC_ENABLE: u64 = 0x6C;
const IC_STATUS: u64 = 0x70;
const IC_TXFLR: u64 = 0x74;
const IC_RXFLR: u64 = 0x78;
const IC_TX_ABRT_SOURCE: u64 = 0x80;
const IC_ENABLE_STATUS: u64 = 0x9C;
const IC_COMP_PARAM_1: u64 = 0xF4;
const IC_COMP_VERSION: u64 = 0xF8;
const IC_COMP_TYPE: u64 = 0xFC;

/// What a DesignWare I2C controller answers at IC_COMP_TYPE. The whole
/// fixed-address probe rests on this being specific.
const DW_SIGNATURE: u32 = 0x4457_0140;

const STATUS_TFE: u32 = 1 << 2;
const STATUS_RFNE: u32 = 1 << 3;
const RAW_TX_ABRT: u32 = 1 << 6;
const ABRT_7B_ADDR_NOACK: u32 = 1 << 0;

/// Master mode, fast speed, 7-bit addressing, repeated start allowed,
/// the slave side switched off because we are never the slave.
const CON_MASTER_FAST: u32 = (1 << 0) | (2 << 1) | (1 << 5) | (1 << 6);

/// Where AMD has put these since Family 17h. Four controllers, one page
/// apart, and on most parts only one or two of them exist.
const AMD_WINDOWS: [u64; 4] = [0xFEDC_2000, 0xFEDC_3000, 0xFEDC_4000, 0xFEDC_5000];

/// Where the driver maps them. Clear of NVMe and xHCI.
const WINDOW: u64 = 0x_7779_0000_0000;

pub struct I2c {
    base: u64,
    pub phys: u64,
    pub version: u32,
    /// How deep the transmit FIFO is. A transfer longer than this has to
    /// be fed in pieces, and feeding it blind overruns silently.
    pub tx_depth: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Nobody acknowledged the address. Nothing is at it.
    NoDevice,
    /// The transfer was aborted for some other reason.
    Aborted(u32),
    /// The controller stopped answering.
    Timeout,
}

impl I2c {
    #[inline]
    fn r(&self, off: u64) -> u32 {
        unsafe { core::ptr::read_volatile((self.base + off) as *const u32) }
    }
    #[inline]
    fn w(&self, off: u64, v: u32) {
        unsafe { core::ptr::write_volatile((self.base + off) as *mut u32, v) }
    }

    /// Turning the controller off is a request, not an instruction: it
    /// finishes the byte it is on first. Writing IC_CON while it is
    /// still enabled is silently dropped, which looks like a controller
    /// that ignores its own configuration.
    fn disable(&self) -> bool {
        self.w(IC_ENABLE, 0);
        let deadline = time::cycles() + time::ms(50);
        while time::cycles() < deadline {
            if self.r(IC_ENABLE_STATUS) & 1 == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    fn enable(&self) {
        self.w(IC_ENABLE, 1);
    }

    /// Point the controller at one device. Changing the target needs the
    /// controller disabled on every part that matters.
    fn target(&self, address: u16) -> bool {
        if !self.disable() {
            return false;
        }
        self.w(IC_TAR, address as u32 & 0x3FF);
        self.enable();
        true
    }

    fn clear_abort(&self) -> u32 {
        let source = self.r(IC_TX_ABRT_SOURCE);
        let _ = self.r(IC_CLR_TX_ABRT);
        source
    }

    fn check_abort(&self) -> Option<Error> {
        if self.r(IC_RAW_INTR_STAT) & RAW_TX_ABRT == 0 {
            return None;
        }
        let source = self.clear_abort();
        // A device that is not there is the expected answer during a
        // scan, so it gets its own case rather than being lumped in with
        // bus faults.
        if source & ABRT_7B_ADDR_NOACK != 0 {
            Some(Error::NoDevice)
        } else {
            Some(Error::Aborted(source))
        }
    }

    fn wait_tx_room(&self) -> bool {
        let deadline = time::cycles() + time::ms(50);
        while time::cycles() < deadline {
            if self.r(IC_TXFLR) < self.tx_depth {
                return true;
            }
            if self.check_abort().is_some() {
                return false;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Write bytes, then read bytes, with a repeated start between them.
    ///
    /// This is the only shape HID-over-I2C ever needs: say which
    /// register, then read it, without letting go of the bus in between.
    /// A stop in the middle lets another master in and the device
    /// forgets which register was asked for.
    pub fn write_read(&self, address: u16, out: &[u8], into: &mut [u8]) -> Result<usize, Error> {
        if !self.target(address) {
            return Err(Error::Timeout);
        }
        self.w(IC_RX_TL, 0);
        self.w(IC_TX_TL, 0);
        let _ = self.clear_abort();

        let total = out.len() + into.len();
        if total == 0 {
            return Ok(0);
        }

        let mut read_back = 0usize;
        for (i, b) in out.iter().enumerate() {
            if !self.wait_tx_room() {
                return Err(self.check_abort().unwrap_or(Error::Timeout));
            }
            // Stop on the final byte only if nothing is being read after
            // it; otherwise the restart comes from the first read.
            let last = i + 1 == out.len() && into.is_empty();
            self.w(IC_DATA_CMD, *b as u32 | if last { 1 << 9 } else { 0 });
        }

        for i in 0..into.len() {
            if !self.wait_tx_room() {
                return Err(self.check_abort().unwrap_or(Error::Timeout));
            }
            let restart = i == 0 && !out.is_empty();
            let last = i + 1 == into.len();
            self.w(
                IC_DATA_CMD,
                (1 << 8) | if restart { 1 << 10 } else { 0 } | if last { 1 << 9 } else { 0 },
            );

            // Take the byte before queueing the next command. The
            // receive FIFO is shallow and a driver that queues every
            // read first and collects afterwards loses the overflow.
            let deadline = time::cycles() + time::ms(50);
            loop {
                if self.r(IC_RXFLR) > 0 {
                    into[i] = (self.r(IC_DATA_CMD) & 0xFF) as u8;
                    read_back += 1;
                    break;
                }
                if let Some(e) = self.check_abort() {
                    return Err(e);
                }
                if time::cycles() > deadline {
                    return Err(Error::Timeout);
                }
                core::hint::spin_loop();
            }
        }

        // Let the stop condition actually go out before anyone asks for
        // the bus again.
        let deadline = time::cycles() + time::ms(50);
        while time::cycles() < deadline && self.r(IC_STATUS) & STATUS_TFE == 0 {
            core::hint::spin_loop();
        }
        if let Some(e) = self.check_abort() {
            return Err(e);
        }
        let _ = STATUS_RFNE;
        Ok(read_back)
    }

    pub fn write(&self, address: u16, out: &[u8]) -> Result<(), Error> {
        self.write_read(address, out, &mut []).map(|_| ())
    }

    /// Whether anything answers at an address.
    ///
    /// One byte is read and thrown away. There is no gentler question to
    /// ask on this bus — the address phase is the probe, and the data
    /// phase happens whether it is wanted or not.
    pub fn responds(&self, address: u16) -> bool {
        let mut one = [0u8; 1];
        !matches!(self.write_read(address, &[], &mut one), Err(Error::NoDevice))
    }

    /// Set the controller up as a master. The timing registers are left
    /// alone where the firmware already programmed them: those counts
    /// depend on the platform's reference clock, which nothing here can
    /// read, and a wrong guess puts the bus out of spec.
    fn configure(&self) -> bool {
        if !self.disable() {
            return false;
        }
        self.w(IC_CON, CON_MASTER_FAST);
        if self.r(IC_FS_SCL_HCNT) == 0 {
            // Nothing programmed it. These are the counts for 400 kHz on
            // a 150 MHz reference, which is what AMD uses; being wrong
            // here slows the bus rather than breaking it.
            self.w(IC_FS_SCL_HCNT, 0x48);
            self.w(IC_FS_SCL_LCNT, 0xA0);
        }
        self.w(IC_RX_TL, 0);
        self.w(IC_TX_TL, 0);
        self.enable();
        true
    }
}

/// Registers already mapped, so that asking twice gives the same answer.
///
/// Mapping a page at an address that is already taken fails. A probe
/// that maps blind therefore works exactly once per boot and reports
/// every controller as absent on the second call - which is a lie told
/// by the probe, in the voice of the hardware. The same mistake made
/// `cat` work only as the first disk command of a session.
static MAPPED: Mutex<[Option<(u64, u64)>; 8]> = Mutex::new([None; 8]);

fn window_for(
    phys: u64,
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Option<u64> {
    let mut m = MAPPED.lock();
    if let Some((_, virt)) = m.iter().flatten().find(|(p, _)| *p == phys) {
        return Some(*virt);
    }
    let slot = m.iter().position(|e| e.is_none())?;
    let virt = WINDOW + slot as u64 * 4096;
    let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(virt));
    let f: PhysFrame<Size4KiB> = PhysFrame::containing_address(PhysAddr::new(phys));
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH;
    unsafe { mapper.map_to(page, f, flags, frames).ok()?.flush() };
    m[slot] = Some((phys, virt));
    Some(virt)
}

/// Map a controller's registers and ask whether one is really there.
fn probe(
    phys: u64,
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Option<I2c> {
    let virt = window_for(phys, mapper, frames)?;

    let c = I2c { base: virt, phys, version: 0, tx_depth: 8 };
    if c.r(IC_COMP_TYPE) != DW_SIGNATURE {
        return None;
    }
    // COMP_PARAM_1 bits 23:16 are the transmit FIFO depth, less one.
    let param = c.r(IC_COMP_PARAM_1);
    let c = I2c {
        base: virt,
        phys,
        version: c.r(IC_COMP_VERSION),
        tx_depth: ((param >> 16) & 0xFF) + 1,
    };
    if !c.configure() {
        return None;
    }
    Some(c)
}

/// Every I2C controller this machine has.
///
/// Intel's are on the PCI bus and can be enumerated. AMD's are not, and
/// are looked for where AMD has always put them.
pub fn controllers(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Vec<I2c> {
    let mut found = Vec::new();

    // Intel: class 0x0C, subclass 0x80, "other communications controller",
    // which is where the LPSS serial blocks land.
    for d in crate::pci::scan() {
        if d.class == 0x0C && d.subclass == 0x80 {
            d.enable();
            if let Some(bar) = d.bar(0) {
                if let Some(c) = probe(bar, mapper, frames) {
                    found.push(c);
                }
            }
        }
    }

    for base in AMD_WINDOWS {
        if found.iter().any(|c| c.phys == base) {
            continue;
        }
        if let Some(c) = probe(base, mapper, frames) {
            found.push(c);
        }
    }
    found
}

/// The addresses HID devices are actually found at.
///
/// A full 7-bit sweep is 127 transfers per controller and pokes things
/// that would rather not be poked — a battery gauge or a fan controller
/// is on one of these buses too. These are the addresses the HID
/// specification and the vendors between them actually use.
pub const HID_ADDRESSES: [u16; 8] = [0x05, 0x0A, 0x15, 0x2C, 0x3A, 0x49, 0x5D, 0x6A];
