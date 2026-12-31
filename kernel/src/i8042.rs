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

    // The configuration byte. Interrupts off because this kernel polls,
    // translation on so the controller hands us set 1, and the clock
    // enabled - bit 4 is "first port clock disabled" and the 0xAD above
    // just set it, so preserving what was read would write the port
    // back off every time.
    command(0x20);
    let config = read_data().unwrap_or(0);
    let wanted = (config & !0b0101_0011) | 0b0100_0000;
    command(0x60);
    write_data(wanted);
    crate::diag!("i8042 config {:02x} -> {:02x}", config, wanted);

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
    let port_test = read_data();
    let port_ok = matches!(port_test, Some(0x00));
    crate::diag!("i8042 self test ok, port test {:?}", port_test);

    command(0xAE); // enable port 1
    drain();

    if !port_ok {
        unsafe { STATE = State::Empty };
        return State::Empty;
    }

    // Reset the keyboard. It answers the acknowledgement first and its
    // power-on self test result second, and the second one can be slow
    // enough that a tighter timeout reads it as nothing there.
    let acked = to_device(0xFF);
    let post = read_data();
    let reset = acked && matches!(post, Some(0xAA));
    // Scanning on. Without this the keyboard is awake and reporting
    // nothing, which looks exactly like a keyboard that is not there.
    let scanning = to_device(0xF4);
    // What kind of device it is. A keyboard answers 0xAB followed by a
    // second byte; a mouse answers 0x00. Asking is how we learn whether
    // the thing that acknowledged a reset is the thing we want.
    let id = if to_device(0xF2) { (read_data(), read_data()) } else { (None, None) };
    crate::diag!("i8042 reset ack {} post {:?} scanning {} id {:?}",
                 acked, post, scanning, id);
    // Scanning has to be turned back on after an identify: the device
    // stops reporting to answer it, and nothing turns it back on.
    let rescan = to_device(0xF4);
    drain();
    crate::diag!("i8042 rescan {} status {:02x}", rescan,
                 unsafe { Port::<u8>::new(STATUS).read() });

    let s = if reset && scanning { State::Ready } else { State::Empty };
    unsafe { STATE = s };
    s
}

/// Wake the keyboard without disturbing anything else.
///
/// The firmware had this keyboard working minutes ago - it is how the
/// boot menu was navigated. So the least invasive thing that can
/// possibly work is to leave its configuration alone and ask the device
/// to start reporting again, which is the one thing ExitBootServices is
/// likely to have stopped.
///
/// The full sequence below does the opposite: it disables both ports,
/// resets the controller and runs its self test. That is correct by the
/// book and the book was written for a discrete 8042. Here the chip is
/// emulated by the laptop's embedded controller, and a controller self
/// test is exactly the kind of thing an emulation gets wrong - it
/// answers 0x55 because it must, and quietly stops forwarding keys.
pub fn gentle() -> State {
    let first = unsafe { Port::<u8>::new(STATUS).read() };
    if first == 0xFF {
        unsafe { STATE = State::Missing };
        return State::Missing;
    }
    drain();
    // Enable the first port and turn off its interrupt, leaving every
    // other bit of the configuration as the firmware left it.
    command(0xAE);
    command(0x20);
    let config = read_data().unwrap_or(0);
    let wanted = (config & !0b0001_0001) | 0b0100_0000;
    command(0x60);
    write_data(wanted);
    let scanning = to_device(0xF4);
    drain();
    crate::diag!("i8042 gentle: config {:02x} -> {:02x}, scanning {}",
                 config, wanted, scanning);
    let s = if scanning { State::Ready } else { State::Empty };
    unsafe { STATE = s };
    s
}

/// Collect whatever arrives for a while. Returns how many bytes did.
/// Bytes the keyboard says in answer to the kernel rather than to a
/// finger. An acknowledgement is not a keystroke, and counting it as
/// one is how a port that has never delivered a key gets reported as
/// working.
fn is_chatter(b: u8) -> bool {
    matches!(b, 0xFA | 0xFE | 0xEE | 0xAA | 0x00 | 0xFF)
}

fn collect(seconds: u64, seen: &mut [u8]) -> (usize, u8) {
    // Whatever is already in the buffer is the tail of the
    // conversation that just happened, not something anybody typed.
    // This is why the first window used to show a byte and the second
    // never did: the first was reading its own acknowledgements back.
    drain();

    let deadline = crate::time::cycles() + crate::time::ms(seconds * 1000);
    let mut n = 0usize;
    let mut status_seen = 0u8;
    while crate::time::cycles() < deadline {
        let st = unsafe { Port::<u8>::new(STATUS).read() };
        if st == 0xFF {
            continue;
        }
        status_seen |= st;
        if st & OUTPUT_FULL != 0 {
            let b = unsafe { Port::<u8>::new(DATA).read() };
            if is_chatter(b) {
                continue;
            }
            if n < seen.len() {
                seen[n] = b;
                n += 1;
            }
        }
        core::hint::spin_loop();
    }
    (n, status_seen)
}

fn show(label: &str, seen: &[u8], n: usize, status: u8) {
    if n == 0 {
        crate::println!("  {}: nothing. status bits {:02x}", label, status);
        crate::diag!("i8042 {}: nothing, status {:02x}", label, status);
        return;
    }
    let mut d = alloc::string::String::new();
    for b in seen[..n].iter() {
        use core::fmt::Write;
        let _ = write!(d, "{:02x} ", b);
    }
    crate::println!("  {}: {} bytes", label, n);
    crate::println!("    {}", d);
    crate::diag!("i8042 {}: {}", label, d);
}

/// Watch the port and report what actually arrives.
///
/// The init sequence can pass every step it knows how to check and the
/// keyboard can still deliver nothing - the controller answering its own
/// self test says nothing about whether keystrokes reach us. This is the
/// only question that matters and there is no way to ask it except to
/// wait and see, which cannot be a shell command on a machine where the
/// reason you are asking is that the shell takes no input.
pub fn watch(seconds: u64) {
    let mut seen = [0u8; 24];
    // Cleared between the two windows as well, further down. Carrying
    // the first window's bytes into the second's report is the same
    // mistake one level up.
    seen.fill(0);

    // The gentle path first, because if it works the other one is
    // damage. Both get a turn in one boot: a reboot per experiment is
    // the expensive part of working on this machine.
    crate::println!("");
    crate::println!("  ---- keyboard ----");
    let g = gentle();
    crate::println!("  gentle wake: {}", describe());
    crate::println!("  press keys for {} seconds...", seconds);
    let (n, status) = collect(seconds, &mut seen);
    show("gentle", &seen, n, status);
    if n > 0 {
        crate::check::record("keyboard delivers keys", true, "without resetting the controller");
        return;
    }
    let _ = g;

    crate::println!("  nothing. trying the full reset...");
    seen.fill(0);
    init();
    crate::println!("  full init: {}", describe());
    crate::println!("  press keys again for {} seconds...", seconds);
    let (n2, status2) = collect(seconds, &mut seen);
    show("full", &seen, n2, status2);
    crate::check::record("keyboard delivers keys", n2 > 0,
                         if n2 > 0 { "after a full controller reset" }
                         else { "the device acks everything and sends nothing" });
}

/// The controller is the firmware pretending, and is not looked at again.
static LEFT_ALONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn left_alone() -> bool {
    LEFT_ALONE.load(core::sync::atomic::Ordering::Relaxed)
}

/// What a look at the controller costs, and who answers it.
pub struct Weighed {
    pub looks: u64,
    /// Nanoseconds a look takes: the middle one of them, and the longest.
    pub middle: u64,
    pub longest: u64,
    /// Times the processor went into the firmware during the looks, and
    /// during as long a time with none; None where that cannot be counted.
    pub firmware: Option<(u64, u64)>,
}

impl Weighed {
    /// Whether it is the firmware that answers: most looks took the
    /// processor into it, and as long without a look took it there far
    /// less often.
    pub fn pretended(&self) -> bool {
        self.firmware.is_some_and(|(during, without)| during >= self.looks / 2 && during >= without * 4 + 8)
    }
}

/// Looks at the controller's status two hundred times and says what that
/// cost.
///
/// On 2026-12-31 the laptop stopped three times in three boots, each time in
/// the desktop's thread, which had begun the day before to look at this
/// controller on every pass: once at an instruction that was valid, twice a
/// single byte before the instruction it should have been at, with the
/// kernel's code in memory as it was built and the thread's saved registers
/// untouched (`own.rs`). A look is `in al, dx`, one byte. On a laptop whose
/// keyboard is a USB device the controller at these ports may be nothing but
/// the firmware, which is told of each look by the chipset, stops the
/// machine, and answers - and may put the processor back a byte early to
/// have the look done again, by then somewhere else. Whether that is so
/// here is measured and not supposed: this says how often the firmware was
/// entered, and the desk leaves alone a controller that is the firmware when
/// the keyboard is one it reads itself.
pub fn weigh() -> Weighed {
    const LOOKS: usize = 200;
    // This core's own count of them (`smi.rs`), before and after.
    let entered = crate::smi::here();
    let mut took = [0u64; LOOKS];
    let began = crate::time::cycles();
    for t in took.iter_mut() {
        let from = crate::time::cycles();
        let _ = unsafe { Port::<u8>::new(STATUS).read() };
        *t = crate::time::cycles() - from;
    }
    let lasted = crate::time::cycles() - began;
    let after = crate::smi::here();
    // As long again with no look, for what the firmware does anyway.
    let began = crate::time::cycles();
    while crate::time::cycles() - began < lasted {
        core::hint::spin_loop();
    }
    let later = crate::smi::here();
    took.sort_unstable();
    let ns = |cycles: u64| cycles * 1_000 / crate::time::us(1).max(1);
    Weighed {
        looks: LOOKS as u64,
        middle: ns(took[LOOKS / 2]),
        longest: ns(took[LOOKS - 1]),
        firmware: match (entered, after, later) {
            (Some(a), Some(b), Some(c)) => Some((b.saturating_sub(a), c.saturating_sub(b))),
            _ => None,
        },
    }
}

/// From now on nothing here touches the controller's ports.
pub fn leave_alone() {
    LEFT_ALONE.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// A scancode if one is waiting, otherwise nothing. Never blocks.
pub fn poll_raw() -> Option<u8> {
    if left_alone() {
        return None;
    }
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

/// A key that went down or came up, as the desk wants it: the scan code
/// with its prefix above it (0xE0xx for the keys that send one, 0xE11D
/// for Pause) and whether it went down.
///
/// The prefixes arrive as bytes of their own, so what has been seen of a
/// key so far is kept between calls. An extended key is sometimes wrapped
/// in a pretended Shift (0xE0 0x2A and its kin), which is the keyboard
/// keeping an old PC's software happy and is no key at all.
pub fn poll_key() -> Option<(u16, bool)> {
    use core::sync::atomic::{AtomicU8, Ordering};
    // 0: nothing; 0xE0: the prefix; 0xE1: Pause's first byte; 0xE2: its
    // second.
    static SEEN: AtomicU8 = AtomicU8::new(0);
    loop {
        let b = poll_raw()?;
        match (SEEN.load(Ordering::Relaxed), b) {
            (0, 0xE0) | (0, 0xE1) => SEEN.store(b, Ordering::Relaxed),
            // An acknowledgement, a resend, an echo or an overrun: the
            // controller talking, not a key.
            (0, 0xFA) | (0, 0xFE) | (0, 0xEE) | (0, 0x00) | (0, 0xFF) => {}
            (0, b) => return Some(((b & 0x7F) as u16, b & 0x80 == 0)),
            (0xE0, b) => {
                SEEN.store(0, Ordering::Relaxed);
                if !matches!(b & 0x7F, 0x2A | 0x36) {
                    return Some((0xE000 | (b & 0x7F) as u16, b & 0x80 == 0));
                }
            }
            (0xE1, _) => SEEN.store(0xE2, Ordering::Relaxed),
            (_, b) => {
                SEEN.store(0, Ordering::Relaxed);
                return Some((0xE11D, b & 0x80 == 0));
            }
        }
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
