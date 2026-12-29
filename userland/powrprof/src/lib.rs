//! `powrprof.dll`: power, of which this system knows little.
//!
//! `CallNtPowerInformation` answers what is known. That is how fast the
//! processors are (ProcessorInformation), and that the machine has not
//! slept since it started (LastWakeTime, LastSleepTime). Nothing here reads
//! a battery, sets a power plan or puts the machine to sleep, so the
//! levels about those are STATUS_NOT_IMPLEMENTED - `GetSystemPowerStatus`
//! says "unknown" for the same reason - and
//! `PowerDeterminePlatformRoleEx` is PlatformRoleUnspecified: nobody has
//! said whether this is a laptop.
//!
//! The speed is that of the processor's time stamp counter, which on every
//! processor since about 2008 runs at the rated speed whatever the core
//! does. A core's speed at this moment is not known, so the rated one
//! is given for that as well, as Windows itself has done since Windows 8.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::arch::x86_64::{__cpuid, _rdtsc};
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetSystemInfo(out: *mut [u32; 12]);
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
}

const STATUS_SUCCESS: u32 = 0;
const STATUS_NOT_IMPLEMENTED: u32 = 0xC000_0002;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xC000_0023;

/// Of POWER_INFORMATION_LEVEL.
const PROCESSOR_INFORMATION: u32 = 11;
const LAST_WAKE_TIME: u32 = 14;
const LAST_SLEEP_TIME: u32 = 15;
/// PowerInformationLevelMaximum, in Windows 11's headers.
const MAXIMUM: u32 = 97;

/// PROCESSOR_POWER_INFORMATION.
#[repr(C)]
struct Processor {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

/// The rated speed: what the processor says, or, where it does not (AMD's
/// do not), its counter measured against the clock for two milliseconds.
fn mhz() -> u32 {
    static KNOWN: AtomicU32 = AtomicU32::new(0);
    let known = KNOWN.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let told = if __cpuid(0).eax >= 0x16 { __cpuid(0x16).eax & 0xFFFF } else { 0 };
    let mhz = if told != 0 { told } else { measured() };
    KNOWN.store(mhz, Ordering::Relaxed);
    mhz
}

fn measured() -> u32 {
    let clock = || {
        let mut now = 0;
        unsafe { QueryPerformanceCounter(&mut now) };
        (now, unsafe { _rdtsc() })
    };
    let mut frequency = 0;
    unsafe { QueryPerformanceFrequency(&mut frequency) };
    if frequency == 0 {
        return 0;
    }
    let (start, first) = clock();
    loop {
        let (now, count) = clock();
        let passed = now.wrapping_sub(start);
        if passed >= frequency / 500 {
            let hertz = count.wrapping_sub(first) as u128 * frequency as u128 / passed.max(1) as u128;
            return ((hertz + 500_000) / 1_000_000) as u32;
        }
        core::hint::spin_loop();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CallNtPowerInformation(
    level: u32, input: *const u8, input_size: u32, output: *mut u8, output_size: u32,
) -> u32 {
    let needed = match level {
        PROCESSOR_INFORMATION => {
            let mut info = [0u32; 12];
            unsafe { GetSystemInfo(&mut info) };
            // dwNumberOfProcessors.
            info[8] as usize * size_of::<Processor>()
        }
        LAST_WAKE_TIME | LAST_SLEEP_TIME => 8,
        MAXIMUM.. => return STATUS_INVALID_PARAMETER,
        _ => return STATUS_NOT_IMPLEMENTED,
    };
    if !input.is_null() || input_size != 0 || output.is_null() || output_size == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if (output_size as usize) < needed {
        return STATUS_BUFFER_TOO_SMALL;
    }
    unsafe {
        if level != PROCESSOR_INFORMATION {
            (output as *mut u64).write_unaligned(0);
            return STATUS_SUCCESS;
        }
        let mhz = mhz();
        if mhz == 0 {
            return STATUS_NOT_IMPLEMENTED;
        }
        for i in 0..needed / size_of::<Processor>() {
            (output as *mut Processor).add(i).write_unaligned(Processor {
                number: i as u32, max_mhz: mhz, current_mhz: mhz, mhz_limit: mhz, max_idle_state: 0,
                current_idle_state: 0,
            });
        }
        STATUS_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn PowerDeterminePlatformRoleEx(_version: u32) -> u32 {
    const PLATFORM_ROLE_UNSPECIFIED: u32 = 0;
    PLATFORM_ROLE_UNSPECIFIED
}
