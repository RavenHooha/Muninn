//! A pass/fail record of what actually worked.
//!
//! On a machine with no serial port the screen is the only output, and
//! forty lines of numbers do not say whether anything is wrong. This
//! collects a verdict per thing as the kernel runs and prints it in one
//! block at the end, so the answer to "did it work" is readable from
//! across the room instead of inferred from a wall of figures.

use spin::Mutex;

pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub note: &'static str,
}

static LOG: Mutex<[Option<Check>; 32]> = Mutex::new([const { None }; 32]);

pub fn record(name: &'static str, ok: bool, note: &'static str) {
    let mut l = LOG.lock();
    if let Some(slot) = l.iter().position(|c| c.is_none()) {
        l[slot] = Some(Check { name, ok, note });
    }
}

/// How many passed, how many were recorded.
pub fn tally() -> (usize, usize) {
    let l = LOG.lock();
    let total = l.iter().flatten().count();
    let good = l.iter().flatten().filter(|c| c.ok).count();
    (good, total)
}

pub fn report() {
    let l = LOG.lock();
    for c in l.iter().flatten() {
        crate::serial_println!(
            "    [{}]  {:<26} {}",
            if c.ok { "ok  " } else { "FAIL" },
            c.name,
            c.note
        );
    }
}

/// The report as text, for writing somewhere that survives a reboot.
pub fn as_text() -> alloc::string::String {
    use core::fmt::Write;
    let mut out = alloc::string::String::new();
    let (good, total) = tally();
    let _ = writeln!(out, "heka verdict: {} of {}", good, total);
    let l = LOG.lock();
    for c in l.iter().flatten() {
        let _ = writeln!(out, "[{}] {:<26} {}",
            if c.ok { "ok  " } else { "FAIL" }, c.name, c.note);
    }
    out
}
