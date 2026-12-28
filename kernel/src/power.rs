//! What the processor draws, from the energy it counts itself.
//!
//! AMD's manual, volume 2, 17.5 (Running Average Power Limit): one
//! counter for the package, in units another register names, there when
//! CPUID says so. Only read.

use core::arch::x86_64::__cpuid;
use x86_64::registers::model_specific::Msr;

const UNITS: u32 = 0xC001_0299;
const PACKAGE: u32 = 0xC001_029B;

/// The counter is 32 bits and turns over: after some twenty minutes at
/// fifty watts, where it could no longer be told from an hour.
const LONGEST_US: u64 = 600_000_000;

/// When it was last looked at, in cycles, and what it said then.
static LAST: crate::lock::Mutex<Option<(u64, u32)>> = crate::lock::Mutex::new(None);

fn counted() -> bool {
    let vendor = __cpuid(0);
    let amd = (vendor.ebx, vendor.edx, vendor.ecx) == (0x6874_7541, 0x6974_6E65, 0x444D_4163);
    amd && __cpuid(0x8000_0000).eax >= 0x8000_0007 && __cpuid(0x8000_0007).edx & (1 << 14) != 0
}

/// Tenths of a watt, on average since this was last asked. None the first
/// time, after a rest too long to count across, and on a processor that
/// keeps no count.
pub fn tenths_of_a_watt() -> Option<u64> {
    if !counted() {
        return None;
    }
    let mut last = LAST.lock();
    let (unit, energy) = unsafe { (Msr::new(UNITS).read() >> 8 & 0x1F, Msr::new(PACKAGE).read() as u32) };
    let now = crate::time::cycles();
    let (then, before) = last.replace((now, energy))?;
    let us = crate::time::us_since(then);
    if us < 1000 || us > LONGEST_US {
        return None;
    }
    // Units of 1/2^unit joule, over microseconds, in tenths.
    Some((energy.wrapping_sub(before) as u128 * 10_000_000 / (1u128 << unit) / us as u128) as u64)
}
