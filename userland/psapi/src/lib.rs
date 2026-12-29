//! `psapi.dll`: the process status functions, which since Windows 7 live
//! in kernel32 under a `K32` prefix.
//!
//! On Windows this library is only forwarders: `EnumProcessModules` is
//! kernel32's `K32EnumProcessModules` under its older name, kept so that
//! programs built against psapi.lib still load. Muninn's kernel32 shim is
//! not a PE image and cannot be forwarded to by name, so each function
//! here is a one-line call instead, with the same arguments and the same
//! answer - including the error the kernel32 function sets.
//!
//! `EnumProcessModulesEx` is the one with no kernel32 twin of its own
//! here: its filter chooses between 32-bit and 64-bit modules, and a
//! process on Muninn has only 64-bit ones, so every valid filter lists
//! the same modules `EnumProcessModules` does.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn K32EnumProcessModules(process: Handle, modules: *mut Handle, bytes: u32, needed: *mut u32) -> i32;
    fn K32GetModuleInformation(process: Handle, module: Handle, info: *mut c_void, bytes: u32) -> i32;
    fn K32GetModuleBaseNameA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32;
    fn K32GetModuleBaseNameW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
    fn K32GetModuleFileNameExA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32;
    fn K32GetModuleFileNameExW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
    fn K32GetProcessMemoryInfo(process: Handle, counters: *mut c_void, bytes: u32) -> i32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
/// LIST_MODULES_ALL: LIST_MODULES_32BIT | LIST_MODULES_64BIT. Zero is
/// LIST_MODULES_DEFAULT.
const LIST_MODULES_ALL: u32 = 0x03;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn EnumProcessModules(
    process: Handle, modules: *mut Handle, bytes: u32, needed: *mut u32,
) -> i32 {
    unsafe { K32EnumProcessModules(process, modules, bytes, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn EnumProcessModulesEx(
    process: Handle, modules: *mut Handle, bytes: u32, needed: *mut u32, filter: u32,
) -> i32 {
    if filter > LIST_MODULES_ALL {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    unsafe { K32EnumProcessModules(process, modules, bytes, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetModuleInformation(
    process: Handle, module: Handle, info: *mut c_void, bytes: u32,
) -> i32 {
    unsafe { K32GetModuleInformation(process, module, info, bytes) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetModuleBaseNameA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32 {
    unsafe { K32GetModuleBaseNameA(process, module, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetModuleBaseNameW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32 {
    unsafe { K32GetModuleBaseNameW(process, module, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetModuleFileNameExA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32 {
    unsafe { K32GetModuleFileNameExA(process, module, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetModuleFileNameExW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32 {
    unsafe { K32GetModuleFileNameExW(process, module, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetProcessMemoryInfo(process: Handle, counters: *mut c_void, bytes: u32) -> i32 {
    unsafe { K32GetProcessMemoryInfo(process, counters, bytes) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
