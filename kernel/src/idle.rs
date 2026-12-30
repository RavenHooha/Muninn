//! A core with nothing to do, doing nothing.
//!
//! Until 2026-12-28 it looked for something to do, for ever: every core
//! had a loop of its own that never stopped and never gave way, so sixteen
//! of them turned at full speed on an empty desktop - 26 watts, and the
//! processor at 95 degrees in the cooler it shares with the card. A thread
//! woken on such a core also waited for the timer to take it from the loop.
//!
//! Now the loop stops the core (`thread::idle_once`), and whatever makes a
//! thread runnable starts it again: the timer, set for the first deadline
//! any thread there has; a device's interrupt; or another core's `kick`.
//!
//! ## Why a wake cannot fall between looking and stopping
//!
//! The sleeper says `ASLEEP`, then looks once more, then stops. The waker
//! makes the thread runnable, then reads `ASLEEP`. Each is a store and
//! then a load of the other's, with a full fence between, so at least one
//! of them sees the other: either the look finds the thread, or the waker
//! sends the interrupt. Interrupts are off from before `ASLEEP` until the
//! stop itself, and `sti` lets nothing in before the instruction after
//! it, so one sent meanwhile is still pending at the `hlt` and ends it.

use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::percpu::MAX_CPUS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    /// Round and round, as it was in what it draws - though it gives way
    /// at once, which the old loop never did. To measure the others by.
    Spin = 0,
    /// `hlt`, which is C1 and whatever the processor makes of it.
    Halt = 1,
    /// The firmware's C2, when there is long enough to wait.
    Deep = 2,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Spin, Mode::Halt, Mode::Deep];
    pub fn name(self) -> &'static str {
        match self {
            Mode::Spin => "spin",
            Mode::Halt => "halt",
            Mode::Deep => "deep",
        }
    }
}

static MODE: AtomicU8 = AtomicU8::new(Mode::Halt as u8);
/// The port in the low sixteen bits and the microseconds to wake above;
/// zero for none.
static DEEPER: AtomicU64 = AtomicU64::new(0);

/// Which cores are stopped, or a few instructions from it.
static ASLEEP: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// What each core has done of it, for `idle`.
pub struct Tally {
    pub stops: AtomicU32,
    pub deep: AtomicU32,
    pub cycles: AtomicU64,
    pub kicked: AtomicU32,
}
pub static TALLY: [Tally; MAX_CPUS] = [const {
    Tally { stops: AtomicU32::new(0), deep: AtomicU32::new(0), cycles: AtomicU64::new(0), kicked: AtomicU32::new(0) }
}; MAX_CPUS];

pub fn mode() -> Mode {
    match MODE.load(Ordering::Relaxed) {
        0 => Mode::Spin,
        2 => Mode::Deep,
        _ => Mode::Halt,
    }
}

pub fn set_mode(m: Mode) {
    MODE.store(m as u8, Ordering::Relaxed);
}

pub fn deeper() -> Option<crate::cstates::Deeper> {
    let v = DEEPER.load(Ordering::Relaxed);
    (v != 0).then_some(crate::cstates::Deeper { port: v as u16, latency: (v >> 16) as u32 })
}

/// Once, at boot. A core whose local timer stops with it could not be
/// woken for a deadline, so C2 is only for one that says it does not
/// (CPUID 6, EAX bit 2).
pub fn find_deeper(space: &crate::aml::Namespace) {
    let runs_on = core::arch::x86_64::__cpuid(0).eax >= 6 && core::arch::x86_64::__cpuid(6).eax & (1 << 2) != 0;
    if let Some(d) = crate::cstates::second(space) {
        crate::serial_println!("  idle: C2 is port {:#x}, {} us to wake; the local timer {} in it",
            d.port, d.latency, if runs_on { "runs on" } else { "stops" });
        if runs_on {
            DEEPER.store(d.port as u64 | (d.latency as u64) << 16, Ordering::Relaxed);
        }
    }
}

/// Something on `cpu` has just become runnable: start it if it is stopped.
/// Safe anywhere a wake is, which includes an interrupt's handler.
pub fn kick(cpu: usize) {
    fence(Ordering::SeqCst);
    if cpu >= MAX_CPUS || !ASLEEP[cpu].load(Ordering::SeqCst) || cpu == crate::percpu::core_index() {
        return;
    }
    // One interrupt is enough, whoever sends it: the core looks at
    // everything when it wakes, and says `ASLEEP` anew before it stops.
    // Not to be taken off the core between saying it is sent and sending
    // it: everyone else with something for that core believes the first.
    x86_64::instructions::interrupts::without_interrupts(|| {
        if ASLEEP[cpu].swap(false, Ordering::SeqCst) {
            TALLY[cpu].kicked.fetch_add(1, Ordering::Relaxed);
            if let Some(block) = crate::percpu::get(cpu) {
                crate::apic::ipi_fixed(block.apic_id, crate::interrupts::NUDGE_VECTOR);
            }
        }
    });
}

/// For something every core looks for in its own loop.
pub fn kick_all() {
    for cpu in 0..MAX_CPUS {
        kick(cpu);
    }
}

/// Whether a core is stopped for want of anything to do.
pub fn asleep(cpu: usize) -> bool {
    ASLEEP.get(cpu).is_some_and(|a| a.load(Ordering::Acquire))
}

/// This core is about to stop. Look again after this, not before.
pub fn lie_down(cpu: usize) {
    ASLEEP[cpu].store(true, Ordering::SeqCst);
    fence(Ordering::SeqCst);
}

/// When each core stopped, while it is stopped.
static BEGAN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Stops until an interrupt, for at most `cycles`: the caller has set the
/// timer. Interrupts are off when this is called and on when it returns.
pub fn stop(cpu: usize, cycles: u64) {
    let deep = deeper().filter(|d| mode() == Mode::Deep && cycles > crate::time::us(3 * d.latency as u64));
    TALLY[cpu].stops.fetch_add(1, Ordering::Relaxed);
    TALLY[cpu].deep.fetch_add(deep.is_some() as u32, Ordering::Relaxed);
    BEGAN[cpu].store(crate::time::cycles(), Ordering::Relaxed);
    match deep {
        // Ends on an interrupt that is pending whether or not it may be
        // taken, so it is asked for with them off and they come on after.
        Some(d) => unsafe {
            let _: u8 = x86_64::instructions::port::Port::new(d.port).read();
            x86_64::instructions::interrupts::enable();
        },
        None => x86_64::instructions::interrupts::enable_and_hlt(),
    }
    get_up(cpu);
}

/// Started again: by `stop` returning, or by a switch to a thread from
/// inside the interrupt that ended it, whichever is first.
pub fn get_up(cpu: usize) {
    ASLEEP[cpu].store(false, Ordering::Relaxed);
    let began = BEGAN[cpu].swap(0, Ordering::Relaxed);
    if began != 0 {
        TALLY[cpu].cycles.fetch_add(crate::time::cycles().saturating_sub(began), Ordering::Relaxed);
    }
}
