//! Hardware performance counters.
//!
//! `rdtsc` says how long something took. It never says why. Every claim in
//! DESIGN.md about cache pollution and contention is currently reasoning
//! from first principles, and this is what makes those claims testable.
//!
//! Architectural performance monitoring, CPUID leaf 0xA. The events here
//! are the ones Intel guarantees across generations and AMD implements
//! compatibly, so nothing below is model-specific.

use core::arch::x86_64::__cpuid_count;
use x86_64::registers::model_specific::Msr;

const PERFEVTSEL0: u32 = 0x186;
const PMC0: u32 = 0xC1;
const GLOBAL_CTRL: u32 = 0x38F;

const USR: u64 = 1 << 16;
const OS: u64 = 1 << 17;
const EN: u64 = 1 << 22;

/// The architectural events, as (event select, umask).
#[derive(Clone, Copy)]
pub enum Event {
    Cycles,
    Instructions,
    LlcReferences,
    LlcMisses,
    Branches,
    BranchMisses,
}

impl Event {
    fn code(self) -> (u8, u8) {
        match self {
            Event::Cycles => (0x3C, 0x00),
            Event::Instructions => (0xC0, 0x00),
            Event::LlcReferences => (0x2E, 0x4F),
            Event::LlcMisses => (0x2E, 0x41),
            Event::Branches => (0xC4, 0x00),
            Event::BranchMisses => (0xC5, 0x00),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Event::Cycles => "cycles",
            Event::Instructions => "instructions",
            Event::LlcReferences => "LLC refs",
            Event::LlcMisses => "LLC misses",
            Event::Branches => "branches",
            Event::BranchMisses => "branch misses",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Caps {
    pub version: u8,
    pub counters: u8,
    pub width: u8,
    /// Bit set in CPUID.0AH:EBX means the event is *not* available.
    unavailable: u32,
}

impl Caps {
    pub fn has(&self, e: Event) -> bool {
        if self.version == 0 || self.counters == 0 {
            return false;
        }
        let bit = match e {
            Event::Cycles => 0,
            Event::Instructions => 1,
            // bit 2 is reference cycles
            Event::LlcReferences => 3,
            Event::LlcMisses => 4,
            Event::Branches => 5,
            Event::BranchMisses => 6,
        };
        self.unavailable & (1 << bit) == 0
    }
}

pub fn detect() -> Caps {
    // Leaf 0xA does not exist at all on some parts; leaf 0 reports the max.
    let max = unsafe { __cpuid_count(0, 0) }.eax;
    if max < 0xA {
        return Caps::default();
    }
    let r = unsafe { __cpuid_count(0xA, 0) };
    Caps {
        version: (r.eax & 0xFF) as u8,
        counters: ((r.eax >> 8) & 0xFF) as u8,
        width: ((r.eax >> 16) & 0xFF) as u8,
        unavailable: r.ebx,
    }
}

/// Programs counter `i` to count `e` and zeroes it.
///
/// # Safety
/// `i` must be below `Caps::counters`, and the caller must own the PMU.
pub unsafe fn arm(i: u8, e: Event) {
    let (evt, umask) = e.code();
    let sel = evt as u64 | ((umask as u64) << 8) | USR | OS | EN;
    unsafe {
        // Disable, zero, then select — programming a live counter can
        // latch a partial event.
        Msr::new(GLOBAL_CTRL).write(0);
        Msr::new(PERFEVTSEL0 + i as u32).write(0);
        Msr::new(PMC0 + i as u32).write(0);
        Msr::new(PERFEVTSEL0 + i as u32).write(sel);
    }
}

/// # Safety
/// Counters must have been armed.
pub unsafe fn start(mask: u64) {
    unsafe { Msr::new(GLOBAL_CTRL).write(mask) }
}

pub unsafe fn stop() {
    unsafe { Msr::new(GLOBAL_CTRL).write(0) }
}

pub unsafe fn read(i: u8) -> u64 {
    unsafe { Msr::new(PMC0 + i as u32).read() }
}

/// Whether this machine can partition the shared cache.
///
/// The contention measurement showed a lease over cores buying nothing —
/// the damage comes through shared L3 and the memory bus, underneath the
/// scheduler. Hardware can fix that: Intel calls it CAT and MBA under the
/// RDT umbrella, AMD calls it L3 QoS. Whether a given part exposes it is
/// another matter entirely, and AMD has historically kept it to EPYC.
///
/// This decides which design is even available. With partitioning, a
/// lease can mean what it claims. Without it, the only lever left is
/// refusing to run things at the same time, which costs throughput to
/// buy cache back.
#[derive(Clone, Copy, Default)]
pub struct Qos {
    pub vendor_amd: bool,
    /// Intel RDT allocation, CPUID.07H:EBX[15].
    pub rdt_alloc: bool,
    /// Intel RDT monitoring, CPUID.07H:EBX[12].
    pub rdt_mon: bool,
    /// AMD L3 allocation enforcement, CPUID.8000_0020:EBX[1].
    pub amd_l3_alloc: bool,
    /// AMD memory bandwidth enforcement, CPUID.8000_0020:EBX[0].
    pub amd_mba: bool,
    /// AMD L3 monitoring, CPUID.8000_0020:EBX[2].
    pub amd_l3_mon: bool,
}

impl Qos {
    /// Can we partition the last-level cache on this machine at all?
    pub fn can_partition(&self) -> bool {
        self.rdt_alloc || self.amd_l3_alloc
    }
    pub fn can_limit_bandwidth(&self) -> bool {
        self.amd_mba || self.rdt_alloc
    }
}

pub fn qos() -> Qos {
    let mut q = Qos::default();
    let v = unsafe { __cpuid_count(0, 0) };
    // "AuthenticAMD" is ebx="Auth", edx="enti", ecx="cAMD".
    q.vendor_amd = v.ebx == 0x6874_7541 && v.ecx == 0x444D_4163;

    if v.eax >= 7 {
        let r = unsafe { __cpuid_count(7, 0) };
        q.rdt_mon = r.ebx & (1 << 12) != 0;
        q.rdt_alloc = r.ebx & (1 << 15) != 0;
    }

    let ext = unsafe { __cpuid_count(0x8000_0000, 0) }.eax;
    if ext >= 0x8000_0020 {
        let r = unsafe { __cpuid_count(0x8000_0020, 0) };
        q.amd_mba = r.ebx & (1 << 0) != 0;
        q.amd_l3_alloc = r.ebx & (1 << 1) != 0;
        q.amd_l3_mon = r.ebx & (1 << 2) != 0;
    }
    q
}
