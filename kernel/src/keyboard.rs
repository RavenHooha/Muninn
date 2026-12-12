//! A polled PS/2 keyboard.
//!
//! Polled rather than interrupt-driven on purpose: this exists so the
//! kernel can stop and wait to be told to continue, and waiting is the
//! entire job. An interrupt handler would be more correct and buys
//! nothing until there is a shell.
//!
//! Laptops have USB keyboards, but almost all of them emulate a PS/2
//! controller for the internal one, because the firmware needs a keyboard
//! before any USB stack exists. That emulation is what this talks to. If
//! a machine does not provide it, nothing here works and the kernel waits
//! forever, which is a safe way to fail.

use x86_64::instructions::port::Port;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
/// Status bit 0: there is a byte to read.
const OUTPUT_FULL: u8 = 1;

/// A scancode if one is waiting, otherwise nothing. Never blocks.
pub fn poll_raw() -> Option<u8> {
    unsafe {
        if Port::<u8>::new(STATUS).read() & OUTPUT_FULL == 0 {
            return None;
        }
        Some(Port::<u8>::new(DATA).read())
    }
}

/// Scancode set 1: a make code has the top bit clear, a break code — the
/// key coming back up — has it set. Only presses are interesting here.
pub fn poll_press() -> Option<u8> {
    match poll_raw() {
        Some(c) if c < 0x80 => Some(c),
        _ => None,
    }
}

/// Enough of the set-1 table to read an answer.
pub fn to_char(code: u8) -> Option<char> {
    const MAP: &[(u8, char)] = &[
        (0x02, '1'), (0x03, '2'), (0x04, '3'), (0x05, '4'), (0x06, '5'),
        (0x07, '6'), (0x08, '7'), (0x09, '8'), (0x0A, '9'), (0x0B, '0'),
        (0x10, 'q'), (0x11, 'w'), (0x12, 'e'), (0x13, 'r'), (0x14, 't'),
        (0x15, 'y'), (0x16, 'u'), (0x17, 'i'), (0x18, 'o'), (0x19, 'p'),
        (0x1E, 'a'), (0x1F, 's'), (0x20, 'd'), (0x21, 'f'), (0x22, 'g'),
        (0x23, 'h'), (0x24, 'j'), (0x25, 'k'), (0x26, 'l'),
        (0x2C, 'z'), (0x2D, 'x'), (0x2E, 'c'), (0x2F, 'v'), (0x30, 'b'),
        (0x31, 'n'), (0x32, 'm'),
        (0x39, ' '), (0x1C, '\n'), (0x01, '\x1b'),
    ];
    MAP.iter().find(|(c, _)| *c == code).map(|(_, ch)| *ch)
}

/// Drains anything the firmware left in the buffer, so a key pressed
/// during boot does not count as an answer.
pub fn drain() {
    while poll_raw().is_some() {}
}

/// Waits until one of `keys` is pressed. Returns None if nothing is
/// connected and `give_up` cycles pass; pass 0 to wait forever.
pub fn wait_for(keys: &[char], give_up: u64) -> Option<char> {
    let start = crate::time::cycles();
    loop {
        if let Some(code) = poll_press() {
            if let Some(ch) = to_char(code) {
                if keys.is_empty() || keys.contains(&ch) {
                    return Some(ch);
                }
            }
        }
        if give_up != 0 && crate::time::cycles() - start > give_up {
            return None;
        }
        core::hint::spin_loop();
    }
}
