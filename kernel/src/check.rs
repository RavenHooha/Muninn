//! A pass/fail record of what actually worked.
//!
//! On a machine with no serial port the screen is the only output, and
//! forty lines of numbers do not say whether anything is wrong. This
//! collects a verdict per thing as the kernel runs and prints it in one
//! block at the end, so the answer to "did it work" is readable from
//! across the room instead of inferred from a wall of figures.
//!
//! There are three outcomes, not two. A capability the hardware does
//! not have is not a failure, and scoring it as one makes the failure
//! count mean "something is broken, or something is absent, and we are
//! not saying which". This harness has already talked us into believing
//! three figures that turned out to be emulator artifacts; the one
//! defence against a fourth is that it never claims to have measured
//! something it did not.

use spin::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail,
    /// The hardware does not offer it. Nothing was measured and nothing
    /// is wrong.
    Absent,
}

pub struct Check {
    pub name: &'static str,
    pub outcome: Outcome,
    pub note: &'static str,
}

static LOG: Mutex<[Option<Check>; 32]> = Mutex::new([const { None }; 32]);

fn push(name: &'static str, outcome: Outcome, note: &'static str) {
    let mut l = LOG.lock();
    if let Some(slot) = l.iter().position(|c| c.is_none()) {
        l[slot] = Some(Check { name, outcome, note });
    }
}

pub fn record(name: &'static str, ok: bool, note: &'static str) {
    push(name, if ok { Outcome::Pass } else { Outcome::Fail }, note);
}

/// Something this machine cannot do. Counted apart from both the things
/// that worked and the things that broke.
pub fn absent(name: &'static str, note: &'static str) {
    push(name, Outcome::Absent, note);
}

/// How many passed, and how many were actually testable.
///
/// Absences are in neither number. On a machine missing a feature,
/// "25 of 25, 1 not available" is the truth and "25 of 26" is not.
pub fn tally() -> (usize, usize) {
    let l = LOG.lock();
    let total = l
        .iter()
        .flatten()
        .filter(|c| c.outcome != Outcome::Absent)
        .count();
    let good = l.iter().flatten().filter(|c| c.outcome == Outcome::Pass).count();
    (good, total)
}

/// How many things this machine simply does not have.
pub fn absences() -> usize {
    let l = LOG.lock();
    l.iter().flatten().filter(|c| c.outcome == Outcome::Absent).count()
}

fn label(o: Outcome) -> &'static str {
    match o {
        Outcome::Pass => "ok  ",
        Outcome::Fail => "FAIL",
        Outcome::Absent => "n/a ",
    }
}

pub fn report() {
    let l = LOG.lock();
    for c in l.iter().flatten() {
        crate::serial_println!("    [{}]  {:<26} {}", label(c.outcome), c.name, c.note);
    }
}

/// The report as text, for writing somewhere that survives a reboot.
pub fn as_text() -> alloc::string::String {
    use core::fmt::Write;
    let mut out = alloc::string::String::new();
    let (good, total) = tally();
    let skipped = absences();
    let _ = writeln!(out, "muninn verdict: {} of {}", good, total);
    if skipped > 0 {
        let _ = writeln!(out, "{} not available on this machine", skipped);
    }
    let l = LOG.lock();
    for c in l.iter().flatten() {
        let _ = writeln!(out, "[{}] {:<26} {}", label(c.outcome), c.name, c.note);
    }
    out
}
