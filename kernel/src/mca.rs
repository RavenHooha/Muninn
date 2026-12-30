//! What the processor says about itself.
//!
//! A core keeps a few banks of registers in which its parts write down that
//! something went wrong in them: a word of cache that did not add up, a
//! register, the way to memory. Most of it was put right and nobody need have
//! noticed. It is there all the same, through a restart though not through
//! the power going, and nobody here had ever looked.
//!
//! It was made after a multiplication came out with one bit wrong and
//! everything that went into it right (2026-12-30, design/HYDRA.md). An empty
//! bank does not prove that a processor is well, since not everything in one
//! is watched. A full one settles it.
//!
//! What is wrong beyond repair arrives as an exception, number 18, where it
//! is asked for (CR4.MCE), and otherwise turns the machine off without a word.
//!
//! The registers are in AMD's Processor Programming Reference: the global
//! ones from 0x179, and with "scalable MCA", which every Zen has, sixteen for
//! each bank from 0xC000_2000. Nothing is touched on another processor, nor
//! under a hypervisor, whose own these are.

use crate::percpu::{core_index, MAX_CPUS};
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use x86_64::registers::model_specific::Msr;

const CAP: u32 = 0x179;
const CTL: u32 = 0x17B;
const BANKS: u32 = 0xC000_2000;
const VALID: u64 = 1 << 63;

/// One bank that had something in it: which, its status, the address, and
/// what the part it belongs to calls itself.
struct Found([AtomicU64; 4]);
const MOST: usize = 16;
static FOUND: [Found; MOST] = [const { Found([const { AtomicU64::new(0) }; 4]) }; MOST];
static FOUNDS: AtomicUsize = AtomicUsize::new(0);
/// Cores that were looked at.
static LOOKED: AtomicUsize = AtomicUsize::new(0);

fn read(msr: u32) -> u64 {
    unsafe { Msr::new(msr).read() }
}
fn write(msr: u32, v: u64) {
    unsafe { Msr::new(msr).write(v) }
}

/// How many banks this core has that can be read; none where it is not to
/// be asked.
fn banks() -> u32 {
    let one = core::arch::x86_64::__cpuid(1);
    let has = one.edx & 1 << 14 != 0 && one.edx & 1 << 7 != 0 && one.ecx & 1 << 31 == 0;
    if !has || core::arch::x86_64::__cpuid(0).ebx != u32::from_le_bytes(*b"Auth")
        || core::arch::x86_64::__cpuid(0x8000_0000).eax < 0x8000_0007
        || core::arch::x86_64::__cpuid(0x8000_0007).ebx & 1 << 3 == 0
    {
        return 0;
    }
    (read(CAP) as u32 & 0xFF).min(64)
}

/// Goes through this core's banks.
fn each(mut f: impl FnMut(u32, u64, u64, u64)) {
    for b in 0..banks() {
        let at = BANKS + b * 16;
        let status = read(at + 1);
        if status & VALID != 0 {
            f(b, status, if status & 1 << 58 != 0 { read(at + 2) } else { 0 }, read(at + 5));
        }
    }
}

/// On each core as it comes up: what is there from before is put aside for
/// `report`, and from here on it is told of.
pub fn enable_here() {
    let n = banks();
    if n == 0 {
        return;
    }
    each(|b, status, address, who| {
        let i = FOUNDS.fetch_add(1, Ordering::Relaxed);
        if let Some(f) = FOUND.get(i) {
            let what = [(core_index() as u64) << 32 | b as u64, status, address, who];
            for (to, v) in f.0.iter().zip(what) {
                to.store(v, Ordering::Relaxed);
            }
        }
        write(BANKS + b * 16 + 1, 0);
    });
    if read(CAP) & 1 << 8 != 0 {
        write(CTL, u64::MAX);
    }
    for b in 0..n {
        write(BANKS + b * 16, u64::MAX);
    }
    unsafe {
        x86_64::registers::control::Cr4::update(|f| {
            f.insert(x86_64::registers::control::Cr4Flags::MACHINE_CHECK_EXCEPTION)
        });
    }
    LOOKED.fetch_add(1, Ordering::Relaxed);
}

fn say(to: &mut impl Write, core: u64, bank: u64, status: u64, address: u64, who: u64) {
    let _ = writeln!(to, "  processor: core {} bank {}: {}{}, status {:#018x}, address {:#x}, part {:#x}", core, bank,
        if status & 1 << 61 != 0 { "an error it could not put right" } else { "an error it put right" },
        if status & 1 << 62 != 0 { ", and more than one" } else { "" }, status, address, who);
}

/// What was found when the cores came up. By a thread.
pub fn report() {
    let cores = LOOKED.load(Ordering::Relaxed);
    if cores == 0 {
        crate::log_println!("  processor: keeps no errors that can be read here");
        return;
    }
    let n = FOUNDS.load(Ordering::Relaxed);
    crate::log_println!("  processor: {} core(s) asked what went wrong in them before: {} thing(s)", cores.min(MAX_CPUS), n);
    for f in &FOUND[..n.min(MOST)] {
        let v = |i: usize| f.0[i].load(Ordering::Relaxed);
        let mut line = alloc::string::String::new();
        say(&mut line, v(0) >> 32, v(0) & 0xFFFF_FFFF, v(1), v(2), v(3));
        crate::log_println!("{}", line.trim_end());
    }
}

/// What this core's banks say now, for the end. Takes no lock.
pub fn here(to: &mut impl Write) {
    if banks() == 0 {
        return;
    }
    let mut any = false;
    each(|b, status, address, who| {
        any = true;
        say(to, core_index() as u64, b as u64, status, address, who);
    });
    if !any {
        let _ = writeln!(to, "  processor: core {} knows of nothing wrong in it", core_index());
    }
}
