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
    /// Looks in a row that saw something hot, that saw work, and that saw
    /// neither.
    hot: u32,
    heavy: u32,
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
        let hot = l.processor >= 92 || card_over(80);
        let heavy = hot || power_over(200);
        let light = l.processor < 82 && !card_over(75) && !power_over(150);
        self.hot = if hot { self.hot + 1 } else { 0 };
        self.heavy = if heavy { self.heavy + 1 } else { 0 };
        self.light = if light { self.light + 1 } else { 0 };
        let now = match self.rule {
            _ if self.hot >= 2 => Rule::Full,
            Rule::Curve if self.heavy >= 2 => Rule::Controller,
            _ if self.light >= 15 => Rule::Curve,
            as_it_is => as_it_is,
        };
        (now != self.rule).then(|| {
            *self = Fans::new(now);
            now
        })
    }
}

/// When the processor's boost gives way to the card, and comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Boost {
    hot: u32,
    cool: u32,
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
pub use looking::start;

#[cfg(target_os = "none")]
mod looking {
    use super::*;
    use crate::{boost, fan};
    use core::sync::atomic::{AtomicBool, Ordering};

    /// Once, when the desktop starts: before it there is no card to look
    /// at. Nothing on a machine with neither thing to decide.
    pub fn start() {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if (fan::known() || boost::there()) && !STARTED.swap(true, Ordering::AcqRel) {
            crate::thread::spawn("cooling", cooling);
        }
    }

    extern "C" fn cooling() -> ! {
        let mut fans = fan::Keeping::default();
        let mut boosting = Boost::default();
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
            let say = |what: &str| crate::log_println!("  cooling: {} - processor {} C at {} W, card {} C",
                what, l.processor, l.power.unwrap_or(0) / 10, l.card.unwrap_or(0));
            match fans.look(l) {
                Some(Rule::Curve) => say("the fans are quiet"),
                Some(Rule::Controller) => say("work to do, the controller has the fans"),
                Some(Rule::Full) => say("hot, the fans give all they have"),
                None => {}
            }
            if boost::there() && boost::by_itself() {
                if let Some(on) = boosting.look(l, !boost::is_off()) {
                    let (agreed, cores) = boost::set(on);
                    say(if agreed != cores { "boost was not set on every core" }
                        else if on { "boost on" } else { "boost off, the card needs the cooler" });
                }
            }
        }
    }
}
