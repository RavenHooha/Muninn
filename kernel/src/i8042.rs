//! The keyboard controller, brought up properly.
//!
//! The first version of this read the status port and hoped. That works
//! under an emulator, where the controller is always enabled, and fails
//! on real firmware, which hands the machine over with both ports shut
//! off — UEFI drives the keyboard itself right up until ExitBootServices
//! and does not leave it running for whoever comes next. A keyboard that
//! is physically present and electrically fine reads as silence, and
//! silence is indistinguishable from absence.
//!
//! So: disable both ports, drain whatever is stale, test the controller,
//! test the port, enable it, reset the device on it, and only then start
//! reading. Every step has an expected answer, and a step that gives the
//! wrong one says which part is missing instead of leaving one symptom
//! for five causes.
//!
//! Translation is left on. The controller can convert the keyboard's
//! native set-2 codes into the set-1 codes the original PC used, and
//! letting it do that is one less table to carry.

use x86_64::instructions::port::Port;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

const OUTPUT_FULL: u8 = 1 << 0;
const INPUT_FULL: u8 = 1 << 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Never asked.
    Unknown,
    /// No controller answers here at all.
    Missing,
    /// The controller is there but its self test failed.
    Broken,
    /// Up, with a device on the first port.
    Ready,
    /// Up, but nothing is on the first port.
    Empty,
}

static mut STATE: State = State::Unknown;

pub fn state() -> State {
    unsafe { STATE }
}

pub fn describe() -> &'static str {
    match state() {
        State::Unknown => "not probed",
        State::Missing => "no controller - nothing answers at 0x64",
        State::Broken => "controller failed its self test",
        State::Ready => "controller up, keyboard answering",
        State::Empty => "controller up, no keyboard on port 1",
    }
}

fn wait_writable() -> bool {
    for _ in 0..100_000 {
        if unsafe { Port::<u8>::new(STATUS).read() } & INPUT_FULL == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn wait_readable() -> bool {
    // Generous: a device reset takes the keyboard's own firmware a few
    // hundred milliseconds to answer, which is forever in cycles.
    let deadline = crate::time::cycles() + crate::time::ms(600);
    while crate::time::cycles() < deadline {
        if unsafe { Port::<u8>::new(STATUS).read() } & OUTPUT_FULL != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn command(byte: u8) {
    if wait_writable() {
        unsafe { Port::<u8>::new(COMMAND).write(byte) };
    }
}

fn write_data(byte: u8) {
    if wait_writable() {
        unsafe { Port::<u8>::new(DATA).write(byte) };
    }
}

fn read_data() -> Option<u8> {
    if !wait_readable() {
        return None;
    }
    Some(unsafe { Port::<u8>::new(DATA).read() })
}

/// Send a byte to the keyboard itself and wait for its acknowledgement.
///
/// The device answers 0xFA to everything it accepted and 0xFE to ask for
/// a resend. Retrying is not politeness — a keyboard that missed a byte
/// stays in whatever mode it was in, and the next command is interpreted
/// as a parameter to the one it did not get.
fn to_device(byte: u8) -> bool {
    for _ in 0..3 {
        write_data(byte);
        match read_data() {
            Some(0xFA) => return true,
            Some(0xFE) => continue,
            _ => return false,
        }
    }
    false
}

/// Bring the controller up. Safe to call once; it records what it found.
pub fn init() -> State {
    // An absent controller reads as all ones on both ports, because
    // nothing drives the bus low. A status byte of 0xFF is not a status.
    let first = unsafe { Port::<u8>::new(STATUS).read() };
    if first == 0xFF {
        unsafe { STATE = State::Missing };
        return State::Missing;
    }

    // Both ports off before anything else. A device that sends a byte
    // in the middle of configuration corrupts the exchange, and the
    // second port is where a trackpad would do exactly that.
    command(0xAD);
    command(0xA7);
    drain();

    // The configuration byte, with both interrupts off — this kernel
    // polls — and translation left alone.
    command(0x20);
    let config = read_data().unwrap_or(0);
    let wanted = (config & !0b0100_0011) | 0b0100_0000; // no IRQs, translation on
    command(0x60);
    write_data(wanted);

    // Self test. The controller answers 0x55, and on some parts it
    // forgets its configuration doing so, which is why it is written
    // back afterwards rather than before.
    command(0xAA);
    match read_data() {
        Some(0x55) => {}
        _ => {
            unsafe { STATE = State::Broken };
            return State::Broken;
        }
    }
    command(0x60);
    write_data(wanted);

    // Test the first port specifically. Zero means the lines are good.
    command(0xAB);
    let port_ok = matches!(read_data(), Some(0x00));

    command(0xAE); // enable port 1
    drain();

    if !port_ok {
        unsafe { STATE = State::Empty };
        return State::Empty;
    }

    // Reset the keyboard. It answers the acknowledgement first and its
    // power-on self test result second, and the second one can be slow
    // enough that a tighter timeout reads it as nothing there.
    let reset = to_device(0xFF) && matches!(read_data(), Some(0xAA));
    // Scanning on. Without this the keyboard is awake and reporting
    // nothing, which looks exactly like a keyboard that is not there.
    let scanning = to_device(0xF4);
    drain();

    let s = if reset && scanning { State::Ready } else { State::Empty };
    unsafe { STATE = s };
    s
}

/// A scancode if one is waiting, otherwise nothing. Never blocks.
pub fn poll_raw() -> Option<u8> {
    unsafe {
        let status = Port::<u8>::new(STATUS).read();
        if status == 0xFF || status & OUTPUT_FULL == 0 {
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
        (0x0C, '-'), (0x0D, '='), (0x0E, '\x08'),
        (0x10, 'q'), (0x11, 'w'), (0x12, 'e'), (0x13, 'r'), (0x14, 't'),
        (0x15, 'y'), (0x16, 'u'), (0x17, 'i'), (0x18, 'o'), (0x19, 'p'),
        (0x1A, '['), (0x1B, ']'),
        (0x1E, 'a'), (0x1F, 's'), (0x20, 'd'), (0x21, 'f'), (0x22, 'g'),
        (0x23, 'h'), (0x24, 'j'), (0x25, 'k'), (0x26, 'l'),
        (0x27, ';'), (0x28, '\''), (0x29, '`'),
        (0x2B, '\\'),
        (0x2C, 'z'), (0x2D, 'x'), (0x2E, 'c'), (0x2F, 'v'), (0x30, 'b'),
        (0x31, 'n'), (0x32, 'm'),
        (0x33, ','), (0x34, '.'), (0x35, '/'),
        (0x39, ' '), (0x0F, '\t'), (0x1C, '\n'), (0x01, '\x1b'),
    ];
    MAP.iter().find(|(c, _)| *c == code).map(|(_, ch)| *ch)
}

/// Drains anything the firmware left in the buffer, so a key pressed
/// during boot does not count as an answer.
pub fn drain() {
    for _ in 0..32 {
        if poll_raw().is_none() {
            return;
        }
    }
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
