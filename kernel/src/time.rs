//! Cycle counting.
//!
//! Built in phase 1, before there is anything worth measuring. The plan says
//! measurement infrastructure comes first because "we will add benchmarks
//! later" means no baseline exists when a regression lands.

use core::arch::x86_64::_rdtsc;

/// Raw timestamp counter. Monotonic per core and not comparable across
/// cores until we pin things down, which is a phase 3 problem.
#[inline(always)]
pub fn cycles() -> u64 {
    unsafe { _rdtsc() }
}

/// Times a block and reports it over serial.
#[macro_export]
macro_rules! measure {
    ($label:expr, $body:block) => {{
        let __start = $crate::time::cycles();
        let __out = $body;
        let __cycles = $crate::time::cycles() - __start;
        $crate::serial_println!("  [{:>10} cycles]  {}", __cycles, $label);
        __out
    }};
}

use core::sync::atomic::{AtomicU64, Ordering};

static HZ: AtomicU64 = AtomicU64::new(0);

/// Measures the timestamp counter against the 8254 PIT.
///
/// Nothing else on the machine tells us how fast the TSC runs. CPUID has
/// a leaf for it on some Intel parts and nothing on AMD, and the APIC
/// timer we calibrated earlier is itself of unknown frequency — two
/// unknowns do not make a measurement.
///
/// The PIT is the one clock whose rate is a historical constant:
/// 1.193182 MHz, derived from the NTSC colour burst, on every PC since
/// 1981. Channel 2 can be read without taking an interrupt, which is why
/// it is the one used here.
pub fn calibrate() -> u64 {
    use x86_64::instructions::port::Port;
    const PIT_HZ: u64 = 1_193_182;
    /// 10ms worth of ticks. Long enough to swamp the sampling error,
    /// short enough not to be noticed.
    const TICKS: u16 = (PIT_HZ / 100) as u16;

    unsafe {
        let mut gate = Port::<u8>::new(0x61);
        let mut mode = Port::<u8>::new(0x43);
        let mut ch2 = Port::<u8>::new(0x42);

        // Gate on, speaker off - we want the counter, not the noise.
        let old = gate.read();
        gate.write((old & 0xFC) | 0x01);

        // Channel 2, lobyte then hibyte, mode 0: count down once and
        // raise the output pin. No interrupt involved.
        mode.write(0xB2);
        ch2.write((TICKS & 0xFF) as u8);
        ch2.write((TICKS >> 8) as u8);

        // Dropping the gate and raising it reloads the counter.
        let g = gate.read() & 0xFE;
        gate.write(g);
        gate.write(g | 1);

        let start = cycles();
        // Bit 5 of port 0x61 follows channel 2's output.
        let mut spins = 0u64;
        while gate.read() & 0x20 == 0 {
            spins += 1;
            if spins > 1_000_000_000 {
                gate.write(old);
                return 0;
            }
            core::hint::spin_loop();
        }
        let took = cycles() - start;
        gate.write(old);

        let hz = took * 100;
        HZ.store(hz, Ordering::Relaxed);
        hz
    }
}

pub fn hz() -> u64 {
    HZ.load(Ordering::Relaxed)
}

/// Cycles in a given number of milliseconds, once calibrated. Falls back
/// to a 3 GHz guess rather than returning nonsense.
pub fn ms(n: u64) -> u64 {
    let hz = HZ.load(Ordering::Relaxed);
    if hz == 0 { n * 3_000_000 } else { hz / 1000 * n }
}
