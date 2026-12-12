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
