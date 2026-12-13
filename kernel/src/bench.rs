//! The benchmark harness.
//!
//! Phase 2 reported single samples, which was sloppy: one sample of a
//! microbenchmark measures whatever the machine happened to be doing. This
//! warms up, repeats, and reports the **minimum** — for a deterministic
//! piece of code every sample above the floor is noise added by something
//! else, so the floor is the honest number. The median is printed beside
//! it, and a large gap between them is itself a finding.

use crate::time::cycles;
use crate::{pmu, serial_println};

const WARMUP: usize = 3;
const RUNS: usize = 15;

pub struct Report {
    pub min: u64,
    pub median: u64,
    pub max: u64,
    pub per: u64,
}

/// Runs `f` repeatedly and reports cycles. `n` is how many units of work
/// one call does, so the result can be stated per unit.
pub fn bench<F: FnMut()>(label: &str, n: u64, mut f: F) -> Report {
    for _ in 0..WARMUP {
        f();
    }
    let mut s = [0u64; RUNS];
    for slot in s.iter_mut() {
        let a = cycles();
        f();
        *slot = cycles() - a;
    }
    s.sort_unstable();
    let r = Report {
        min: s[0],
        median: s[RUNS / 2],
        max: s[RUNS - 1],
        per: if n > 0 { s[0] / n } else { s[0] },
    };
    if n > 1 {
        serial_println!(
            "  {:<44} {:>10} cyc  ({:>6} per op, median {:>10})",
            label, r.min, r.per, r.median
        );
    } else {
        serial_println!(
            "  {:<44} {:>10} cyc  (median {:>10}, max {:>10})",
            label, r.min, r.median, r.max
        );
    }
    r
}

/// The same, with two hardware counters attached. Falls back to plain
/// timing when the PMU is absent, which is the normal case under
/// emulation.
pub fn bench_pmu<F: FnMut()>(label: &str, n: u64, caps: pmu::Caps, a: pmu::Event, b: pmu::Event, mut f: F) {
    let r = bench(label, n, &mut f);
    let _ = r;
    if !(caps.has(a) && caps.has(b) && caps.counters >= 2) {
        return;
    }
    unsafe {
        pmu::arm(0, a);
        pmu::arm(1, b);
        pmu::start(0b11);
        f();
        pmu::stop();
        let (x, y) = (pmu::read(0), pmu::read(1));
        serial_println!(
            "  {:<44} {:>10} {}, {} {}",
            "", x, a.name(), y, b.name()
        );
    }
}

/// Walks a pointer cycle through buffers of growing size.
///
/// This is the classic cache-hierarchy probe and it needs no PMU at all —
/// the latency per access jumps at each level boundary, so the curve draws
/// L1, L2, L3 and memory using nothing but a cycle counter. On hardware.
/// Under emulation there is no cache being modelled and the curve is flat,
/// which is itself worth seeing printed.
/// One pointer-chase measurement over a buffer. Cycles per access.
///
/// Split out of the sweep so the same probe can be used to compare a
/// core on its own against the same core with neighbours.
pub fn chase(buf: &mut [usize]) -> u64 {
    use alloc::vec::Vec;
    let stride = 64 / core::mem::size_of::<usize>();
    let slots = buf.len() / stride;
    if slots < 8 {
        return 0;
    }
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut perm: Vec<usize> = (0..slots).collect();
    for i in (1..slots).rev() {
        let j = (rand() as usize) % i;
        perm.swap(i, j);
    }
    for k in 0..slots {
        buf[perm[k] * stride] = perm[(k + 1) % slots] * stride;
    }
    drop(perm);

    const HOPS: u64 = 300_000;
    let mut p = 0usize;
    for _ in 0..slots {
        p = buf[p];
    }
    let a = cycles();
    for _ in 0..HOPS {
        p = buf[p];
    }
    let took = cycles() - a;
    core::hint::black_box(p);
    took / HOPS
}

pub fn latency_sweep(buf: &mut [usize]) -> (u64, u64) {
    use alloc::vec::Vec;

    serial_println!("  pointer chase - latency by working set");
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    // One slot per cache line, so each hop is a separate line.
    let stride = 64 / core::mem::size_of::<usize>();
    let mut bytes = 4 * 1024usize;
    let mut first = 0u64;
    let mut last = 0u64;

    while bytes <= buf.len() * core::mem::size_of::<usize>() {
        let slots = bytes / 64;
        if slots < 8 {
            bytes *= 4;
            continue;
        }

        // The permutation is built in its own array. The first version of
        // this wrote the links into the same buffer it was reading the
        // shuffle from, so the two corrupted each other and produced a
        // short cycle - which read as 4-cycle L1 latency at every size,
        // because that is exactly what a short cycle is.
        let mut perm: Vec<usize> = (0..slots).collect();
        // Sattolo's algorithm: guarantees one single cycle of full length,
        // where a plain shuffle would give several shorter ones.
        for i in (1..slots).rev() {
            let j = (rand() as usize) % i;
            perm.swap(i, j);
        }

        for k in 0..slots {
            buf[perm[k] * stride] = perm[(k + 1) % slots] * stride;
        }
        drop(perm);

        const HOPS: u64 = 200_000;
        let mut p = 0usize;
        // Warm the translation structures without timing them.
        for _ in 0..slots {
            p = buf[p];
        }
        let a = cycles();
        for _ in 0..HOPS {
            p = buf[p];
        }
        let took = cycles() - a;
        core::hint::black_box(p);

        let per = took / HOPS;
        if first == 0 {
            first = per;
        }
        last = per;
        serial_println!("    {:>6} KiB   {:>5} cycles per access", bytes / 1024, per);
        bytes *= 4;
    }
    (first, last)
}
