//! `wsock32.dll`: Winsock as it was before Winsock 2, which a program
//! built against the old header still asks for by this name.
//!
//! On Windows it is nearly all forwards to ws2_32.dll, and so it is
//! here (build.rs). Four functions are its own, because the old header
//! numbered the options of the IP level differently from the new one:
//! a program built against it says 7 for the time to live where Winsock
//! 2 says 4. `setsockopt` and `getsockopt` here turn the old numbers
//! into the new and hand the call on; `recv` and `recvfrom` are handed
//! on as they are.
//!
//! The numbers are the two headers', and the turning was checked against
//! Windows: an option set through its wsock32 under the old number reads
//! back through its ws2_32 under the new. What Windows' wsock32 passes
//! to mswsock.dll (`AcceptEx`, `TransmitFile`, the name-service calls) is
//! not here; there is no mswsock.dll to pass it to yet.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

// ws2_32's four, by their numbers in it. Not by their names: this
// library has functions of the same four names, and a function here
// that asked the linker for `setsockopt` was given itself - each of the
// four called itself for ever. The numbers are Winsock's own, the same
// in every ws2_32 there has been.
#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(7)]
    fn ws2_getsockopt(socket: usize, level: i32, option: i32, value: *mut c_void, length: *mut i32) -> i32;
    #[link_ordinal(21)]
    fn ws2_setsockopt(socket: usize, level: i32, option: i32, value: *const c_void, length: i32) -> i32;
    #[link_ordinal(16)]
    fn ws2_recv(socket: usize, into: *mut u8, room: i32, flags: i32) -> i32;
    #[link_ordinal(17)]
    fn ws2_recvfrom(socket: usize, into: *mut u8, room: i32, flags: i32, from: *mut c_void, length: *mut i32) -> i32;
}

const IPPROTO_IP: i32 = 0;

/// An option of the IP level as Winsock 2 numbers it, from Winsock 1.1's
/// number: the multicast five moved up to make room, and the time to
/// live, the type of service and don't-fragment went where they are now.
/// IP_OPTIONS is 1 in both, and a number the old header never had is
/// handed on as it is.
fn renumbered(level: i32, option: i32) -> i32 {
    if level != IPPROTO_IP {
        return option;
    }
    match option {
        2 => 9,  // IP_MULTICAST_IF
        3 => 10, // IP_MULTICAST_TTL
        4 => 11, // IP_MULTICAST_LOOP
        5 => 12, // IP_ADD_MEMBERSHIP
        6 => 13, // IP_DROP_MEMBERSHIP
        7 => 4,  // IP_TTL
        8 => 3,  // IP_TOS
        9 => 14, // IP_DONTFRAGMENT
        other => other,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn getsockopt(socket: usize, level: i32, option: i32, value: *mut c_void, length: *mut i32) -> i32 {
    unsafe { ws2_getsockopt(socket, level, renumbered(level, option), value, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn setsockopt(socket: usize, level: i32, option: i32, value: *const c_void, length: i32) -> i32 {
    unsafe { ws2_setsockopt(socket, level, renumbered(level, option), value, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn recv(socket: usize, into: *mut u8, room: i32, flags: i32) -> i32 {
    unsafe { ws2_recv(socket, into, room, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn recvfrom(
    socket: usize, into: *mut u8, room: i32, flags: i32, from: *mut c_void, length: *mut i32,
) -> i32 {
    unsafe { ws2_recvfrom(socket, into, room, flags, from, length) }
}
