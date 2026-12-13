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

/// Screen and serial, formatted once.
///
/// Taking `Arguments` rather than expanding the macro twice: the second
/// expansion re-evaluates its arguments, which moves anything that is not
/// Copy and fails to compile at best.
#[doc(hidden)]
pub fn _both(args: fmt::Arguments) {
    crate::screen::_print(args);
    _print(args);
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
