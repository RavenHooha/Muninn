//! Cache allocation — partitioning the shared last level.
//!
//! The measurement that justifies this: work living in shared L3 ran 45
//! times slower with fifteen busy neighbours, on a core nothing else was
//! scheduled on. A lease over cores could not touch that, because the
//! damage happens below the scheduler. This is the layer that can.
//!
//! The mechanism is a capacity bitmask per class of service. Each bit is
//! a way of the cache; a class may allocate into the ways its mask sets
//! and no others. A core is tagged with a class, and from then on the
//! hardware refuses to let it evict what it does not own.
//!
//! AMD implements this MSR-compatible with Intel's RDT, so the register
//! numbers below are the same on both. The *capabilities* are reported
//! differently and in sub-leaves AMD has moved between documents, so
//! everything here is discovered by probing rather than assumed.

use core::arch::x86_64::__cpuid_count;
use x86_64::registers::model_specific::Msr;

/// Tags the current core with a class of service. Intel: IA32_PQR_ASSOC.
const PQR_ASSOC: u32 = 0xC8F;
/// Capacity bitmask for class n.
const L3_MASK_0: u32 = 0xC90;

#[derive(Clone, Copy, Default, Debug)]
pub struct Cat {
    /// Ways in the cache, and so bits in a mask.
    pub ways: u32,
    /// Highest class of service that may be used.
    pub cos_max: u32,
    /// Which CPUID leaf and sub-leaf the answer came from, for the
    /// record — reading the wrong one is how 12 ways became 16.
    pub from: u32,
    pub sub: u32,
    /// Memory bandwidth enforcement. Cache partitioning stops a
    /// neighbour evicting your lines; it does nothing about one taking
    /// the whole path to memory, and that needs this.
    pub mba: bool,
}

impl Cat {
    pub fn usable(&self) -> bool {
        self.ways >= 2 && self.ways <= 32 && self.cos_max >= 1
    }

    /// A mask of `n` ways starting at `from`.
    pub fn mask(&self, from: u32, n: u32) -> u64 {
        let n = n.min(self.ways.saturating_sub(from));
        if n == 0 {
            return 1;
        }
        (((1u64 << n) - 1) << from) & ((1u64 << self.ways) - 1)
    }
}

/// Probes for the allocation parameters.
///
/// Intel puts them in leaf 0x10; AMD in 0x8000_0020, in a sub-leaf whose
/// number has moved between revisions of the documentation. So every
/// plausible sub-leaf is read and the first that gives sane numbers is
/// taken — and which one it was gets printed, because guessing silently
/// is how a wrong mask ends up in a register.
pub fn detect() -> Cat {
    let v = unsafe { __cpuid_count(0, 0) };
    let amd = v.ebx == 0x6874_7541 && v.ecx == 0x444D_4163;

    // Ask the vendor's own leaf first. Probing Intel's 0x10 on an AMD
    // part returned plausible numbers — 16 ways where the chip has 12 —
    // and plausible is the dangerous kind of wrong: the masks programmed
    // from it set bits for ways that do not exist.
    if amd {
        let ext = unsafe { __cpuid_count(0x8000_0000, 0) }.eax;
        if ext >= 0x8000_0020 {
            // Sub-leaf 0 EBX bit 1 says L3 allocation is implemented at
            // all; without it the capability sub-leaves are meaningless.
            let f = unsafe { __cpuid_count(0x8000_0020, 0) }.ebx;
            if f & (1 << 1) != 0 {
                for sub in [1u32, 3, 2, 4] {
                    let r = unsafe { __cpuid_count(0x8000_0020, sub) };
                    let c = Cat {
                        ways: (r.eax & 0xFFF) + 1,
                        cos_max: r.edx & 0xFFFF,
                        from: 0x8000_0020,
                        sub,
                        mba: f & 1 != 0,
                    };
                    if c.usable() {
                        return c;
                    }
                }
            }
        }
        return Cat::default();
    }

    let root = unsafe { __cpuid_count(0, 0) }.eax;
    if root >= 0x10 {
        let r = unsafe { __cpuid_count(0x10, 1) };
        let c = Cat {
            ways: (r.eax & 0x1F) + 1,
            cos_max: r.edx & 0xFFFF,
            from: 0x10,
            sub: 1,
            mba: false,
        };
        if c.usable() {
            return c;
        }
    }
    Cat::default()
}

/// Everything CPUID says, so a boot can answer what a guess cannot.
pub fn dump() {
    // The other readings, so the next log settles which leaf is the
    // allocation leaf on this part. Linux reads AMD L3 allocation from
    // leaf 0x10 and memory bandwidth from 0x8000_0020; this file has read
    // allocation from 0x8000_0020 (design/LEASES-EVERYWHERE.md).
    let root = unsafe { __cpuid_count(0, 0) }.eax;
    if root >= 0x10 {
        for sub in 0..4u32 {
            let r = unsafe { __cpuid_count(0x10, sub) };
            crate::serial_println!(
                "    0000_0010.{}  eax {:08x}  ebx {:08x}  ecx {:08x}  edx {:08x}",
                sub, r.eax, r.ebx, r.ecx, r.edx
            );
        }
    } else {
        crate::serial_println!("    no 0000_0010 leaf (highest {:#x})", root);
    }
    let ext = unsafe { __cpuid_count(0x8000_0000, 0) }.eax;
    if ext >= 0x8000_0008 {
        let r = unsafe { __cpuid_count(0x8000_0008, 0) };
        crate::serial_println!("    8000_0008    ebx {:08x}", r.ebx);
    }
    if ext >= 0x8000_001D {
        // Cache topology: sub-leaf 3 is normally the L3; ways are
        // EBX[31:22] + 1.
        for sub in 0..4u32 {
            let r = unsafe { __cpuid_count(0x8000_001D, sub) };
            crate::serial_println!(
                "    8000_001d.{}  eax {:08x}  ebx {:08x}  ecx {:08x}  (level {}, {} ways)",
                sub, r.eax, r.ebx, r.ecx, (r.eax >> 5) & 7, (r.ebx >> 22) + 1
            );
        }
    }
    if ext < 0x8000_0020 {
        crate::serial_println!("    no 8000_0020 leaf");
        return;
    }
    for sub in 0..5u32 {
        let r = unsafe { __cpuid_count(0x8000_0020, sub) };
        crate::serial_println!(
            "    8000_0020.{}  eax {:08x}  ebx {:08x}  ecx {:08x}  edx {:08x}",
            sub, r.eax, r.ebx, r.ecx, r.edx
        );
    }
}

/// Gives a class the ways in `mask`.
///
/// # Safety
/// `cos` must be within what `detect` reported.
pub unsafe fn set_mask(cos: u32, mask: u64) {
    unsafe { Msr::new(L3_MASK_0 + cos).write(mask) }
}

pub fn read_mask(cos: u32) -> u64 {
    unsafe { Msr::new(L3_MASK_0 + cos).read() }
}

/// Puts the calling core into a class. Takes effect on its next access.
///
/// # Safety
/// Must run on the core being tagged — this register is per core.
pub unsafe fn assign(cos: u32) {
    unsafe {
        let mut m = Msr::new(PQR_ASSOC);
        // RMID lives in the low bits and is for monitoring; leave it.
        let rmid = m.read() & 0xFFFF_FFFF;
        m.write(((cos as u64) << 32) | rmid);
    }
}

pub fn current_class() -> u32 {
    (unsafe { Msr::new(PQR_ASSOC).read() } >> 32) as u32
}
