//! COM1. The first thing that works and the last thing to break.
//!
//! Everything else in this kernel can be debugged through this port, which
//! is why it is built before anything else. QEMU pipes it straight to the
//! terminal we launched from, so `serial_println!` lands in the same console
//! as the build output.

use core::fmt::{self, Write};
use spin::Mutex;
use uart_16550::SerialPort;

/// 0x3F8 is COM1 on every PC since the original IBM one.
static COM1: Mutex<SerialPort> = Mutex::new(unsafe { SerialPort::new(0x3F8) });

pub fn init() {
    COM1.lock().init();
}

/// As `screen::break_lock`, for the port.
///
/// # Safety
/// Call this only on a path that ends in `halt`.
pub unsafe fn break_lock() {
    unsafe { COM1.force_unlock() };
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    // Held against the scheduler, not against interrupts. A handler
    // that prints while this lock is held still deadlocks; what this
    // stops is the other half of the problem, a *thread* switched out
    // holding it and never scheduled back before someone else prints.
    let _np = crate::thread::NoPreempt::new();
    COM1.lock().write_fmt(args).ok();
}

#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => ($crate::serial::_print(format_args!($($arg)*)));
}

/// Serial only. For the panic handler, which must not reach for the
/// screen — if the screen code is what faulted, writing to it again
/// turns a diagnosable panic into a reset.
#[macro_export]
macro_rules! serial_raw {
    () => ($crate::serial_print!("\n"));
    ($($arg:tt)*) => ($crate::serial_print!("{}\n", format_args!($($arg)*)));
}

/// Into the boot transcript alone - not the screen, not the serial
/// port. For recording what was typed, which both of those already
/// show and only the transcript lacks.
#[macro_export]
macro_rules! serial_note {
    ($($arg:tt)*) => ($crate::serial::note(format_args!("{}\n", format_args!($($arg)*))));
}

/// Screen and serial, formatted once.
///
/// Taking `Arguments` rather than expanding the macro twice: the second
/// expansion re-evaluates its arguments, which moves anything that is not
/// Copy and fails to compile at best.
#[doc(hidden)]
/// Seconds since the machine started, to a tenth, from the clock every
/// core shares.
pub fn uptime_tenths() -> u64 {
    crate::time::cycles() / crate::time::ms(100).max(1)
}

/// The transcript written to BOOT.LOG now, rather than at the end. For
/// the moments after which the machine may not get to the end: a boot
/// that froze with a GUI program on screen left a log that stopped at
/// the checks, with the very part worth reading - what was typed, and
/// what happened - never written.
pub fn save_now(why: &str) {
    let text = log_text();
    if text.is_empty() {
        return;
    }
    match crate::vfs::write("BOOT.LOG", text.as_bytes()) {
        Some(_) => crate::log_println!("  boot log saved ({}): {} bytes", why, text.len()),
        None => crate::log_println!("  boot log could not be saved ({})", why),
    }
}

/// The log written to BOOT.LOG by a machine that is stopping - a panic or
/// a fault in the kernel - if the disk can be had without waiting.
///
/// The laptop froze with the desktop up three times and left a log that
/// ended before the freeze each time: the message saying why went to a
/// console nobody could see, and nothing wrote it down. Once, and only
/// through locks that are free; a failure here costs nothing more.
/// The log to BOOT.LOG now, through free locks only, said by a watchdog
/// rather than a dying core - so it may be said again. Returns whether
/// it was written: a watchdog that cannot wait on a lock a stuck
/// program may hold can at least try again in a moment.
pub fn last_words_now(why: &str) -> bool {
    let text = match LOG.try_lock() {
        Some(held) => held.clone().unwrap_or_default(),
        None => return false,
    };
    match crate::vfs::write_if_free("BOOT.LOG", text.as_bytes()) {
        Some(_) => {
            crate::log_println!("  boot log saved ({}): {} bytes", why, text.len());
            true
        }
        None => {
            crate::log_println!("  boot log could not be saved ({}) - the disk was busy", why);
            false
        }
    }
}

pub fn last_words() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static SAID: AtomicBool = AtomicBool::new(false);
    if SAID.swap(true, Ordering::AcqRel) {
        return;
    }
    let text = match LOG.try_lock() {
        Some(held) => held.clone().unwrap_or_default(),
        None => return,
    };
    match crate::vfs::write_if_free("BOOT.LOG", text.as_bytes()) {
        Some(_) => _print(format_args!("  last words saved to BOOT.LOG ({} bytes)\n", text.len())),
        None => _print(format_args!("  last words could not be saved - the disk was busy\n")),
    }
}

/// When the last line was printed, for marking long gaps.
static LAST_LINE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn _both(args: fmt::Arguments) {
    // A line printed more than half a second after the one before says
    // so in the log: the boot was found to spend twenty-six seconds in
    // one command, and a gap marked where it happens says which step of
    // it without anybody guessing where to put a stopwatch.
    {
        use core::sync::atomic::Ordering;
        let now = crate::time::cycles();
        let was = LAST_LINE.swap(now, Ordering::Relaxed);
        let half = crate::time::ms(500).max(1);
        if was != 0 && now > was && now - was > half {
            let tenths = (now - was) / crate::time::ms(100).max(1);
            log(format_args!("  [{}.{} s gap]\n", tenths / 10, tenths % 10));
        }
    }
    // A section of the checks starting, timed: the boot was found to
    // take two and a half minutes and nothing in the log said where.
    if let Some(text) = args.as_str() {
        if text.starts_with("  ---- ") && !text.starts_with("  ---- verdict") {
            let t = uptime_tenths();
            log(format_args!("  [{}.{} s]\n", t / 10, t % 10));
        }
    }
    // The console layer, composited under every visible window and sent,
    // all of it inside `screen::console` - where the order is one
    // sequence in one place rather than three steps a caller has to get
    // right. It was spelled out here before, and the step that mattered
    // was happening inside `_print` in the wrong order anyway.
    // Routed by the calling thread's terminal binding: the console
    // for almost everything, a session's canvas for a session shell.
    crate::terminal::print(args);
    _print(args);
    log(args);
}

/// The wire and the transcript, not the screen.
///
/// For what a program running in the background says about itself -
/// the libraries it loads, the windows it makes, its own diagnostics.
/// Printed to the screen, those landed in the terminal it was started
/// from after the shell had already given its prompt, and buried it:
/// Sean started PuTTY and found a terminal with no `muninn>` to type at.
pub fn _quiet(args: fmt::Arguments) {
    _print(args);
    log(args);
}

#[macro_export]
macro_rules! log_println {
    () => ($crate::serial::_quiet(format_args!("\n")));
    ($($arg:tt)*) => (
        $crate::serial::_quiet(format_args!("{}\n", format_args!($($arg)*)))
    );
}

/// Into the transcript only, neither to the screen nor the wire.
///
/// For the one thing a log of this machine was missing: what was
/// typed at the prompt. The prompt and the keystrokes go to the screen
/// and, in the emulator, down the serial line - which is why a session
/// under QEMU reads back as a conversation and a session on the laptop
/// reads back as a series of answers to questions nobody wrote down.
///
/// That gap cost something real. A hardware boot ended with
/// `no such command or program: no`, and with no record of the input
/// there was no way to tell what had produced it - so I guessed, and
/// told Sean he had typed it. He had not.
pub fn note(args: fmt::Arguments) {
    log(args);
}

/// Everything the boot said, kept so it can be written to a disk.
///
/// The machine this is for has no serial port, so the only record of a
/// boot has been a photograph of a screen that scrolls - which costs a
/// reboot per question and loses whatever went past. The screen is
/// still the thing you watch. This is the thing you read afterwards.
static LOG: spin::Mutex<Option<alloc::string::String>> = spin::Mutex::new(None);

/// The log is bounded - a boot that has started looping says as much as
/// you let it, and taking the heap down to record that is not a trade
/// worth making - but it keeps both ends. It used to stop at half a
/// megabyte, and a boot running every GPU program passed that before
/// its last ones had said anything: the log ended mid-program and the
/// answers were lost (2026-12-23). Now, past LOG_LIMIT, a stretch of
/// LOG_CUT bytes after the first LOG_HEAD goes, replaced by a line that
/// says how much went: the beginning (memory, paging, the firmware's
/// bring-up) and the latest lines always survive.
const LOG_LIMIT: usize = 1024 * 1024;
const LOG_HEAD: usize = 256 * 1024;
const LOG_CUT: usize = 256 * 1024;

/// Bytes dropped from the middle so far.
static LOG_DROPPED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// What was said before there was a heap to say it into.
///
/// The transcript used to begin at the first line after the heap came
/// up, which left out memory, paging and the framebuffer - and those are
/// where a boot that dies has usually died. Eight kilobytes of plain
/// static is enough for every line of it and needs nothing but itself.
///
/// It is also what made the frozen-console bug hard to see from the log
/// alone: the log began at exactly the line where the screen stopped
/// changing, so the two halves of the evidence never overlapped.
static EARLY: spin::Mutex<([u8; 8192], usize)> = spin::Mutex::new(([0u8; 8192], 0));

/// Begins keeping it in the heap, carrying over what was said before.
pub fn start_log() {
    use core::fmt::Write;
    let mut s = alloc::string::String::with_capacity(32 * 1024);
    {
        let held = EARLY.lock();
        let (buf, len) = &*held;
        let _ = s.write_str(&alloc::string::String::from_utf8_lossy(&buf[..*len]));
    }
    *LOG.lock() = Some(s);
}

fn log(args: fmt::Arguments) {
    use core::fmt::Write;
    // `try_lock`, because this is reached from the fault handler, which
    // arrives by breaking the other output locks and would deadlock on
    // one it did not know to break. A line lost from a dying machine is
    // better than a machine that dies quietly.
    let Some(mut held) = LOG.try_lock() else { return };
    if let Some(s) = held.as_mut() {
        let _ = s.write_fmt(args);
        if s.len() > LOG_LIMIT {
            // From the first line start after LOG_HEAD to the first after
            // LOG_HEAD + LOG_CUT: whole lines only.
            let line_after = |s: &alloc::string::String, at: usize| -> usize {
                s.as_bytes()[at..].iter().position(|&b| b == b'\n').map(|p| at + p + 1).unwrap_or(s.len())
            };
            let from = line_after(s, LOG_HEAD);
            let to = line_after(s, (from + LOG_CUT).min(s.len()));
            if to > from {
                let dropped = LOG_DROPPED.fetch_add(to - from, core::sync::atomic::Ordering::Relaxed) + (to - from);
                let note = alloc::format!(
                    "  [... the log is kept to {} KiB: {} bytes from the middle dropped so far ...]\n",
                    LOG_LIMIT / 1024, dropped);
                s.replace_range(from..to, &note);
            }
        }
        return;
    }
    drop(held);
    // No heap yet. Into the static, which is the only place there is.
    let Some(mut early) = EARLY.try_lock() else { return };
    let _ = Early(&mut early).write_fmt(args);
}

/// Formats into the fixed buffer, stopping when it is full rather than
/// wrapping: the beginning of a boot is the part worth keeping.
struct Early<'a>(&'a mut ([u8; 8192], usize));

impl core::fmt::Write for Early<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let (buf, len) = &mut *self.0;
        let room = buf.len().saturating_sub(*len);
        let take = room.min(s.len());
        buf[*len..*len + take].copy_from_slice(&s.as_bytes()[..take]);
        *len += take;
        Ok(())
    }
}

pub fn log_text() -> alloc::string::String {
    LOG.lock().clone().unwrap_or_default()
}

/// Both outputs.
///
/// These were serial-only until the kernel ran on a laptop, which has no
/// serial port — so every benchmark, every lease, the whole SMP bring-up
/// ran invisibly and the machine reset with nothing on screen to say
/// where. One output that only exists in the emulator is not an output.
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial::_both(format_args!("\n")));
    ($($arg:tt)*) => (
        $crate::serial::_both(format_args!("{}\n", format_args!($($arg)*)))
    );
}

/// A character typed at the serial port, if one is waiting.
///
/// The shell reads the PS/2 keyboard, which does not exist on the
/// laptop and is not where input comes from in a headless emulator
/// either. Reading both means one shell works in both places — and a
/// machine with a real serial port gets a console for free.
pub fn poll() -> Option<char> {
    use x86_64::instructions::port::Port;
    unsafe {
        // Line status register, bit 0: a byte has arrived.
        if Port::<u8>::new(0x3FD).read() & 1 == 0 {
            return None;
        }
        let b = Port::<u8>::new(0x3F8).read();
        match b {
            // Terminals send carriage return for the enter key.
            b'\r' | b'\n' => Some('\n'),
            0x7F | 0x08 => Some('\x08'),
            0x1B => Some('\x1b'),
            0x20..=0x7E => Some(b as char),
            _ => None,
        }
    }
}
