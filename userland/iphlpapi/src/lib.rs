//! `iphlpapi.dll`: the IP helper - ICMP echo and interface names.
//!
//! Unity imports four functions from here (read off UnityPlayer.dll's
//! import table): `IcmpCreateFile`, `IcmpSendEcho` and `IcmpCloseHandle`
//! behind its `Ping` class, and `if_nametoindex` for IPv6 scope ids.
//!
//! - Muninn's kernel answers pings and can send one itself (the shell's
//!   `ping`), but gives programs no way to: no system call sends an echo
//!   request and its sockets are TCP and UDP only. So `IcmpCreateFile`
//!   returns INVALID_HANDLE_VALUE with ERROR_NOT_SUPPORTED, and Unity's
//!   `Ping` reports failure instead of a made-up round trip time.
//! - `IcmpSendEcho` and `IcmpCloseHandle` are then only ever given a
//!   handle this library did not make: 0 replies / FALSE, with
//!   ERROR_INVALID_HANDLE.
//! - `if_nametoindex` returns 0, its documented answer for a name that
//!   is no interface's. Windows names interfaces by NDIS name
//!   ("ethernet_32768") or GUID; Muninn gives its interfaces neither, so
//!   no name a program could pass names one.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpCreateFile() -> Handle {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    INVALID_HANDLE_VALUE
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpCloseHandle(_handle: Handle) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpSendEcho(
    _handle: Handle, _destination: u32, _data: *const c_void, _size: u16,
    _options: *const c_void, _replies: *mut c_void, _replies_size: u32, _timeout: u32,
) -> u32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn if_nametoindex(_name: *const u8) -> u32 {
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
