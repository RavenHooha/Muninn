//! The processor's boost: clocks above the ones it is sold with, taken
//! whenever there is power and cooling to spare.
//!
//! This laptop has one cooler for the processor and the card, and boost
//! gives way when the card needs it: `cooling.rs` says when and why.
//!
//! AMD's manual, volume 2, 17.2 (Core Performance Boost): CPUID says
//! whether there is any, and one bit of HWCR turns it off, on each core
//! for itself.

use crate::cppc::{self, Scale};
use crate::lock::Mutex;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use x86_64::registers::model_specific::Msr;

const HWCR: u32 = 0xC001_0015;
const DISABLED: u64 = 1 << 25;

/// Whether this processor boosts and this kernel may say so. Under a
/// hypervisor the bit is not ours, and touching it is a fault.
pub fn there() -> bool {
    let v = __cpuid(0);
    let amd = (v.ebx, v.edx, v.ecx) == (0x6874_7541, 0x6974_6E65, 0x444D_4163);
    let guest = __cpuid(1).ecx & (1 << 31) != 0;
    amd && !guest && __cpuid(0x8000_0000).eax >= 0x8000_0007 && __cpuid(0x8000_0007).edx & (1 << 9) != 0
}

/// Whether it is on, on this core.
pub fn on_here() -> bool {
    unsafe { Msr::new(HWCR).read() & DISABLED == 0 }
}

/// As it was last set everywhere, for the lines that report heat.
static OFF: AtomicBool = AtomicBool::new(false);
pub fn is_off() -> bool {
    OFF.load(Ordering::Relaxed)
}

/// Whether a core can be held at a clock between the one it is sold with and
/// the highest it reaches.
pub fn can_cap() -> bool {
    there() && __cpuid(0x8000_0008).ebx & (1 << 27) != 0
}

/// The most a core may run at, in MHz, on every core; 0 for no such limit.
static CAP: AtomicU32 = AtomicU32::new(0);
pub fn capped() -> Option<u32> {
    Some(CAP.load(Ordering::Relaxed)).filter(|c| *c != 0)
}
/// The processor has been told to go by requests, which it does until it is
/// reset: from then on "no limit" is a request too.
static ASKED: AtomicBool = AtomicBool::new(false);

/// This core's scale, where it has one.
fn scale() -> Option<Scale> {
    can_cap().then(|| unsafe { Msr::new(cppc::CAPABILITY).read() }).and_then(Scale::read)
}

/// The clock this processor is sold with: the time stamp counter's.
fn base() -> u32 {
    (crate::time::ms(1) / 1000) as u32
}

/// Has this core keep to `cap`. False when it did not take it.
fn keep_to(cap: u32) -> bool {
    let Some(s) = scale() else { return cap == 0 };
    let want = cppc::hold_at(if cap == 0 { s.highest } else { s.step(cap, base()) });
    unsafe {
        if Msr::new(cppc::ENABLE).read() & 1 == 0 {
            Msr::new(cppc::ENABLE).write(1);
        }
        Msr::new(cppc::REQUEST).write(want);
        Msr::new(cppc::REQUEST).read() == want
    }
}

static WANTED: AtomicBool = AtomicBool::new(true);
static ANSWERED: AtomicU32 = AtomicU32::new(0);
static AGREED: AtomicU32 = AtomicU32::new(0);
static SETTING: Mutex<()> = Mutex::new(());

/// One core's part, by a thread on it: threads do not move.
extern "C" fn each() -> ! {
    let on = WANTED.load(Ordering::SeqCst);
    let kept = x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        let mut r = Msr::new(HWCR);
        let was = r.read();
        let now = if on { was & !DISABLED } else { was | DISABLED };
        if now != was {
            r.write(now);
        }
        !ASKED.load(Ordering::SeqCst) || keep_to(CAP.load(Ordering::SeqCst))
    });
    if on_here() == on && kept {
        AGREED.fetch_add(1, Ordering::SeqCst);
    }
    ANSWERED.fetch_add(1, Ordering::SeqCst);
    crate::thread::finish()
}

/// Turns it on or off on every core. How many read back as asked, of how
/// many there are.
pub fn set(on: bool) -> (u32, u32) {
    if !there() {
        return (0, 0);
    }
    let _one = crate::thread::hold(&SETTING);
    WANTED.store(on, Ordering::SeqCst);
    let said = tell_every_core();
    OFF.store(!on, Ordering::Relaxed);
    said
}

/// The most every core may run at from now on; None for as fast as it can.
/// As `set`, what is said of how many.
pub fn cap(mhz: Option<u32>) -> (u32, u32) {
    if !can_cap() {
        return (0, 0);
    }
    let _one = crate::thread::hold(&SETTING);
    CAP.store(mhz.unwrap_or(0), Ordering::SeqCst);
    if mhz.is_some() {
        ASKED.store(true, Ordering::SeqCst);
    }
    tell_every_core()
}

/// With `SETTING` held.
fn tell_every_core() -> (u32, u32) {
    ANSWERED.store(0, Ordering::SeqCst);
    AGREED.store(0, Ordering::SeqCst);
    let (mut cores, mut started) = (0, 0);
    for cpu in (0..crate::percpu::MAX_CPUS).filter(|&c| crate::thread::has_list(c)) {
        cores += 1;
        started += crate::thread::spawn_on(cpu, "boost", each).is_some() as u32;
    }
    // Every one of them, however long: one left over would read what the
    // next caller wants and be counted as its own.
    while ANSWERED.load(Ordering::SeqCst) < started {
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(1)));
        crate::thread::sleep();
        crate::thread::disarm();
    }
    (AGREED.load(Ordering::SeqCst), cores)
}

/// What this core says of itself, for `boost`.
pub fn scale_here() -> Option<(Scale, u32)> {
    scale().map(|s| (s, base()))
}

/// The clocks `sweep` goes through, there and back so that a machine getting
/// warmer favours none. 0: no limit.
const SWEEP: [u32; 8] = [0, 4200, 3700, 1, 1, 3700, 4200, 0];
static SWEEP_MS: AtomicU32 = AtomicU32::new(0);

/// Each of a few limits in turn, `seconds` each, once a program has drawn for
/// long enough to have the machine hot: what they are worth is then in the
/// log's lines on pacing. False if one is under way.
pub fn sweep(seconds: u32) -> bool {
    if !can_cap() || SWEEP_MS.swap(seconds * 1000, Ordering::SeqCst) != 0 {
        return false;
    }
    crate::thread::spawn("boost sweep", sweeping);
    true
}

extern "C" fn sweeping() -> ! {
    let rest = |ms: u64| {
        let until = crate::time::cycles() + crate::time::ms(ms);
        while crate::time::cycles() < until {
            crate::thread::arm(crate::thread::Wait::Until(until));
            crate::thread::sleep();
            crate::thread::disarm();
        }
    };
    let was = by_itself();
    decide_by_itself(false);
    set(true);
    // Twenty seconds of drawing, within two minutes.
    let (mut drawn, mut looked) = (0, 0);
    while drawn < 20 && looked < 120 {
        rest(1000);
        looked += 1;
        drawn = if crate::commands::presenting() { drawn + 1 } else { 0 };
    }
    let each = SWEEP_MS.load(Ordering::SeqCst) as u64;
    for mhz in SWEEP.into_iter().filter(|_| drawn == 20) {
        let (agreed, cores) = cap((mhz != 0).then_some(mhz));
        crate::log_println!("  boost sweep: {} from now on, on {} of {} cores - {}", limit_text(), agreed, cores,
            crate::fan::now());
        rest(each);
        if !crate::commands::presenting() {
            break;
        }
    }
    cap(None);
    decide_by_itself(was);
    crate::log_println!("  boost sweep: over{}", if drawn < 20 { ", nothing drew for long enough" } else { "" });
    SWEEP_MS.store(0, Ordering::SeqCst);
    crate::thread::finish()
}

/// How fast the cores may run, in words.
pub fn limit_text() -> alloc::string::String {
    match capped() {
        _ if is_off() => "boost off".into(),
        None => "no limit".into(),
        Some(c) => alloc::format!("{} MHz at most", c.max(base())),
    }
}

/// How fast this core runs flat out, in MHz, over fifty milliseconds.
/// None where it keeps no count.
pub fn mhz_here() -> Option<u64> {
    if !there() || !crate::time::freq_available() {
        return None;
    }
    let _here = crate::thread::NoPreempt::new();
    let count = crate::time::Freq::start();
    let began = crate::time::cycles();
    while crate::time::cycles() - began < crate::time::ms(50) {
        core::hint::spin_loop();
    }
    // The base rate is the time stamp counter's.
    Some(crate::time::ms(1) / 1000 * count.ratio() / 100)
}

/// Whether `cooling.rs` decides, or somebody at the prompt did.
static BY_ITSELF: AtomicBool = AtomicBool::new(true);
pub fn by_itself() -> bool {
    BY_ITSELF.load(Ordering::SeqCst)
}
pub fn decide_by_itself(yes: bool) {
    BY_ITSELF.store(yes, Ordering::SeqCst);
}
