//! The high precision timer, found by running firmware code.
//!
//! ## Why this is not in `acpi.rs`
//!
//! Every other fixed-format table has a reader there, and the HPET has
//! a fixed-format table too - signature `HPET`, thirty-six bytes, the
//! base address at offset forty-four. Reading it would be twenty lines.
//!
//! This laptop does not have one. Twenty-one tables, two hundred and
//! twenty-eight kilobytes of bytecode, and no `HPET` table anywhere in
//! the list. The firmware describes the timer *only* in bytecode: a
//! device whose `_HID` is `PNP0103`, whose `_STA` says it is present
//! and working, and whose `_CRS` returns `0xFED00000`, a thousand and
//! twenty-four bytes, interrupts 0 and 8.
//!
//! That is a deliberate choice by the vendor, not a mistake. Windows
//! picks its platform timer from the `HPET` table, and leaving the
//! table out steers Windows onto the TSC and the local APIC, which on
//! this hardware are better. The device stays in the bytecode so the
//! address is still reserved and anything that wants the timer can
//! still find it. Both statements are true: there is no table, and
//! there is a timer.
//!
//! So this module is the first piece of hardware this kernel reaches
//! that it could not have reached by reading tables. It needs the
//! interpreter, and nothing short of the interpreter would do - the
//! address is returned by a method, not stored in a field.
//!
//! ## What it is good for
//!
//! One counter, free running, that ticks at a rate the hardware states
//! in femtoseconds and that nothing - not frequency scaling, not a
//! core going to sleep, not the chip deciding to boost - can change.
//! The TSC is faster to read and is invariant on anything recent, but
//! its rate has to be *measured* against something, and until now the
//! only something was the PIT: a 1.19 MHz counter read through two
//! port accesses per sample. This is a better ruler.

use crate::lock::Mutex;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

/// General capabilities and id, read-only. Holds the tick period.
const CAPABILITIES: u64 = 0x00;
/// General configuration. Bit 0 runs the counter, bit 1 routes the
/// comparators through the legacy interrupt lines.
const CONFIGURATION: u64 = 0x10;
/// The counter itself, sixty-four bits wide.
const COUNTER: u64 = 0xF0;

/// Where the driver maps it. Clear of NVMe, xHCI and the I2C windows.
const WINDOW: u64 = 0x_777A_0000_0000;

/// The counter cannot tick slower than once per 100 ns, by the
/// standard - so a period above this is not a timer answering.
const SLOWEST: u64 = 100_000_000;

static FOUND: Mutex<Option<Hpet>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub struct Hpet {
    base: u64,
    pub phys: u64,
    /// Femtoseconds per tick, straight from the hardware. A timer that
    /// states its own rate needs no calibration, which is the whole
    /// point of it.
    pub period: u64,
    pub vendor: u16,
    pub revision: u8,
    /// How many comparators it has. At least three by the standard.
    pub comparators: u8,
    /// Whether the counter is the full sixty-four bits or only
    /// thirty-two. A 32-bit counter wraps every few minutes at these
    /// rates, so the difference matters to anyone reading it.
    pub wide: bool,
}

impl Hpet {
    #[inline]
    fn r(&self, off: u64) -> u64 {
        unsafe { core::ptr::read_volatile((self.base + off) as *const u64) }
    }
    #[inline]
    fn w(&self, off: u64, v: u64) {
        unsafe { core::ptr::write_volatile((self.base + off) as *mut u64, v) }
    }

    /// The raw counter.
    pub fn counter(&self) -> u64 {
        // A 32-bit counter still answers a 64-bit read; the top half is
        // undefined rather than zero, so it gets masked off here
        // instead of being handed to a caller who would see time jump.
        let v = self.r(COUNTER);
        if self.wide { v } else { v & 0xFFFF_FFFF }
    }

    /// A tick count as nanoseconds, exactly.
    ///
    /// A femtosecond is a millionth of a nanosecond, so this is
    /// `ticks * period / 1_000_000`. Doing that in 64 bits overflows
    /// after some hours, and dividing first throws away most of the
    /// precision - this machine ticks every 69,841,278 femtoseconds,
    /// and `period / 1_000_000` is 69, so a nanosecond in every
    /// eighty-three goes missing. That is how a fifty millisecond
    /// wait came back as forty-nine.
    ///
    /// 128-bit arithmetic makes the question disappear rather than
    /// trading one error against the other.
    pub fn to_nanos(&self, ticks: u64) -> u64 {
        ((ticks as u128 * self.period as u128) / 1_000_000) as u64
    }

    /// Nanoseconds since the counter started, which is either boot or
    /// whenever the firmware set it going.
    pub fn nanos(&self) -> u64 {
        self.to_nanos(self.counter())
    }

    /// How long until the counter runs out of bits and starts again.
    ///
    /// Worth knowing before anything treats this as a clock. Sixty-four
    /// bits at these rates is tens of thousands of years, but this
    /// laptop has thirty-two at 14.3 MHz, which is five minutes - so
    /// `nanos` is a duration between two nearby readings there, not a
    /// time since boot, and anything wanting the latter has to count
    /// the wraps itself.
    pub fn wraps_in_seconds(&self) -> u64 {
        let span = if self.wide { u64::MAX } else { u32::MAX as u64 };
        let hz = self.hz();
        if hz == 0 { 0 } else { span / hz }
    }

    /// Ticks per second, which is what a caller comparing it against
    /// another clock actually wants.
    pub fn hz(&self) -> u64 {
        if self.period == 0 { 0 } else { 1_000_000_000_000_000 / self.period }
    }

    /// Start the counter if the firmware left it stopped.
    ///
    /// Leaves bit 1 - legacy interrupt routing - exactly as it was.
    /// Setting it takes IRQ 0 and 8 away from the PIT and the RTC,
    /// which are in use.
    pub fn start(&self) {
        let c = self.r(CONFIGURATION);
        if c & 1 == 0 {
            self.w(CONFIGURATION, c | 1);
        }
    }

    pub fn running(&self) -> bool {
        self.r(CONFIGURATION) & 1 == 1
    }
}

/// Map a candidate address and ask whether a timer is behind it.
///
/// An address out of firmware bytecode is a claim, and this is the
/// question that settles it. Three fields of the capability register
/// have values no absent device produces: an unmapped read gives all
/// ones, a mapped-but-empty one gives zeros, and both fail here.
fn probe(
    phys: u64,
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Option<Hpet> {
    // An address out of a table or out of bytecode is untrusted input,
    // and this function exists to judge it - so it must not fall over
    // on a bad one. `PhysAddr::new` panics above 52 bits, which is
    // how the first version of this died: four bytes misread in the
    // HPET table produced an address with the top bits set and the
    // probe took the whole kernel down instead of answering "no".
    let addr = PhysAddr::try_new(phys).ok()?;
    // Below the first megabyte is real memory on every PC ever built,
    // never a timer, and mapping it would be a way to corrupt the
    // interrupt vector table on a machine whose firmware lies.
    if phys < 0x10_0000 {
        return None;
    }
    let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(WINDOW));
    let f: PhysFrame<Size4KiB> = PhysFrame::containing_address(addr);
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH;
    // Already mapped is not a failure - a second call should get the
    // same window, not nothing.
    match unsafe { mapper.map_to(page, f, flags, frames) } {
        Ok(flush) => flush.flush(),
        Err(_) => x86_64::instructions::tlb::flush(VirtAddr::new(WINDOW)),
    }

    let base = WINDOW + (phys & 0xFFF);
    let probe = Hpet {
        base, phys, period: 0, vendor: 0, revision: 0, comparators: 0, wide: false,
    };
    let caps = probe.r(CAPABILITIES);
    if caps == 0 || caps == u64::MAX {
        return None;
    }

    let revision = (caps & 0xFF) as u8;
    let vendor = ((caps >> 16) & 0xFFFF) as u16;
    let period = caps >> 32;
    // The revision is at least one, the vendor is a real PCI id, and
    // the period is a real duration. Each of those rules out a class
    // of wrong answer, and together they leave very little room.
    if revision == 0 || revision == 0xFF {
        return None;
    }
    if vendor == 0 || vendor == 0xFFFF {
        return None;
    }
    if period == 0 || period > SLOWEST {
        return None;
    }

    Some(Hpet {
        base,
        phys,
        period,
        vendor,
        revision,
        comparators: ((caps >> 8) & 0x1F) as u8 + 1,
        wide: caps & (1 << 13) != 0,
    })
}

/// Find the timer, by asking the firmware's own code where it is.
///
/// Tries the table first, when there is one, because a machine that
/// publishes a table is saying the same thing more cheaply. Then the
/// bytecode, which is the only answer on this laptop. Then `0xFED00000`
/// - not as a guess, but because the probe can tell: an address nothing
/// answers at is rejected, so trying one costs a mapping and a read.
///
/// Each candidate carries where it came from. An earlier version
/// worked that out afterwards from the position in the list, and got
/// it wrong in the one case that matters: when `_CRS` returns the
/// same address the chipset has always used - which it does on this
/// laptop - the reconstruction credited the fallback. The provenance
/// of the address *is* the finding here, so it is recorded where it
/// is known rather than inferred where it is not.
pub fn find(
    space: &mut crate::aml::Namespace,
    machine: &mut impl crate::aml::Machine,
    from_table: Option<u64>,
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Option<(Hpet, &'static str)> {
    let mut tried: alloc::vec::Vec<(u64, &'static str)> = alloc::vec::Vec::new();

    if let Some(at) = from_table {
        tried.push((at, "the HPET table"));
    }

    // Every device the firmware gave the timer's hardware id, and the
    // memory range each one says it decodes.
    for device in space.with_hid(crate::aml::HPET_ID) {
        if let Some((list, _)) = space.resources_of(device, machine) {
            for r in &list {
                if let crate::aml::Resource::Memory { base, len, .. } = *r {
                    if len >= 0x100 && !tried.iter().any(|&(a, _)| a == base) {
                        tried.push((base, "_CRS in the firmware's bytecode"));
                    }
                }
            }
        }
    }

    if !tried.iter().any(|&(a, _)| a == 0xFED0_0000) {
        tried.push((0xFED0_0000, "the address the chipset has always used"));
    }

    for &(at, how) in &tried {
        if let Some(h) = probe(at, mapper, frames) {
            *FOUND.lock() = Some(h);
            return Some((h, how));
        }
    }
    None
}

/// The timer, once `find` has run.
pub fn get() -> Option<Hpet> {
    *FOUND.lock()
}
