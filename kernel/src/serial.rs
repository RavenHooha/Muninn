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

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    // Interrupts are not enabled yet. Once they are, this needs to be
    // interrupt-free or a handler that prints will deadlock against a
    // print it interrupted.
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
