//! Register values, kept until they can be read.
//!
//! The machine this runs on has no serial port and, when the drivers
//! that could write a file are the ones that failed, no disk either.
//! The only output is a screen that scrolls, and everything interesting
//! about a failed controller is printed at the moment it fails — which
//! is forty lines before the end and gone by the time anyone looks.
//!
//! So the facts are collected as they are learned and printed last,
//! beside the verdict, where a photograph can reach them. This exists
//! because "it didn't work" came back twice with nothing attached to it,
//! and a second guess costs another boot.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use crate::lock::Mutex;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn _line(args: fmt::Arguments) {
    use core::fmt::Write;
    let mut s = String::new();
    let _ = s.write_fmt(args);
    let mut l = LINES.lock();
    // Bounded. A loop that logs would otherwise eat the heap and take
    // the diagnostic down with everything else.
    if l.len() < 256 {
        l.push(s);
    }
}

#[macro_export]
macro_rules! diag {
    ($($arg:tt)*) => { $crate::diag::_line(format_args!($($arg)*)) };
}

/// How many lines of text the screen holds, less room for the header
/// and the prompt at the foot. Asked rather than assumed: the laptop
/// and the emulator do not agree, and the whole point of paging is that
/// a photograph reaches the bottom of the page.
fn page() -> usize {
    let (_, height) = crate::screen::dimensions();
    if height == 0 {
        // Serial only. Nothing scrolls away, so do not page at all.
        return usize::MAX;
    }
    const LINE: usize = 26;
    const MARGIN: usize = 16;
    height.saturating_sub(MARGIN).saturating_div(LINE).saturating_sub(3).max(8)
}

pub fn report() {
    // Copied out: printing a page waits for a keypress, and the USB
    // driver logs while it polls. Holding the lock across that is a
    // deadlock against our own logger.
    let lines: Vec<String> = LINES.lock().clone();
    if lines.is_empty() {
        return;
    }
    let per = page();
    let pages = lines.len().div_ceil(per.max(1));
    crate::serial_println!("");
    for (n, chunk) in lines.chunks(per.max(1)).enumerate() {
        if pages > 1 {
            crate::serial_println!("  ---- hardware ({} of {}) ----", n + 1, pages);
        } else {
            crate::serial_println!("  ---- hardware ----");
        }
        for line in chunk {
            crate::serial_println!("  {}", line);
        }
        if n + 1 < pages {
            crate::serial_print!("  -- more, press a key --");
            wait_for_key();
            crate::serial_println!("");
        }
    }
}

/// Holds the page on screen until someone has looked at it. Gives up
/// after half a minute, because a machine where no keyboard came up is
/// exactly the machine whose diagnostic matters most, and it must not
/// stop here forever.
fn wait_for_key() {
    let deadline = crate::time::cycles() + crate::time::ms(30_000);
    while crate::time::cycles() < deadline {
        if crate::input::key().is_some() {
            return;
        }
        core::hint::spin_loop();
    }
}

pub fn as_text() -> String {
    use core::fmt::Write;
    let mut out = String::new();
    let l = LINES.lock();
    for line in l.iter() {
        let _ = writeln!(out, "{}", line);
    }
    out
}
