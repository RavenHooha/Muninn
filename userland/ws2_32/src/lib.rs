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
/// The one call here that succeeds.
///
/// Everything else refuses, because there is no network. This does not,
/// because it is not a network operation - it is the library saying it
/// is ready to be asked, and a program that cannot even initialise
/// sockets often will not start at all. `busybox ash` is one: it calls
/// this before doing anything, prints `WSAStartup failed` and exits,
/// which means the whole shell was unreachable because a network stack
/// that nothing was going to use could not be set up.
///
/// So this succeeds and every actual socket call still fails. A program
/// that wanted to use the network finds out one call later than it would
/// have, and a program that only wanted to be ready gets to run.
///
/// The arguments are taken properly, unlike the rest of this file,
/// because the second one is written to: a caller reads the version back
/// out of it, and leaving it untouched hands it whatever the stack held.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAStartup(wanted: u16, data: *mut u8) -> i32 {
    unsafe {
        if !data.is_null() {
            // WSADATA: the version agreed, the highest supported, then
            // a description and a status string, both of which stay
            // empty. 408 bytes on 64-bit, zeroed and then filled.
            // Volatile, because a plain byte loop is recognised by the
            // compiler and turned back into the `memset` it was written
            // to avoid - and there is no C runtime here to provide one.
            let mut i = 0;
            while i < 408 {
                data.add(i).write_volatile(0);
                i += 1;
            }
            (data as *mut u16).write_unaligned(wanted);
            (data.add(2) as *mut u16).write_unaligned(wanted);
        }
    }
    0
}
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
