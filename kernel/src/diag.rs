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
use spin::Mutex;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn _line(args: fmt::Arguments) {
    use core::fmt::Write;
    let mut s = String::new();
    let _ = s.write_fmt(args);
    let mut l = LINES.lock();
    // Bounded. A loop that logs would otherwise eat the heap and take
    // the diagnostic down with everything else.
    if l.len() < 64 {
        l.push(s);
    }
}

#[macro_export]
macro_rules! diag {
    ($($arg:tt)*) => { $crate::diag::_line(format_args!($($arg)*)) };
}

pub fn report() {
    let l = LINES.lock();
    if l.is_empty() {
        return;
    }
    crate::serial_println!("");
    crate::serial_println!("  ---- hardware ----");
    for line in l.iter() {
        crate::serial_println!("  {}", line);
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
