//! `winspool.drv`: the print spooler, with no printers behind it.
//!
//! PuTTY loads it to list printers for its "print to" setting and calls
//! what it found without asking whether it found anything - so a
//! missing library was a call through a null pointer the moment its
//! settings box opened. Here every printer question has the answer a
//! machine with no printers gives: none to list, none to open.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const ERROR_INVALID_PRINTER_NAME: u32 = 1801;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

/// No printers: success, nothing needed, nothing returned.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumPrintersA(
    _flags: u32, _name: *const u8, _level: u32, _into: *mut u8, _room: u32,
    needed: *mut u32, returned: *mut u32,
) -> i32 {
    unsafe {
        if !needed.is_null() {
            needed.write_unaligned(0);
        }
        if !returned.is_null() {
            returned.write_unaligned(0);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumPrintersW(
    flags: u32, name: *const u16, level: u32, into: *mut u8, room: u32,
    needed: *mut u32, returned: *mut u32,
) -> i32 {
    unsafe { EnumPrintersA(flags, name as *const u8, level, into, room, needed, returned) }
}

fn no_printer() -> i32 {
    unsafe { SetLastError(ERROR_INVALID_PRINTER_NAME) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenPrinterA(_name: *const u8, _handle: *mut *mut c_void, _defaults: *const c_void) -> i32 { no_printer() }
#[unsafe(no_mangle)]
pub extern "win64" fn OpenPrinterW(_name: *const u16, _handle: *mut *mut c_void, _defaults: *const c_void) -> i32 { no_printer() }
#[unsafe(no_mangle)]
pub extern "win64" fn ClosePrinter(_handle: *mut c_void) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn StartDocPrinterA(_handle: *mut c_void, _level: u32, _info: *const c_void) -> u32 { no_printer() as u32 }
#[unsafe(no_mangle)]
pub extern "win64" fn StartDocPrinterW(_handle: *mut c_void, _level: u32, _info: *const c_void) -> u32 { no_printer() as u32 }
#[unsafe(no_mangle)]
pub extern "win64" fn EndDocPrinter(_handle: *mut c_void) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn StartPagePrinter(_handle: *mut c_void) -> i32 { no_printer() }
#[unsafe(no_mangle)]
pub extern "win64" fn EndPagePrinter(_handle: *mut c_void) -> i32 { 1 }
#[unsafe(no_mangle)]
pub extern "win64" fn WritePrinter(_handle: *mut c_void, _buf: *const c_void, _len: u32, written: *mut u32) -> i32 {
    unsafe {
        if !written.is_null() {
            written.write_unaligned(0);
        }
    }
    no_printer()
}
#[unsafe(no_mangle)]
pub extern "win64" fn GetDefaultPrinterA(_into: *mut u8, room: *mut u32) -> i32 {
    unsafe {
        if !room.is_null() {
            room.write_unaligned(0);
        }
    }
    no_printer()
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
