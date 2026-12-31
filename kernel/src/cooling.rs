//! What gives way to what, on a machine with one cooler for two chips.
//!
//! Two things decided every two seconds, from the processor's and the
//! card's temperatures and the processor's power, and each measured on
//! this laptop under HDRPTest (2026-12-28):
//!
//! - At a desk the fans follow ASUS's quiet curve. Under load any curve of
//!   ASUS's is slower than the controller's own judgement (66 frames a
//!   second against 83), and that judgement is slow to come: on a cold
//!   machine it kept the fans at 4100 turns through most of a minute of
//!   HDRPTest with the card at 86 degrees, and reached its 8000 three
//!   minutes later (2026-12-29). So with something hot they are told to
//!   give all they have, and with work that heats nothing much the
//!   controller judges.
//! - The processor boosts until the card is hot enough to slow itself
//!   down. From there its boost costs the card more than it gives the
//!   program: off, 96 frames a second; on, 91 before and 87 after. A
//!   program that waits for the processor leaves the card cooler than
//!   that, and keeps it.
//!   Asked again with the fans at 8000 (e85fa50, 2026-12-29), four minutes
//!   of it, twenty seconds at each limit, there and back: hot, 109 frames a
//!   second at 3.3 GHz and 16.5 W, as many at 3.7, 107 to 110 at 4.2 and
//!   25 W, and 102 and falling with no limit and 35 W. The clocks between
//!   are worth nothing here, so it stays on or off. What looks like boost
//!   being worth more, in the first half minute, is a card still warming.
//!
//! Since 2026-12-31 the fans give all they have for any work at all, and from
//! the moment the machine is up and not from when the desktop starts. Left
//! to the controller's judgement through the boot's own checks, the
//! processor was at 93 to 95 degrees within a minute at 28 watts, on every
//! boot, with the fans still quiet to the ear; and the laptop stopped four
//! times in four boots that day, sooner each time as it warmed. Quiet is
//! for a machine with nothing to do.
//!
//! The deciding is plain arithmetic, held to account on the build machine
//! by tools/amlcheck; the thread at the bottom is what looks and does.

/// How often it looks.
pub const EVERY_MS: u64 = 2000;

/// Degrees, and tenths of a watt. None is what cannot be read, and what
/// cannot be read is not a reason for anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub processor: u32,
    pub card: Option<u32>,
    pub power: Option<u64>,
}

/// Who says how fast the fans turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    /// The curve that was handed over: ASUS's quiet one, or one asked for.
    #[default]
    Curve,
    /// The controller's own judgement.
    Controller,
    /// All they have.
    Full,
}

/// When a fan curve handed over gives way, to what, and when it comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fans {
    /// Looks in a row that saw warmth or work, and that saw neither.
    hot: u32,
    light: u32,
    rule: Rule,
}

impl Fans {
    pub fn new(rule: Rule) -> Fans {
        Fans { rule, ..Fans::default() }
    }

    /// The rule from now on, if that changes. Between the sets of limits is
    /// neither, so that it does not go back and forth; coming back takes
    /// half a minute, giving way four seconds.
    pub fn look(&mut self, l: Look) -> Option<Rule> {
        let card_over = |limit| l.card.is_some_and(|c| c >= limit);
        let power_over = |limit| l.power.is_some_and(|p| p >= limit);
        // Warm, or working: twenty watts is work, and work is warm soon.
        let hot = l.processor >= 85 || card_over(78) || power_over(200);
        let light = l.processor < 78 && !card_over(75) && !power_over(150);
        self.hot = if hot { self.hot + 1 } else { 0 };
        self.light = if light { self.light + 1 } else { 0 };
        let now = match self.rule {
            _ if self.hot >= 2 => Rule::Full,
            _ if self.light >= 15 => Rule::Curve,
            as_it_is => as_it_is,
        };
        (now != self.rule).then(|| {
            *self = Fans::new(now);
            now
        })
    }
}

/// When the processor's boost gives way to the card, which shares its
/// cooler, and comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Boost {
    hot: u32,
    cool: u32,
}

/// The processor at its limit.
pub const PROCESSOR_HOT: u32 = 92;
/// The clocks it is held to, one after the other, while it stays there;
/// after the last, no boost at all.
pub const STEPS: [u32; 4] = [4500, 4200, 3900, 3600];

/// How far the processor's own heat has brought its clock down.
///
/// The processor was left to hold itself at 95 degrees, as it is built to.
/// On 2026-12-31 the laptop stopped four times in four boots, each time with
/// one core a byte from where it should have been or with a register that
/// nothing had written, each time after the processor had been at 93 to 95
/// degrees, and sooner each time as the machine warmed: 549, 334, 151 and
/// 125 seconds. With boost taken away at the limit it ran the whole list
/// for the first time. That is no proof that the heat did it; it is reason
/// enough not to sit at the limit with the clock and the voltage at their
/// highest.
///
/// Off and on was the first rule, and went back and forth every forty
/// seconds - ten at 95 degrees, half a minute at two thirds of the speed.
/// So it goes down a step at a time and comes up a step at a time, and
/// stays at the fastest clock the cooler can carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    hot: u32,
    cool: u32,
    step: usize,
}

impl Clock {
    /// 0 for no limit, then each of `STEPS`, then one more for no boost.
    pub fn step(&self) -> usize {
        self.step
    }

    /// The step from now on, if that changes: down after six seconds at the
    /// limit, up after ten well under it. A processor that cannot be read
    /// is a reason for neither.
    pub fn look(&mut self, l: Look) -> Option<usize> {
        self.hot = if l.processor >= PROCESSOR_HOT { self.hot + 1 } else { 0 };
        self.cool = if l.processor != 0 && l.processor < 85 { self.cool + 1 } else { 0 };
        let step = if self.hot >= 3 && self.step <= STEPS.len() {
            self.step + 1
        } else if self.cool >= 5 && self.step > 0 {
            self.step - 1
        } else {
            return None;
        };
        *self = Clock { step, ..Clock::default() };
        Some(step)
    }
}

impl Boost {
    /// Whether it should be on from now on, if that changes. The card
    /// slows itself at 87 degrees and sits at 86 and 87 while it does.
    pub fn look(&mut self, l: Look, on: bool) -> Option<bool> {
        self.hot = if l.card.is_some_and(|c| c >= 85) { self.hot + 1 } else { 0 };
        self.cool = if l.card.is_none_or(|c| c < 76) { self.cool + 1 } else { 0 };
        let want = if on { self.hot < 5 } else { self.cool >= 5 };
        (want != on).then(|| {
            *self = Boost::default();
            want
        })
    }
}

#[cfg(target_os = "none")]
pub use looking::{last, start};

#[cfg(target_os = "none")]
mod looking {
    use super::*;
    use crate::{boost, fan};
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    /// What it last saw, for a fault to say: degrees of the processor and of
    /// the card, tenths of a watt, the two fans' turns, each in sixteen bits
    /// but the watts; and how many looks ago the processor was last hot.
    static SAW: AtomicU64 = AtomicU64::new(0);
    static FANS: AtomicU64 = AtomicU64::new(0);
    static LOOKS: AtomicU64 = AtomicU64::new(0);
    static HOT_AT: AtomicU64 = AtomicU64::new(0);

    /// A line for a fault report, with no lock taken and nothing asked of
    /// the machine: what the last look saw. None before the first.
    pub fn last() -> Option<alloc::string::String> {
        let looks = LOOKS.load(Ordering::Relaxed);
        if looks == 0 {
            return None;
        }
        let (saw, fans, hot) = (SAW.load(Ordering::Relaxed), FANS.load(Ordering::Relaxed), HOT_AT.load(Ordering::Relaxed));
        let clock = match (boost::there(), boost::is_off(), boost::capped()) {
            (false, ..) => alloc::string::String::from("not there"),
            (_, true, _) => alloc::string::String::from("off"),
            (_, _, Some(mhz)) => alloc::format!("on, held to {} MHz", mhz),
            _ => alloc::string::String::from("on"),
        };
        Some(alloc::format!("processor {} C at {} W, card {} C, fans {} and {} turns, boost {}; the processor was last at {} C or more {}",
            saw & 0xFFFF, (saw >> 32) / 10, saw >> 16 & 0xFFFF, fans & 0xFFFF_FFFF, fans >> 32, clock, PROCESSOR_HOT,
            if hot == 0 { alloc::string::String::from("never") } else { alloc::format!("{} s before the last look", (looks - hot) * EVERY_MS / 1000) }))
    }

    /// Once, as soon as there are threads: the boot's own checks are work,
    /// and heat the machine before any desktop is asked for. The card is
    /// looked at from when there is one. Nothing on a machine with neither
    /// thing to decide.
    pub fn start() {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if (fan::known() || boost::there()) && !STARTED.swap(true, Ordering::AcqRel) {
            crate::thread::spawn("cooling", cooling);
        }
    }

    extern "C" fn cooling() -> ! {
        let mut fans = fan::Keeping::default();
        let mut boosting = Boost::default();
        let mut clock = Clock::default();
        // What the card's rule says, which the processor's cannot overrule.
        let mut for_the_card = true;
        loop {
            let until = crate::time::cycles() + crate::time::ms(EVERY_MS);
            crate::thread::arm(crate::thread::Wait::Until(until));
            crate::thread::sleep();
            crate::thread::disarm();
            let l = Look {
                processor: fan::degrees().unwrap_or(0),
                card: crate::commands::desktop_card()
                    .and_then(|c| crate::therm::temperature(crate::needs::Window::open(&c)).tenths)
                    .map(|t| t as u32 / 10),
                power: crate::power::tenths_of_a_watt(),
            };
            let turns = fan::turns().unwrap_or([0, 0]);
            let looks = LOOKS.fetch_add(1, Ordering::Relaxed) + 1;
            SAW.store(l.processor as u64 & 0xFFFF | (l.card.unwrap_or(0) as u64 & 0xFFFF) << 16 | l.power.unwrap_or(0) << 32, Ordering::Relaxed);
            FANS.store(turns[0] as u64 | (turns[1] as u64) << 32, Ordering::Relaxed);
            if l.processor >= PROCESSOR_HOT {
                HOT_AT.store(looks, Ordering::Relaxed);
            }
            let say = |what: &str| crate::log_println!("  cooling: {} - processor {} C at {} W, card {} C, fans {} and {} turns",
                what, l.processor, l.power.unwrap_or(0) / 10, l.card.unwrap_or(0), turns[0], turns[1]);
            // While it is at its limit, every ten seconds: how long it stays
            // there is what is wanted to be known.
            if l.processor >= PROCESSOR_HOT && looks % 5 == 0 {
                say("still at its limit");
            }
            match fans.look(l) {
                Some(Rule::Curve) => say("the fans are quiet"),
                Some(Rule::Controller) => say("work to do, the controller has the fans"),
                Some(Rule::Full) => say("hot, the fans give all they have"),
                None => {}
            }
            if boost::there() && boost::by_itself() {
                let card = boosting.look(l, for_the_card);
                let stepped = clock.look(l);
                if let Some(on) = card {
                    for_the_card = on;
                }
                if card.is_some() || stepped.is_some() {
                    // A clock in between is only there on a processor that
                    // can be held to one; elsewhere any step is none at all.
                    let step = clock.step();
                    let held = (1..=STEPS.len()).contains(&step).then(|| STEPS[step - 1]).filter(|_| boost::can_cap());
                    let on = for_the_card && (step == 0 || held.is_some());
                    let mut good = true;
                    if on == boost::is_off() {
                        let (agreed, cores) = boost::set(on);
                        good &= agreed == cores;
                    }
                    if boost::can_cap() && boost::capped() != held.filter(|_| on) {
                        let (agreed, cores) = boost::cap(held.filter(|_| on));
                        good &= agreed == cores;
                    }
                    match (good, on, held) {
                        (false, ..) => say("the clock was not set on every core"),
                        (_, false, _) if !for_the_card => say("boost off, the card needs the cooler"),
                        (_, false, _) => say("boost off, the processor is at its limit"),
                        (_, _, Some(mhz)) => crate::log_println!("  cooling: the processor is held to {} MHz - {} C at {} W, card {} C, fans {} and {} turns",
                            mhz, l.processor, l.power.unwrap_or(0) / 10, l.card.unwrap_or(0), turns[0], turns[1]),
                        _ => say("boost on, with no limit"),
                    }
                }
            }
        }
    }
}
