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

// ---- AMD's own counters ---------------------------------------------
//
// Everything above reads CPUID leaf 0xA, which is Intel's architectural
// performance monitoring. AMD does not implement it: a Ryzen reports no
// leaf 0xA at all, so `detect` returns zeros and every measurement that
// wanted a counter silently fell back to timing. On the machine this
// kernel is for, that is all of them.
//
// AMD has had counters since the K7 and they are not hard - four of
// them, or six on anything recent, each a pair of MSRs. What differs is
// the layout, and one piece of it is a trap: the event number is twelve
// bits, with the low eight in bits 7:0 where you would expect and the
// high four up in bits 35:32. Older parts put that nibble at 19:16, and
// code written for those sets a bit that newer silicon treats as
// reserved. Every event used here is below 256, so the high nibble is
// zero - but it is written out below rather than left implicit, because
// the next event somebody adds may not be.

/// Core performance counter extensions: six counters instead of four,
/// at a different pair of MSRs. CPUID Fn8000_0001_ECX bit 23.
const PERF_CTR_EXT_CORE: u32 = 1 << 23;

/// The extended block. Selector and counter alternate, so counter `i`
/// is at base + 2i and its selector at base + 2i + 1... the other way
/// round: selector first.
const AMD_EXT_SEL: u32 = 0xC001_0200;
/// The original four, from the K7.
const AMD_LEGACY_SEL: u32 = 0xC001_0000;
const AMD_LEGACY_CTR: u32 = 0xC001_0004;

#[derive(Clone, Copy, Default)]
pub struct AmdPmu {
    pub counters: u8,
    pub extended: bool,
}

impl AmdPmu {
    fn selector(&self, i: u8) -> u32 {
        if self.extended {
            AMD_EXT_SEL + 2 * i as u32
        } else {
            AMD_LEGACY_SEL + i as u32
        }
    }
    fn counter(&self, i: u8) -> u32 {
        if self.extended {
            AMD_EXT_SEL + 2 * i as u32 + 1
        } else {
            AMD_LEGACY_CTR + i as u32
        }
    }
}

/// Whether this is an AMD part with counters, and how many.
pub fn amd() -> Option<AmdPmu> {
    let v = unsafe { __cpuid_count(0, 0) };
    if !(v.ebx == 0x6874_7541 && v.ecx == 0x444D_4163) {
        return None;
    }
    let ext = unsafe { __cpuid_count(0x8000_0000, 0) }.eax;
    if ext < 0x8000_0001 {
        return None;
    }
    let extended = unsafe { __cpuid_count(0x8000_0001, 0) }.ecx & PERF_CTR_EXT_CORE != 0;
    Some(AmdPmu {
        counters: if extended { 6 } else { 4 },
        extended,
    })
}

/// What to count. Twelve-bit event number and an eight-bit unit mask,
/// which is how AMD names a measurement.
#[derive(Clone, Copy)]
pub struct AmdEvent {
    pub event: u16,
    pub umask: u8,
    pub name: &'static str,
}

/// L1 data TLB reloads - a translation that was not in the first-level
/// buffer and had to be fetched. Every unit mask bit set, so it counts
/// them whatever the page size and whether or not the second-level
/// buffer had it.
///
/// This is the one that answers what a flush costs, and it is checkable:
/// walking a chain of N pages immediately after emptying the buffer must
/// reload about N translations. A wrong event number gives a number, and
/// the only reason that number can be trusted here is that the right
/// answer is known in advance.
pub const L1_DTLB_RELOAD: AmdEvent = AmdEvent {
    event: 0x045,
    umask: 0xFF,
    name: "L1 dTLB reloads",
};

/// The same, split by whether the second-level buffer had it. These
/// unit masks are the part of the encoding least well documented in
/// public material, so the two are reported beside the total: if they
/// do not add up to it, the split is wrong and the total is still right.
pub const L1_DTLB_RELOAD_4K_L2_HIT: AmdEvent = AmdEvent {
    event: 0x045,
    umask: 0x01,
    name: "  of those, 4K found in L2",
};
pub const L1_DTLB_RELOAD_4K_L2_MISS: AmdEvent = AmdEvent {
    event: 0x045,
    umask: 0x10,
    name: "  of those, 4K needing a walk",
};

/// Cycles the core was not halted. AMD's equivalent of the architectural
/// cycle event, used to check the counters are running at all.
pub const CYCLES: AmdEvent = AmdEvent {
    event: 0x076,
    umask: 0x00,
    name: "cycles not halted",
};

/// Times the processor was taken into system management mode: the
/// firmware's own code, run with the machine stopped and nothing of the
/// system's able to see it (PMCx02B). A keyboard controller the firmware
/// only pretends is there costs one of these every time it is looked at
/// (`i8042::weigh`).
pub const SMIS: AmdEvent = AmdEvent {
    event: 0x02B,
    umask: 0x00,
    name: "times taken into the firmware",
};

/// Instructions retired.
pub const RETIRED: AmdEvent = AmdEvent {
    event: 0x0C0,
    umask: 0x00,
    name: "instructions retired",
};

/// Points counter `i` at an event, zeroed and not yet running.
///
/// # Safety
/// `i` must be below `AmdPmu::counters`, and nothing else may be using
/// the counters - there is no arbiter for them.
pub unsafe fn amd_program(pmu: &AmdPmu, i: u8, e: AmdEvent) {
    let sel = (e.event as u64 & 0xFF)
        | ((e.umask as u64) << 8)
        | USR
        | OS
        // The high nibble of the event number. Zero for everything here,
        // and in the right place for when it is not.
        | (((e.event as u64 >> 8) & 0xF) << 32);
    unsafe {
        // Stopped before the counter is touched: writing a count into a
        // running counter latches whatever the event did in between.
        Msr::new(pmu.selector(i)).write(0);
        Msr::new(pmu.counter(i)).write(0);
        Msr::new(pmu.selector(i)).write(sel);
    }
}

/// # Safety
/// The counter must have been programmed.
pub unsafe fn amd_run(pmu: &AmdPmu, i: u8, on: bool) {
    unsafe {
        let sel = Msr::new(pmu.selector(i)).read();
        let sel = if on { sel | EN } else { sel & !EN };
        Msr::new(pmu.selector(i)).write(sel);
    }
}

/// # Safety
/// The counter must have been programmed.
pub unsafe fn amd_read(pmu: &AmdPmu, i: u8) -> u64 {
    // Forty-eight bits of count, whatever the register width suggests.
    unsafe { Msr::new(pmu.counter(i)).read() & ((1u64 << 48) - 1) }
}
