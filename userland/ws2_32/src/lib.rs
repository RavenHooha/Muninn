//! `ws2_32.dll`: sockets, and there is no network.
//!
//! Every function refuses with WSANOTINITIALISED or the equivalent,
//! because that is what a program sees on a machine where networking is
//! unavailable - and programs handle it, since it is the state before
//! `WSAStartup` has been called and every one of them has that path.
//!
//! The signatures are deliberately all `fn() -> i32`. That is wrong in
//! the sense that none of these take no arguments, and right in the only
//! sense that matters here: on this calling convention the caller cleans
//! up, a function that ignores its arguments and returns an error is
//! safe to call with any of them, and writing thirty accurate prototypes
//! for functions that all do the same nothing would be thirty chances to
//! get a prototype wrong.
//!
//! When there is a network stack this file is deleted rather than
//! extended. It is a placeholder that lets a program start, not the
//! beginning of an implementation.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

/// WSANOTINITIALISED: the library has not been started. True, and the
/// one error every program using sockets knows how to report.
const WSANOTINITIALISED: u32 = 10093;

fn refuse() -> i32 {
    unsafe { SetLastError(WSANOTINITIALISED) };
    -1
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAAddressToStringA() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSACleanup() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSAEnumNetworkEvents() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSAEventSelect() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSAGetLastError() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSAIoctl() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSASetLastError() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSASocketA() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn WSAStartup() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn __WSAFDIsSet() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn accept() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn bind() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn closesocket() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn connect() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn freeaddrinfo() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn getaddrinfo() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn gethostbyaddr() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn gethostname() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn getnameinfo() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn getpeername() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn inet_addr() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn inet_ntoa() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn listen() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn recv() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn recvfrom() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn select() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn sendto() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn setsockopt() -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn shutdown() -> i32 { refuse() }

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}
