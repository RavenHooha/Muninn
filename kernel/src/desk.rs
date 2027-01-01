//! The desk: one keyboard, one pointer and one window in front, for the
//! whole machine.
//!
//! Before this, a program asked the kernel for "a character that has been
//! typed" and whoever asked first had it; the pointer was a state the
//! desktop wrote and a program read, with one button. That is enough for a
//! terminal and not for a Windows program, which is told about keys - each
//! one going down and coming up, with the scan code of where it is on the
//! keyboard - and about every button and the wheel, and is told when its
//! window comes to the front and when it leaves it.
//!
//! So the devices are read in one place (`pump`), and what they did is
//! turned into events and put where it belongs:
//!
//! - **Keys** go to the process whose window is in front. With no window
//!   in front they are the console's, as characters, made here from the US
//!   layout the console has always had. Which keys are held this instant
//!   is kept for the machine (`down`), whoever the events went to.
//! - **The pointer** has one place on the screen. What it does goes to the
//!   process whose window it is over - or that captured it - and, as
//!   motion alone, to the process in front as well when that is another:
//!   a game reads the mouse however far the pointer is from its window.
//! - **The front** is one window, of one process, or none. A program asks
//!   for it (`front`), the desktop gives it by raising a pane, and both
//!   the process that gains it and the one that loses it are told.
//!
//! Each process has a queue of these (`Event`), which its `user32` takes
//! with `SYS_INPUT` and turns into the messages Windows sends. The serial
//! line is not the keyboard: it is the console's terminal, and what comes
//! down it is the console's whatever window is in front - a test can type
//! at the shell while a browser has the keys.
//!
//! On the bare console - every boot without the card's desktop, the
//! emulator's among them - this module owns the pointer's place and draws
//! it (`screen::pointer`), and the windows' order is `window.rs`'s. On the
//! desktop the compositor owns both and tells this module where the
//! pointer is and which pane is on top; the events are made the same way.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::lock::Mutex;
use crate::usb::Step;

/// What happened. `Event::kind`.
pub const KEY: u8 = 1;
pub const MOVE: u8 = 2;
pub const BUTTON: u8 = 3;
pub const WHEEL: u8 = 4;
pub const FRONT: u8 = 5;
pub const CLOSE: u8 = 6;
pub const SIZE: u8 = 7;
pub const LEFT: u8 = 8;

/// `Event::flags` of a key or a button: it came up. Of a front: gained.
pub const UP: u16 = 1;
pub const GAINED: u16 = 1;
/// Of a key going down: it was down already, and this is it repeating.
pub const REPEAT: u16 = 2;
/// Of anything the pointer did: the process told has the window in front,
/// so the motion is its to read as a mouse's and not only as a place.
pub const IN_FRONT: u16 = 0x100;

/// One thing that happened, as a process is told it: thirty-two bytes,
/// the same in `user32` (events.rs).
///
/// - a key: `a` its scan code (0xE0xx with the prefix, 0xE11D for Pause),
///   `flags` UP and REPEAT;
/// - the pointer moving: `a` and `b` how far the mouse itself moved, `x`
///   and `y` where the pointer is now on the screen;
/// - a button: `a` which (0 left, 1 right, 2 middle, 3 and 4 the side
///   ones), `flags` UP;
/// - the wheel: `a` how many notches, away from the hand positive;
/// - the front: `flags` GAINED or not;
/// - close: the user asked the window to close;
/// - size: the user gave the window's pane the size `a` by `b`;
/// - left: the pointer was over the window and is over it no longer.
///
/// `window` is the kernel's number for the window it is for, plus one, or
/// zero for none: motion the process in front is told about while the
/// pointer is somewhere else. `held` is the buttons held afterwards.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
    pub kind: u8,
    pub window: u8,
    pub flags: u16,
    pub a: i32,
    pub b: i32,
    pub x: i32,
    pub y: i32,
    pub time: u32,
    pub held: u32,
    pub spare: u32,
}

/// What a process may have waiting before the newest are dropped. A
/// program that stops reading must not become the heap's problem.
const QUEUE_MOST: usize = 512;

/// How long a key is held before it repeats, and how long between
/// repeats: Windows' own defaults (SPI_GETKEYBOARDDELAY 1, which is half
/// a second, and SPI_GETKEYBOARDSPEED 31, about thirty a second), as the
/// build machine's Windows 11 answers.
const REPEAT_AFTER_MS: u64 = 500;
const REPEAT_EVERY_MS: u64 = 33;

const CAPS: u8 = 1;
const NUM: u8 = 2;
const SCROLL: u8 = 4;

struct Desk {
    /// Which keys are down, a bit each (`index`).
    down: [u64; 8],
    /// Caps Lock, Num Lock and Scroll Lock, as they are toggled.
    toggles: u8,
    /// The key that repeats while it is held, and when it next does, in
    /// cycles. Only a keyboard that does not repeat by itself.
    repeating: Option<(u16, u64)>,
    x: i32,
    y: i32,
    buttons: u8,
    /// A mouse has reported, so there is a pointer.
    pointer: bool,
    /// The rectangle the pointer is kept in, and whose doing that is.
    clip: Option<([i32; 4], u64)>,
    /// A place a program asked the pointer to be put, not yet taken by
    /// the desktop, which owns the pointer when it runs.
    warp: Option<(i32, i32)>,
    /// The window that has the pointer wherever it is, and its process.
    capture: Option<(usize, u64)>,
    /// The window the pointer's doing was last told to.
    over: Option<(usize, u64)>,
    /// The window in front, and its process.
    front: Option<(usize, u64)>,
    /// The process that asked for the pointer not to be drawn.
    hidden: Option<u64>,
    queues: Vec<(u64, VecDeque<Event>)>,
    /// For each process: events put in its queue, taken out of it, and
    /// left out for want of room; and of those put in, how many were keys
    /// and how many presses of a button. Said when the process ends, since
    /// a browser stopped taking keys and clicks on the laptop and nothing
    /// could say whether they had been sent to it (2026-12-31).
    told: Vec<(u64, [u64; 5])>,
    /// For each process, how many times it has asked and found nothing
    /// waiting: how a check knows a program has come back to its message
    /// loop with nothing left to do. Each its own count, so that two
    /// programs asking by turns - one with a dialog up, and the program
    /// the dialog is - do not each hide the other's.
    idle: Vec<(u64, u64)>,
    /// Characters for the console: the serial line's, and the keyboard's
    /// while no window is in front.
    console: VecDeque<char>,
}

static DESK: Mutex<Desk> = Mutex::new(Desk {
    down: [0; 8],
    toggles: 0,
    repeating: None,
    x: 0,
    y: 0,
    buttons: 0,
    pointer: false,
    clip: None,
    warp: None,
    capture: None,
    over: None,
    front: None,
    hidden: None,
    queues: Vec::new(),
    told: Vec::new(),
    idle: Vec::new(),
    console: VecDeque::new(),
});

/// The last character a key made, whoever it went to, and a count of them
/// above it so that the same one twice is seen as two.
static TYPED: AtomicU64 = AtomicU64::new(0);

/// How many keys have been pressed that make a character, and the last.
/// For a question that is answered whichever window has the keyboard.
pub fn typed() -> (u32, Option<char>) {
    let v = TYPED.load(Ordering::Relaxed);
    ((v >> 32) as u32, char::from_u32(v as u32).filter(|c| *c != '\0'))
}

/// A window's number as an event carries it: plus one, so that zero is
/// no window.
fn tag(window: usize) -> u8 {
    if window < 255 { window as u8 + 1 } else { 0 }
}

fn now_ms() -> u32 {
    (crate::time::cycles() / (crate::time::hz() / 1000).max(1)) as u32
}

/// Where a scan code's bit is: the plain ones first, the 0xE0 ones after
/// them, and Pause where no 0xE0 key is.
fn index(scan: u16) -> usize {
    match scan >> 8 {
        0 => (scan & 0xFF) as usize,
        0xE0 => 0x100 | (scan & 0xFF) as usize,
        _ => 0x145,
    }
}

impl Desk {
    fn is_down(&self, scan: u16) -> bool {
        let i = index(scan);
        self.down[i / 64] & (1 << (i % 64)) != 0
    }

    fn set_down(&mut self, scan: u16, down: bool) {
        let i = index(scan);
        if down {
            self.down[i / 64] |= 1 << (i % 64);
        } else {
            self.down[i / 64] &= !(1 << (i % 64));
        }
    }

    fn queue(&mut self, owner: u64, mut e: Event) {
        e.time = now_ms();
        e.held = self.buttons as u32;
        let at = match self.queues.iter().position(|q| q.0 == owner) {
            Some(i) => i,
            None => {
                self.queues.push((owner, VecDeque::new()));
                self.queues.len() - 1
            }
        };
        let tally = match self.told.iter().position(|t| t.0 == owner) {
            Some(i) => i,
            None => {
                self.told.push((owner, [0; 5]));
                self.told.len() - 1
            }
        };
        self.told[tally].1[3] += (e.kind == KEY) as u64;
        self.told[tally].1[4] += (e.kind == BUTTON && e.flags & UP == 0) as u64;
        let q = &mut self.queues[at].1;
        // A pointer that moved twice before anybody looked moved once,
        // by the sum, to where it is now.
        if e.kind == MOVE {
            if let Some(last) = q.back_mut() {
                if last.kind == MOVE && last.window == e.window && last.flags == e.flags {
                    last.a += e.a;
                    last.b += e.b;
                    last.x = e.x;
                    last.y = e.y;
                    last.time = e.time;
                    return;
                }
            }
        }
        if q.len() < QUEUE_MOST {
            q.push_back(e);
            self.told[tally].1[0] += 1;
        } else {
            self.told[tally].1[2] += 1;
        }
    }
}

// ---- the keyboard --------------------------------------------------------

/// What a key types on the console, by scan code: alone, and with Shift.
/// The US layout, which is the one the console has always had. The
/// keypad types its digits whatever Num Lock says: on a laptop it is the
/// only number row there may be.
const PLAIN: &[u8; 0x54] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 \0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.";
const SHIFTED: &[u8; 0x54] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 \0\0\0\0\0\0\0\0\0\0\0\0\0789-456+1230.";

const LSHIFT: u16 = 0x2A;
const RSHIFT: u16 = 0x36;
const LCTRL: u16 = 0x1D;

/// The keys that are held with others and so never repeat for
/// themselves: Shift, Ctrl, Alt and the Windows keys, and the locks.
fn held_with_others(scan: u16) -> bool {
    matches!(scan, 0x1D | 0x2A | 0x36 | 0x38 | 0x3A | 0x45 | 0x46 | 0xE01D | 0xE038 | 0xE05B | 0xE05C)
}

/// The character a key going down types on the console, if it types one.
fn console_char(d: &Desk, scan: u16) -> Option<char> {
    let at = match scan {
        0xE01C => 0x1C,
        0xE035 => 0x35,
        s if s < 0x54 => s as usize,
        _ => return None,
    };
    let shift = d.is_down(LSHIFT) || d.is_down(RSHIFT);
    let letter = PLAIN[at].is_ascii_lowercase();
    // Caps Lock is Shift for the letters and nothing for the rest.
    let upper = if letter { shift != (d.toggles & CAPS != 0) } else { shift };
    let c = if upper { SHIFTED[at] } else { PLAIN[at] };
    (c != 0).then_some(c as char)
}

/// The key that types a character, and whether Shift or Ctrl is held for
/// it: for a character the kernel was handed instead of a key.
fn key_of(c: char) -> Option<(u16, bool, bool)> {
    let c = match c {
        '\r' => b'\n',
        c if (c as u32) < 0x80 => c as u8,
        _ => return None,
    };
    if c == 0 {
        return None;
    }
    if let Some(at) = PLAIN[..0x3A].iter().position(|&p| p == c) {
        return Some((at as u16, false, false));
    }
    if let Some(at) = SHIFTED[..0x3A].iter().position(|&p| p == c) {
        return Some((at as u16, true, false));
    }
    // Ctrl with a letter is the letter's place in the alphabet.
    if (1..=26).contains(&c) {
        let letter = b'a' + c - 1;
        return PLAIN.iter().position(|&p| p == letter).map(|at| (at as u16, false, true));
    }
    None
}

/// A key went down or came up. `repeats` when the keyboard does not
/// repeat a held key by itself, so the desk does it.
pub fn key(scan: u16, down: bool, repeats: bool) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    let was = d.is_down(scan);
    if !down && !was {
        // Came up without having gone down that anybody saw: a key held
        // across the boot. There is nothing to undo.
        return;
    }
    d.set_down(scan, down);
    if down && !was {
        match scan {
            0x3A => d.toggles ^= CAPS,
            0x45 => d.toggles ^= NUM,
            0x46 => d.toggles ^= SCROLL,
            _ => {}
        }
    }
    if down && !held_with_others(scan) {
        if !was {
            d.repeating = repeats.then(|| {
                (scan, crate::time::cycles() + crate::time::ms(REPEAT_AFTER_MS))
            });
        }
    } else if !down && d.repeating.is_some_and(|r| r.0 == scan) {
        d.repeating = None;
    }
    let typed = if down { console_char(&d, scan) } else { None };
    if let Some(c) = typed {
        let count = ((TYPED.load(Ordering::Relaxed) >> 32) + 1) << 32;
        TYPED.store(count | c as u64, Ordering::Relaxed);
    }
    match d.front {
        Some((window, owner)) => {
            let flags = if !down { UP } else if was { REPEAT } else { 0 };
            d.queue(owner, Event {
                kind: KEY, window: tag(window), flags, a: scan as i32, ..Default::default()
            });
        }
        None => {
            if let Some(c) = typed {
                if d.console.len() < 256 {
                    d.console.push_back(c);
                }
            }
        }
    }
}

/// A character the kernel was handed in place of a key - a check standing
/// in for a keyboard - typed as that key going down and coming up, with
/// Shift or Ctrl around it if the character needs one.
fn type_char(c: char) {
    let front = {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        if d.front.is_none() && d.console.len() < 256 {
            d.console.push_back(c);
        }
        d.front.is_some()
    };
    if !front {
        return;
    }
    let Some((scan, shift, ctrl)) = key_of(c) else { return };
    if ctrl { key(LCTRL, true, false) }
    if shift { key(LSHIFT, true, false) }
    key(scan, true, false);
    key(scan, false, false);
    if shift { key(LSHIFT, false, false) }
    if ctrl { key(LCTRL, false, false) }
}

/// The held key again, if it has been held long enough.
fn repeat() {
    let due = {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        let now = crate::time::cycles();
        match d.repeating {
            Some((scan, at)) if now >= at => {
                // One at a time: a desk nobody pumped for a second does
                // not owe thirty repeats at once.
                let every = crate::time::ms(REPEAT_EVERY_MS);
                let next = if now - at > every { now + every } else { at + every };
                d.repeating = Some((scan, next));
                Some(scan)
            }
            _ => None,
        }
    };
    if let Some(scan) = due {
        // Down while down: `key` says REPEAT and leaves the timer alone.
        key(scan, true, true);
    }
}

// ---- the pointer ---------------------------------------------------------

/// One step of the mouse. On the bare console the pointer's place is the
/// desk's, and moves by the step; the desktop says where it put it.
pub fn pointer(step: Step, at: Option<(i32, i32)>) {
    let (x, y, changed, held, front, capture, show, went) = {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        let was = (d.x, d.y);
        // The panel's size and not the console's: on the desktop the
        // console is a pane, smaller than the glass, and a pointer kept
        // inside the console's size was told to every program as
        // standing on that line wherever it went past it - a browser on
        // the right of the laptop's screen had every press at x 2149.
        let (w, h, _) = crate::screen::panel();
        let (mut x, mut y) = at.unwrap_or((d.x + step.dx, d.y + step.dy));
        x = x.clamp(0, (w as i32 - 1).max(0));
        y = y.clamp(0, (h as i32 - 1).max(0));
        if let Some((r, _)) = d.clip {
            x = x.clamp(r[0], (r[2] - 1).max(r[0]));
            y = y.clamp(r[1], (r[3] - 1).max(r[1]));
        }
        d.x = x;
        d.y = y;
        // A mouse that reports is a pointer to draw; a program putting
        // the pointer somewhere on a machine with no mouse is not.
        if at.is_none() {
            d.pointer = true;
        }
        let changed = d.buttons ^ step.buttons;
        d.buttons = step.buttons;
        let show = d.pointer && d.hidden.is_none_or(|h| d.front.is_none_or(|f| f.1 != h));
        (x, y, changed, step.buttons, d.front, d.capture, show, was != (x, y))
    };
    let desktop = crate::commands::desktop_routes_input();
    if !desktop {
        // Drawn while there is a window to point at: the bare console
        // has no use for an arrow, and its checks read the glass.
        crate::screen::pointer(x, y, show && crate::window::any_shown());
    }
    let target = capture.or_else(|| crate::window::at(x as usize, y as usize));
    // A press on the bare console's own ground gives the console the
    // keys, as a click on a terminal's pane does on the desktop.
    if !desktop && target.is_none() && changed & held != 0 && front.is_some() {
        set_front(None);
    }
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    let front = d.front;
    // The window it was over hears that it has gone.
    if d.over != target {
        if let Some((window, owner)) = d.over.take() {
            d.queue(owner, Event { kind: LEFT, window: tag(window), x, y, ..Default::default() });
        }
        d.over = target;
    }
    let tell = |d: &mut Desk, kind: u8, a: i32, b: i32, flags: u16| {
        let e = Event { kind, a, b, x, y, flags, ..Default::default() };
        let in_front = front.is_some_and(|f| target.is_some_and(|t| t.1 == f.1));
        if let Some((window, owner)) = target {
            d.queue(owner, Event {
                window: tag(window),
                flags: flags | if in_front { IN_FRONT } else { 0 },
                ..e
            });
        }
        if let Some((_, owner)) = front.filter(|_| !in_front) {
            d.queue(owner, Event { window: 0, flags: flags | IN_FRONT, ..e });
        }
    };
    // Moved, or put somewhere by a program: either way it is somewhere
    // new. A mouse that moved with the pointer held at the screen's edge
    // moved too, which is what a program reading the mouse wants to hear.
    if step.dx != 0 || step.dy != 0 || went {
        tell(&mut d, MOVE, step.dx, step.dy, 0);
    }
    for button in 0..5 {
        if changed & (1 << button) != 0 {
            let up = held & (1 << button) == 0;
            tell(&mut d, BUTTON, button, 0, if up { UP } else { 0 });
        }
    }
    if step.wheel != 0 {
        tell(&mut d, WHEEL, step.wheel, 0, 0);
    }
}

/// Where the pointer is to be put, if a program asked: for the desktop,
/// which owns the pointer's place when it runs. Taken once.
pub fn warped() -> Option<(i32, i32)> {
    let _np = crate::thread::NoPreempt::new();
    DESK.lock().warp.take()
}

/// The rectangle the pointer is kept in, if a program in front asked.
pub fn clip() -> Option<[i32; 4]> {
    let _np = crate::thread::NoPreempt::new();
    DESK.lock().clip.map(|c| c.0)
}

/// Whether the pointer is to be drawn: not while the process in front
/// has asked for it hidden.
pub fn pointer_shown() -> bool {
    let _np = crate::thread::NoPreempt::new();
    let d = DESK.lock();
    d.hidden.is_none_or(|h| d.front.is_none_or(|f| f.1 != h))
}

// ---- the front -----------------------------------------------------------

/// Makes a window the one in front, or none. The process that had the
/// front is told it lost it and the one that has it now that it gained
/// it; nothing is said when nothing changes. What confined the pointer or
/// captured it was the old front's to ask, and ends with it.
pub fn set_front(window: Option<(usize, u64)>) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    if d.front == window {
        return;
    }
    let (x, y) = (d.x, d.y);
    if let Some((was, owner)) = d.front.take() {
        d.queue(owner, Event { kind: FRONT, window: tag(was), x, y, ..Default::default() });
        if d.clip.is_some_and(|c| c.1 == owner) && window.is_none_or(|w| w.1 != owner) {
            d.clip = None;
        }
        if d.capture.is_some_and(|c| c.1 == owner) && window.is_none_or(|w| w.1 != owner) {
            d.capture = None;
        }
    }
    d.front = window;
    match window {
        Some((now, owner)) => crate::log_println!("  desk: window {} of program {} is in front", now, owner),
        None => crate::log_println!("  desk: no window is in front; keys go to the console"),
    }
    if let Some((now, owner)) = window {
        d.queue(owner, Event {
            kind: FRONT, window: tag(now), flags: GAINED, x, y, ..Default::default()
        });
    }
}

/// The window in front, and its process.
pub fn front() -> Option<(usize, u64)> {
    let _np = crate::thread::NoPreempt::new();
    DESK.lock().front
}

/// A window has gone from the screen: it is in front no longer and holds
/// the pointer no longer. True when it was the one in front.
pub fn window_gone(window: usize) -> bool {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    if d.capture.is_some_and(|c| c.0 == window) {
        d.capture = None;
    }
    if d.over.is_some_and(|o| o.0 == window) {
        d.over = None;
    }
    if d.front.is_some_and(|f| f.0 == window) {
        let (was, owner) = d.front.take().unwrap();
        let (x, y) = (d.x, d.y);
        d.queue(owner, Event { kind: FRONT, window: tag(was), x, y, ..Default::default() });
        return true;
    }
    false
}

/// A process destroyed a window: what was queued for the process about
/// that window is dropped. Its number will be another window's, which
/// was not pressed and did not lose the front.
pub fn forget(owner: u64, window: usize) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    let gone = tag(window);
    if let Some(q) = d.queues.iter_mut().find(|q| q.0 == owner) {
        q.1.retain(|e| e.window != gone || gone == 0);
    }
}

/// A process has ended: nothing waits for it, and nothing it asked of
/// the pointer holds.
pub fn owner_gone(owner: u64) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    if let Some(at) = d.told.iter().position(|t| t.0 == owner) {
        let (_, [put, taken, left_out, keys, presses]) = d.told.swap_remove(at);
        if put + left_out != 0 {
            crate::log_println!("  desk: program {} was sent {} event(s), {} of them keys and {} presses of a button; it took {}, and {} were left out for want of room",
                owner, put + left_out, keys, presses, taken, left_out);
        }
    }
    d.queues.retain(|q| q.0 != owner);
    d.idle.retain(|i| i.0 != owner);
    if d.clip.is_some_and(|c| c.1 == owner) {
        d.clip = None;
    }
    if d.capture.is_some_and(|c| c.1 == owner) {
        d.capture = None;
    }
    if d.over.is_some_and(|o| o.1 == owner) {
        d.over = None;
    }
    if d.hidden == Some(owner) {
        d.hidden = None;
    }
    if d.front.is_some_and(|f| f.1 == owner) {
        d.front = None;
    }
}

/// Something for a window's process that is not the keyboard's or the
/// pointer's doing: the user asked it to close, or gave its pane a size.
pub fn tell(owner: u64, window: usize, kind: u8, a: i32, b: i32) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    let (x, y) = (d.x, d.y);
    d.queue(owner, Event { kind, window: tag(window), a, b, x, y, ..Default::default() });
}

// ---- reading the devices ---------------------------------------------------

/// Characters put there by the kernel rather than typed.
///
/// For testing the path a program's input travels, which is otherwise
/// only reachable by somebody pressing a key - and a check that needs a
/// person is a check that does not run. With a window in front they are
/// typed as keys, as a keyboard would; with none they are the console's.
static INJECTED: Mutex<VecDeque<char>> = Mutex::new(VecDeque::new());

/// Queues characters as though they had been typed.
pub fn inject(text: &str) {
    let _np = crate::thread::NoPreempt::new();
    let mut q = INJECTED.lock();
    for c in text.chars() {
        q.push_back(c);
    }
}

/// Whether anything injected is waiting, without taking it.
pub fn pending() -> bool {
    let _np = crate::thread::NoPreempt::new();
    !INJECTED.lock().is_empty()
}

/// Takes what every device has to give and puts it where it belongs.
///
/// Called by whoever wants input - a program reading its events, the
/// shell reading a line, the desktop each time round - and by one of
/// them at a time: a second caller finds it busy and goes on with what is
/// already queued.
pub fn pump() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    // The serial line is the console's terminal, whatever is in front.
    while let Some(c) = crate::serial::poll() {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        if d.console.len() < 256 {
            d.console.push_back(c);
        }
    }
    loop {
        let next = {
            let _np = crate::thread::NoPreempt::new();
            INJECTED.lock().pop_front()
        };
        match next {
            Some(c) => type_char(c),
            None => break,
        }
    }
    while let Some((scan, down)) = crate::usb::poll_key() {
        key(scan, down, true);
    }
    // A PS/2 keyboard repeats a held key itself: a make code again.
    while let Some((scan, down)) = crate::i8042::poll_key() {
        key(scan, down, false);
    }
    repeat();
    // The desktop reads the mouse itself: the pointer it draws is its own.
    if !crate::commands::desktop_routes_input() {
        let mut steps = [Step::default(); crate::usb::STEPS_MOST];
        if let Some(n) = crate::usb::poll_steps(&mut steps) {
            for s in &steps[..n] {
                pointer(*s, None);
            }
        }
        let warp = {
            let _np = crate::thread::NoPreempt::new();
            let mut d = DESK.lock();
            let buttons = d.buttons;
            d.warp.take().map(|at| (at, buttons))
        };
        if let Some((at, buttons)) = warp {
            pointer(Step { dx: 0, dy: 0, wheel: 0, buttons }, Some(at));
        }
    }
    BUSY.store(false, Ordering::Release);
}

/// The next character for the console.
pub fn console_key() -> Option<char> {
    let _np = crate::thread::NoPreempt::new();
    DESK.lock().console.pop_front()
}

// ---- what a program asks ----------------------------------------------------

/// The next event for a process, if one waits.
pub fn take(owner: u64) -> Option<Event> {
    if !crate::commands::desktop_routes_input() {
        pump();
    }
    // What the user asked of a window through the desktop comes first.
    if let Some((window, kind, a, b)) = crate::window::asked_of(owner) {
        tell(owner, window, kind, a, b);
    }
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    let next = d.queues.iter_mut().find(|q| q.0 == owner).and_then(|q| q.1.pop_front());
    if next.is_some() {
        if let Some(t) = d.told.iter_mut().find(|t| t.0 == owner) {
            t.1[1] += 1;
        }
    }
    if next.is_none() {
        match d.idle.iter_mut().find(|i| i.0 == owner) {
            Some(i) => i.1 += 1,
            None => d.idle.push((owner, 1)),
        }
    }
    next
}

/// For a check that plays the desk to a program: whether nothing waits
/// for a process, and how many times it has asked and found nothing.
pub fn settled(owner: u64) -> (bool, u64) {
    let _np = crate::thread::NoPreempt::new();
    let d = DESK.lock();
    let empty = d.queues.iter().find(|q| q.0 == owner).is_none_or(|q| q.1.is_empty());
    (empty, d.idle.iter().find(|i| i.0 == owner).map_or(0, |i| i.1))
}

/// A window came onto the bare console's screen or left it: the arrow
/// is drawn while there is one to point at, and is taken off with the
/// last.
pub fn windows_changed() {
    let (x, y, show) = {
        let _np = crate::thread::NoPreempt::new();
        let d = DESK.lock();
        (d.x, d.y, d.pointer && d.hidden.is_none_or(|h| d.front.is_none_or(|f| f.1 != h)))
    };
    if !crate::commands::desktop_routes_input() {
        crate::screen::pointer(x, y, show && crate::window::any_shown());
    }
}

/// Where the pointer is, and whether there is one to see.
pub fn pointer_at() -> (i32, i32, bool) {
    let _np = crate::thread::NoPreempt::new();
    let d = DESK.lock();
    (d.x, d.y, d.pointer)
}

/// The pointer a check moved, put away again on a machine that had none:
/// it is drawn no longer.
pub fn put_pointer_away() {
    let (x, y) = {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        d.pointer = false;
        (d.x, d.y)
    };
    if !crate::commands::desktop_routes_input() {
        crate::screen::pointer(x, y, false);
    }
}

/// The machine's input as it is this instant, for a program that asks
/// rather than waits to be told (`GetAsyncKeyState`, `GetCursorPos`):
/// which keys are down, by scan code; the locks; the buttons; where the
/// pointer is; whether a window of the asking process is in front, and
/// which; the rectangle the pointer is kept in; and whether there is a
/// mouse at all. A hundred and eight bytes, the same in `user32`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Now {
    pub down: [u64; 8],
    pub toggles: u32,
    pub buttons: u32,
    pub x: i32,
    pub y: i32,
    /// The window in front plus one if it is the asking process's, zero
    /// if nothing is in front, all ones if another process's is.
    pub front: u32,
    /// Whether the pointer is kept in `clip`.
    pub clipped: u32,
    pub clip: [i32; 4],
    /// Whether a mouse is attached.
    pub mouse: u32,
}

pub fn now(owner: u64) -> Now {
    if !crate::commands::desktop_routes_input() {
        pump();
    }
    let _np = crate::thread::NoPreempt::new();
    let d = DESK.lock();
    Now {
        down: d.down,
        toggles: d.toggles as u32,
        buttons: d.buttons as u32,
        x: d.x,
        y: d.y,
        front: match d.front {
            Some((w, o)) if o == owner => w as u32 + 1,
            Some(_) => u32::MAX,
            None => 0,
        },
        clipped: d.clip.is_some() as u32,
        clip: d.clip.map_or([0; 4], |c| c.0),
        mouse: (d.pointer || crate::usb::mouse_there()) as u32,
    }
}

/// A process asks for one of its windows to have the pointer wherever it
/// goes, or gives that up.
pub fn capture(owner: u64, window: Option<usize>) {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    match window {
        Some(w) => d.capture = Some((w, owner)),
        None if d.capture.is_some_and(|c| c.1 == owner) => d.capture = None,
        None => {}
    }
}

/// A process asks for the pointer to be somewhere.
pub fn warp(x: i32, y: i32) {
    {
        let _np = crate::thread::NoPreempt::new();
        DESK.lock().warp = Some((x, y));
    }
    if !crate::commands::desktop_routes_input() {
        pump();
    }
}

/// A process asks for the pointer to be kept in a rectangle, or let go.
/// Only the process in front may confine it, as on Windows, where the
/// pointer is let go when another program comes to the front.
pub fn set_clip(owner: u64, rect: Option<[i32; 4]>) -> bool {
    let _np = crate::thread::NoPreempt::new();
    let mut d = DESK.lock();
    match rect {
        Some(r) => {
            if d.front.is_none_or(|f| f.1 != owner) || r[2] <= r[0] || r[3] <= r[1] {
                return false;
            }
            d.clip = Some((r, owner));
            // Inside it from now, not from the next time it moves.
            let (x, y) = (d.x.clamp(r[0], r[2] - 1), d.y.clamp(r[1], r[3] - 1));
            if (x, y) != (d.x, d.y) {
                d.warp = Some((x, y));
            }
        }
        None => d.clip = None,
    }
    true
}

/// A process asks for the pointer not to be drawn while its window is in
/// front, or to be drawn again.
pub fn hide_pointer(owner: u64, hide: bool) {
    let (x, y, there, show) = {
        let _np = crate::thread::NoPreempt::new();
        let mut d = DESK.lock();
        // Said, since a browser's window had no pointer on the laptop and
        // nothing told whether it had asked for that (2026-12-31).
        if hide != (d.hidden == Some(owner)) {
            crate::log_println!("  desk: program {} asked for the pointer {}", owner, if hide { "not to be drawn while it is in front" } else { "to be drawn again" });
        }
        if hide {
            d.hidden = Some(owner);
        } else if d.hidden == Some(owner) {
            d.hidden = None;
        }
        let show = d.hidden.is_none_or(|h| d.front.is_none_or(|f| f.1 != h));
        (d.x, d.y, d.pointer, show)
    };
    if there && !crate::commands::desktop_routes_input() {
        crate::screen::pointer(x, y, show && crate::window::any_shown());
    }
}
