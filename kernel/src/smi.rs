//! How often the firmware takes each core away.
//!
//! System management mode is the firmware's own: the chipset stops a core in
//! the middle of whatever it was doing, the firmware runs with nothing of
//! the system's able to see it, and the core is put back where it was - or
//! where the firmware says it was. Nothing here is told. The processor does
//! count the times, though (`pmu::SMIS`), and three stops of the laptop in
//! three boots on 2026-12-31 looked like a core put back one byte from where
//! it had been (`i8042::weigh` says more). So each core counts its own, and
//! a fault says the number.
//!
//! A counter is a core's own and is read by that core: from its timer, every
//! sixty-fourth tick, which is a hundred cycles or so some tens of times a
//! second.

use crate::percpu::MAX_CPUS;
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// 0 not asked yet, 1 no counters here, 2 counters.
static HAVE: AtomicU8 = AtomicU8::new(0);
/// Which cores have pointed their counter at it.
static SET: AtomicU64 = AtomicU64::new(0);
static SEEN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static TICKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

fn counters() -> Option<(crate::pmu::AmdPmu, u8)> {
    let have = match HAVE.load(Ordering::Relaxed) {
        0 => {
            let have = if crate::pmu::amd().is_some() { 2 } else { 1 };
            HAVE.store(have, Ordering::Relaxed);
            have
        }
        have => have,
    };
    // The last counter: the benchmarks use the first.
    (have == 2).then(crate::pmu::amd).flatten().map(|p| (p, p.counters - 1))
}

/// This core's count now, its counter started if it was not. None where the
/// processor has no such counters.
pub fn here() -> Option<u64> {
    let (pmu, i) = counters()?;
    let core = crate::percpu::core_index().min(MAX_CPUS - 1);
    // Not moved to another core between asking which this is and reading.
    x86_64::instructions::interrupts::without_interrupts(|| {
        if SET.fetch_or(1 << core, Ordering::Relaxed) & (1 << core) == 0 {
            unsafe {
                crate::pmu::amd_program(&pmu, i, crate::pmu::SMIS);
                crate::pmu::amd_run(&pmu, i, true);
            }
        }
        let n = unsafe { crate::pmu::amd_read(&pmu, i) };
        SEEN[core].store(n, Ordering::Relaxed);
        Some(n)
    })
}

/// From each core's timer.
#[inline]
pub fn tick() {
    let core = crate::percpu::core_index().min(MAX_CPUS - 1);
    if TICKS[core].fetch_add(1, Ordering::Relaxed) % 64 == 0 {
        here();
    }
}

/// What each core had counted when it last looked, for those that count.
pub fn seen() -> impl Iterator<Item = (usize, u64)> {
    let set = SET.load(Ordering::Relaxed);
    (0..MAX_CPUS).filter(move |c| set & (1 << c) != 0).map(|c| (c, SEEN[c].load(Ordering::Relaxed)))
}
