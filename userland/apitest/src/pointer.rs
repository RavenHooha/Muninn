//! Whether there is a mouse, as GetSystemMetrics says it.
//!
//! Every index GetSystemMetrics did not know answered 0, and three of
//! those are about the mouse: so every program was told there was none,
//! on a machine being pointed at with one. Chromium makes the `pointer`
//! and `hover` media features a page sees from these, so every page was
//! told the browser had no pointing device. The answers now come from
//! whether a mouse is attached; this is the check that they do.
//!
//! The answers have to agree with each other on any machine. What they
//! are depends on the machine: the suite's emulator has no mouse, and
//! there the right answer is none. `apitest only pointer mouse` is for a
//! run that has one (MUNINN_MOUSE=1, or Windows, where it was run), and
//! then it must be found.

use crate::{check, check_val, section};

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCommandLineA() -> *const u8;
}

const SM_MOUSEPRESENT: i32 = 19;
const SM_CMOUSEBUTTONS: i32 = 43;
const SM_MOUSEWHEELPRESENT: i32 = 75;

/// Whether the command line has the word `mouse`: the run was started
/// with one attached.
fn mouse_promised() -> bool {
    let line = unsafe {
        let line = GetCommandLineA();
        let mut n = 0;
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(line, n)
    };
    line.split(|&b| b == b' ').any(|word| word == b"mouse")
}

pub fn run() {
    section(b"pointer: whether there is a mouse");
    let (present, buttons, wheel) = unsafe {
        (GetSystemMetrics(SM_MOUSEPRESENT), GetSystemMetrics(SM_CMOUSEBUTTONS), GetSystemMetrics(SM_MOUSEWHEELPRESENT))
    };
    check_val((present != 0) == (buttons != 0), b"a mouse is present exactly when it has buttons", buttons as u64);
    check_val(buttons >= 0 && buttons <= 16, b"and they are a believable number", buttons as u64);
    check(wheel == 0 || present != 0, b"and there is no wheel without a mouse");
    if mouse_promised() {
        check_val(present != 0, b"this run has a mouse, and SM_MOUSEPRESENT says so", present as u64);
        check_val(buttons >= 2, b"with at least two buttons", buttons as u64);
    }
}
