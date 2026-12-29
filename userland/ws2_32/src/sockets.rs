//! The socket calls of Winsock 1.1, each one or two of the kernel's.

use core::ffi::c_void;

use crate::kernel::*;
use crate::records::{self, lock, settle};
use crate::{events, failed, muninn_iocp_forget, pending, say, INVALID_SOCKET};

/// `sockaddr_in`, which is what every one of these takes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SockAddrIn {
    family: u16,
    /// Network order, which is why nothing here looks at it directly.
    port: u16,
    address: [u8; 4],
    zero: [u8; 8],
}

impl SockAddrIn {
    pub const fn to(address: [u8; 4], port: u16) -> SockAddrIn {
        SockAddrIn { family: 2, port: port.to_be(), address, zero: [0; 8] }
    }
}

pub const NAME: i32 = size_of::<SockAddrIn>() as i32;

/// Reads one: WSAEFAULT for one that is missing or too short, and
/// WSAEAFNOSUPPORT for one that is not IPv4.
pub unsafe fn unpack(at: *const c_void, length: i32) -> Result<([u8; 4], u16), u32> {
    if at.is_null() || length < NAME {
        return Err(WSAEFAULT);
    }
    let a = unsafe { (at as *const SockAddrIn).read_unaligned() };
    if a.family != 2 {
        return Err(WSAEAFNOSUPPORT);
    }
    Ok((a.address, u16::from_be(a.port)))
}

/// Whether there is room for one, before anything is done that would
/// have to be undone. A null address wants none.
pub unsafe fn room_for(at: *mut c_void, length: *mut i32) -> bool {
    at.is_null() || !length.is_null() && unsafe { length.read_unaligned() } >= NAME
}

pub unsafe fn pack(at: *mut c_void, length: *mut i32, who: ([u8; 4], u16)) {
    if at.is_null() {
        return;
    }
    unsafe {
        (at as *mut SockAddrIn).write_unaligned(SockAddrIn::to(who.0, who.1));
        if !length.is_null() {
            length.write_unaligned(NAME);
        }
    }
}

pub fn done(r: Result<u64, u32>) -> i32 {
    match r {
        Ok(n) => n as i32,
        Err(e) => failed(e),
    }
}

/// The time SO_RCVTIMEO or SO_SNDTIMEO gives, 0 for none.
pub fn receive_for(s: usize) -> u64 {
    records::read(s, |r| r.receive_for).unwrap_or(0) as u64
}

pub fn send_for(s: usize) -> u64 {
    records::read(s, |r| r.send_for).unwrap_or(0) as u64
}

const WSA_FLAG_NO_HANDLE_INHERIT: u32 = 0x80;
const AF_UNSPEC: i32 = 0;
const AF_INET: i32 = 2;

#[unsafe(no_mangle)]
pub extern "win64" fn socket(family: i32, kind: i32, protocol: i32) -> usize {
    made(family, kind, protocol, true)
}

/// The kernel's `SYS_HANDLE` 2: a mask above the flags, and `INHERIT`.
fn mark(handle: u64) {
    unsafe { call(SYS_HANDLE, 2, handle, 1 << 32 | 1) };
}

/// One that a child started with handles inherited has as well, or does
/// not.
fn made(family: i32, kind: i32, protocol: i32, inherit: bool) -> usize {
    const WSAESOCKTNOSUPPORT: u32 = 10044;
    const WSAEPROTONOSUPPORT: u32 = 10043;
    let refuse = |code| {
        failed(code);
        INVALID_SOCKET
    };
    if family != AF_INET && family != AF_UNSPEC {
        return refuse(WSAEAFNOSUPPORT);
    }
    let stream = match kind {
        1 => 1u64,
        2 => 0u64,
        _ => return refuse(WSAESOCKTNOSUPPORT),
    };
    if protocol != 0 && protocol != if stream == 1 { 6 } else { 17 } {
        return refuse(WSAEPROTONOSUPPORT);
    }
    match try_call(SYS_SOCKET, [stream, 0, 0, 0, 0, 0]) {
        Ok(handle) => {
            if inherit {
                mark(handle);
            }
            handle as usize
        }
        // A program kept off the network is told there is none.
        Err(WSAEFAULT) => refuse(WSAENETDOWN),
        Err(e) => refuse(e),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSASocketA(
    family: i32, kind: i32, protocol: i32, _info: *mut c_void, _group: u32, flags: u32,
) -> usize {
    made(family, kind, protocol, flags & WSA_FLAG_NO_HANDLE_INHERIT == 0)
}

/// Every socket can be used overlapped, asked for or not, as one made by
/// `socket` can on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn WSASocketW(
    family: i32, kind: i32, protocol: i32, _info: *mut c_void, _group: u32, flags: u32,
) -> usize {
    made(family, kind, protocol, flags & WSA_FLAG_NO_HANDLE_INHERIT == 0)
}

/// Waits for the connection, or on a non-blocking socket starts it and
/// says WSAEWOULDBLOCK: how it came out is told by FD_CONNECT, `select`
/// and SO_ERROR.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn connect(s: usize, name: *const c_void, length: i32) -> i32 {
    let (ip, port) = match unsafe { unpack(name, length) } {
        Ok(to) => to,
        Err(e) => return failed(if is_socket(s) { e } else { WSAENOTSOCK }),
    };
    say(&[b"connect to ", b".", b".", b".", b" port "],
        &[ip[0] as u64, ip[1] as u64, ip[2] as u64, ip[3] as u64, port as u64]);
    let r = try_call(SYS_CONNECT, [s as u64, u32::from_be_bytes(ip) as u64, port as u64, 0, 0, 0]);
    settle(s);
    done(r)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn bind(s: usize, name: *const c_void, length: i32) -> i32 {
    match unsafe { unpack(name, length) } {
        Ok((ip, port)) => done(try_call(SYS_BIND, [s as u64, port as u64, u32::from_be_bytes(ip) as u64, 0, 0, 0])),
        Err(e) => failed(if is_socket(s) { e } else { WSAENOTSOCK }),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn listen(s: usize, backlog: i32) -> i32 {
    done(try_call(SYS_LISTEN, [s as u64, backlog as u32 as u64, 0, 0, 0, 0]))
}

/// The new socket has the listening one's properties, as on Windows:
/// whether it blocks, and what it tells of what happens.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn accept(s: usize, address: *mut c_void, length: *mut i32) -> usize {
    if !unsafe { room_for(address, length) } {
        failed(if is_socket(s) { WSAEFAULT } else { WSAENOTSOCK });
        return INVALID_SOCKET;
    }
    let r = try_call(SYS_ACCEPT, [s as u64, 0, 0, 0, 0, 0]);
    settle(s);
    match r {
        Ok(handle) => {
            let handle = handle as usize;
            events::inherit(s, handle);
            // And whether a child has it. Windows goes by what the
            // listener was made with, and this by what it is marked now.
            if unsafe { call(SYS_HANDLE, 1, s as u64, 0) } == 1 {
                mark(handle as u64);
            }
            if let (false, Ok(state)) = (address.is_null(), state(handle)) {
                unsafe { pack(address, length, state.peer()) };
            }
            handle
        }
        Err(e) => {
            failed(e);
            INVALID_SOCKET
        }
    }
}

const MSG_OOB: i32 = 1;
const MSG_PEEK: i32 = 2;
const MSG_WAITALL: i32 = 8;

#[unsafe(no_mangle)]
pub extern "win64" fn send(s: usize, buffer: *const u8, length: i32, flags: i32) -> i32 {
    if length < 0 || buffer.is_null() && length > 0 {
        return failed(WSAEFAULT);
    }
    if flags & MSG_OOB != 0 {
        return failed(WSAEOPNOTSUPP);
    }
    if let Some(r) = unsafe { pending::send_behind(s, buffer, length as usize) } {
        return done(r);
    }
    let r = try_call(SYS_SEND, [s as u64, buffer as u64, length as u64, 0, send_for(s), 0]);
    settle(s);
    done(r)
}

/// `recv` and `recvfrom`. A datagram longer than the buffer fills it and
/// is WSAEMSGSIZE, the rest of it lost.
unsafe fn receive(
    s: usize, buffer: *mut u8, length: i32, flags: i32, from: *mut c_void, from_length: *mut i32,
) -> Result<u64, u32> {
    if length < 0 || buffer.is_null() && length > 0 {
        return Err(WSAEFAULT);
    }
    let state = state(s)?;
    if flags & MSG_OOB != 0 {
        return Err(WSAEOPNOTSUPP);
    }
    let how = if flags & MSG_PEEK != 0 { LEAVE } else { 0 };
    let ms = receive_for(s);
    if !state.stream() {
        if !unsafe { room_for(from, from_length) } {
            return Err(WSAEFAULT);
        }
        let mut who = [0u8; 8];
        let whole = try_call(SYS_RECVFROM, [s as u64, buffer as u64, length as u64, how, &raw mut who as u64, ms])?;
        unsafe { pack(from, from_length, sender(&who)) };
        return if whole > length as u64 { Err(WSAEMSGSIZE) } else { Ok(whole) };
    }
    let all = flags & MSG_WAITALL != 0;
    if all && (state.is(NONBLOCKING) || how != 0) {
        return Err(WSAEOPNOTSUPP);
    }
    let mut have = 0;
    loop {
        let at = buffer.wrapping_add(have) as u64;
        match try_call(SYS_RECV, [s as u64, at, length as u64 - have as u64, how, ms, 0]) {
            Ok(n) => {
                have += n as usize;
                if !all || n == 0 || have as i32 >= length {
                    return Ok(have as u64);
                }
            }
            Err(_) if have > 0 => return Ok(have as u64),
            Err(e) => return Err(e),
        }
    }
}

/// A datagram's sender, as the kernel gives it: the port low byte first.
pub fn sender(who: &[u8; 8]) -> ([u8; 4], u16) {
    ([who[0], who[1], who[2], who[3]], u16::from_le_bytes([who[4], who[5]]))
}

#[unsafe(no_mangle)]
pub extern "win64" fn recv(s: usize, buffer: *mut u8, length: i32, flags: i32) -> i32 {
    let r = unsafe { receive(s, buffer, length, flags, core::ptr::null_mut(), core::ptr::null_mut()) };
    settle(s);
    done(r)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn recvfrom(
    s: usize, buffer: *mut u8, length: i32, flags: i32, from: *mut c_void, from_length: *mut i32,
) -> i32 {
    let r = unsafe { receive(s, buffer, length, flags, from, from_length) };
    settle(s);
    done(r)
}

/// A datagram to the address given, for this one only; with none, to
/// where the socket is connected. A stream has one place to send to, and
/// ignores the address.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn sendto(
    s: usize, buffer: *const u8, length: i32, flags: i32, to: *const c_void, to_length: i32,
) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if state.stream() || to.is_null() {
        return send(s, buffer, length, flags);
    }
    if length < 0 || buffer.is_null() && length > 0 {
        return failed(WSAEFAULT);
    }
    let to = match unsafe { unpack(to, to_length) } {
        Ok(to) => to,
        Err(e) => return failed(e),
    };
    done(send_datagram(s, buffer, length as usize, Some(to)))
}

pub fn send_datagram(s: usize, from: *const u8, length: usize, to: Option<([u8; 4], u16)>) -> Result<u64, u32> {
    let (ip, port) = to.map_or(([0; 4], 0), |(ip, port)| (ip, port as u64 | 1 << 16));
    try_call(SYS_SENDTO, [s as u64, from as u64, length as u64, u32::from_be_bytes(ip) as u64, port, 0])
}

#[unsafe(no_mangle)]
pub extern "win64" fn closesocket(s: usize) -> i32 {
    let id = match state(s) {
        Ok(state) => state.id(),
        Err(e) => return failed(e),
    };
    // What was still to be done on it never will be, and whoever waits
    // for that is told so first (pending.rs).
    pending::abort(s);
    // One handle on the socket. A duplicate (kernel32's DuplicateHandle)
    // is another handle on the same socket and keeps it open; what is
    // kept here is the socket's, and goes only with the socket.
    let answer = unsafe { call(SYS_SHUT, s as u64, 0, 0) };
    if answer == REFUSED {
        return failed(WSAENOTSOCK);
    }
    if answer == 0 {
        pending::gone(id);
        lock().forget(id);
    }
    // This number will be another handle's; its association with a
    // completion port, if it had one, ends here (kernel32's iocp.rs).
    unsafe { muninn_iocp_forget(s as *mut c_void) };
    0
}

/// Ends receiving (0), sending (1) or both (2). Ending sending is one
/// half: the other end hears that there will be no more once it has all
/// that was sent, and can go on sending itself.
#[unsafe(no_mangle)]
pub extern "win64" fn shutdown(s: usize, how: i32) -> i32 {
    if !(0..=2).contains(&how) {
        return failed(if is_socket(s) { WSAEINVAL } else { WSAENOTSOCK });
    }
    if records::read(s, |r| r.without_context) == Some(true) {
        return failed(WSAENOTCONN);
    }
    done(pending::end(s, how as u64 + 1).map(|_| 0))
}
