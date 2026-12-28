//! The processor's boost: clocks above the ones it is sold with, taken
//! whenever there is power and cooling to spare.
//!
//! This laptop has one cooler for the processor and the card. Under
//! HDRPTest the processor sits at 95 degrees and 30 watts while the card,
//! which is what the frames wait for, slows from 1900 MHz to 1150 to stay
//! at 87 (2026-12-28). Whether a slower processor makes a faster program
//! there is a thing to measure, and `boost watch` measures it.
//!
//! AMD's manual, volume 2, 17.2 (Core Performance Boost): CPUID says
//! whether there is any, and one bit of HWCR turns it off, on each core
//! for itself.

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

static WANTED: AtomicBool = AtomicBool::new(true);
static ANSWERED: AtomicU32 = AtomicU32::new(0);
static AGREED: AtomicU32 = AtomicU32::new(0);
static SETTING: Mutex<()> = Mutex::new(());

/// One core's part, by a thread on it: threads do not move.
extern "C" fn each() -> ! {
    let on = WANTED.load(Ordering::SeqCst);
    x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        let mut r = Msr::new(HWCR);
        let was = r.read();
        let now = if on { was & !DISABLED } else { was | DISABLED };
        if now != was {
            r.write(now);
        }
    });
    if on_here() == on {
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
        pause(1);
    }
    let agreed = AGREED.load(Ordering::SeqCst);
    OFF.store(!on, Ordering::Relaxed);
    (agreed, cores)
}

fn pause(ms: u64) {
    crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(ms)));
    crate::thread::sleep();
    crate::thread::disarm();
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

static WATCHING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);

/// Somebody else decides now: a watch under way touches nothing more.
pub fn stop_watch() {
    STOP.store(true, Ordering::SeqCst);
}

/// False if the last one has not ended yet.
pub fn start_watch() -> bool {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return false;
    }
    STOP.store(false, Ordering::SeqCst);
    crate::thread::spawn_with("boost watch", watch, 0);
    true
}

/// The same program with it on, off and on again, in one run: 75 seconds
/// of each from when the card first reaches 80 degrees. The frame rates
/// are the pacing lines', which say when it is off. The third part is
/// what makes the second mean anything.
extern "C" fn watch() -> ! {
    const PART: u32 = 75;
    let mut hot = 0;
    for _ in 0..15 * 60 {
        pause(1000);
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        if hot == 0 {
            let card = crate::commands::desktop_card()
                .and_then(|c| crate::therm::temperature(crate::needs::Window::open(&c)).tenths);
            if !card.is_some_and(|t| t >= 800) {
                continue;
            }
        }
        hot += 1;
        if hot == PART || hot == 2 * PART {
            let on = hot != PART;
            let (agreed, cores) = set(on);
            crate::log_println!("  boost watch: {} on {} of {} cores", if on { "on" } else { "off" }, agreed, cores);
        }
        if hot == 3 * PART {
            crate::log_println!("  boost watch: done");
            break;
        }
    }
    WATCHING.store(false, Ordering::SeqCst);
    crate::thread::finish()
}
