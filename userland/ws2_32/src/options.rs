//! `setsockopt` and `getsockopt`, `ioctlsocket`, and a socket's two
//! names.
//!
//! An option is one of three things here. Some change what the kernel
//! does. Some are a program's wishes about something this stack has only
//! one way of doing - TCP_NODELAY asks for no delay, and there never is
//! any - and are kept, to be read back. And some ask for something that
//! is not done at all, such as belonging to a multicast group: those are
//! refused with WSAENOPROTOOPT, when they are set to anything but off,
//! because a program that was told yes would wait for what never comes.
//! They used to be accepted, every one, and every one read back as 0.
//!
//! Which there are, how large each is, what it is to begin with and what
//! asking for one of the wrong kind of socket's says are what Windows 11
//! answered.

use core::ffi::c_void;

use crate::kernel::*;
use crate::records::{self, lock};
use crate::sockets::{pack, room_for};
use crate::failed;

const SOL_SOCKET: i32 = 0xFFFF;
const IPPROTO_IP: i32 = 0;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_UDP: i32 = 17;
const IPPROTO_IPV6: i32 = 41;

/// The kinds of socket an option is for.
const S: u8 = 1;
const D: u8 = 2;

#[derive(Clone, Copy, PartialEq)]
enum Does {
    /// Nothing but be read back.
    Keep,
    /// The kernel's setting of this number, as it is or in thousands.
    Kernel(u64),
    Seconds(u64),
    /// Not done, so not to be turned on.
    Not,
    /// Read only: setting it is WSAENOPROTOOPT.
    Told,
}
use Does::*;

struct Opt {
    level: i32,
    name: i32,
    kinds: u8,
    /// 1 for a BOOLEAN, 4 for the rest.
    size: u8,
    first: i32,
    does: Does,
}

const fn opt(level: i32, name: i32, kinds: u8, size: u8, first: i32, does: Does) -> Opt {
    Opt { level, name, kinds, size, first, does }
}

const SO_REUSEADDR: i32 = 4;
const SO_EXCLUSIVEADDRUSE: i32 = !4;
const SO_LINGER: i32 = 0x80;
const SO_DONTLINGER: i32 = !0x80;
const SO_SNDTIMEO: i32 = 0x1005;
const SO_RCVTIMEO: i32 = 0x1006;
const SO_ERROR: i32 = 0x1007;
const SO_TYPE: i32 = 0x1008;
const SO_ACCEPTCONN: i32 = 2;
const SO_MAX_MSG_SIZE: i32 = 0x2003;
const SO_CONNECT_TIME: i32 = 0x700C;
const SO_UPDATE_ACCEPT_CONTEXT: i32 = 0x700B;
const SO_UPDATE_CONNECT_CONTEXT: i32 = 0x7010;

const OPTIONS: &[Opt] = &[
    opt(SOL_SOCKET, 1, S | D, 4, 0, Keep), // SO_DEBUG
    opt(SOL_SOCKET, SO_ACCEPTCONN, S, 4, 0, Told),
    opt(SOL_SOCKET, SO_REUSEADDR, S | D, 4, 0, Kernel(2)),
    opt(SOL_SOCKET, SO_EXCLUSIVEADDRUSE, S | D, 4, 0, Kernel(3)),
    opt(SOL_SOCKET, 8, S, 1, 0, Kernel(5)),       // SO_KEEPALIVE
    opt(SOL_SOCKET, 0x10, S | D, 1, 0, Keep),     // SO_DONTROUTE
    opt(SOL_SOCKET, 0x20, D, 4, 0, Kernel(4)),    // SO_BROADCAST
    opt(SOL_SOCKET, SO_LINGER, S, 4, 0, Keep),
    opt(SOL_SOCKET, SO_DONTLINGER, S, 4, 1, Keep),
    opt(SOL_SOCKET, 0x100, S, 4, 0, Keep),        // SO_OOBINLINE
    opt(SOL_SOCKET, 0x1001, S | D, 4, 65_536, Kernel(9)), // SO_SNDBUF
    opt(SOL_SOCKET, 0x1002, S | D, 4, 65_536, Kernel(8)), // SO_RCVBUF
    opt(SOL_SOCKET, SO_SNDTIMEO, S | D, 4, 0, Keep),
    opt(SOL_SOCKET, SO_RCVTIMEO, S | D, 4, 0, Keep),
    opt(SOL_SOCKET, SO_ERROR, S | D, 4, 0, Told),
    opt(SOL_SOCKET, SO_TYPE, S | D, 4, 0, Told),
    opt(SOL_SOCKET, 0x2001, S | D, 4, 0, Told),   // SO_GROUP_ID
    opt(SOL_SOCKET, 0x2002, S | D, 4, 0, Keep),   // SO_GROUP_PRIORITY
    opt(SOL_SOCKET, SO_MAX_MSG_SIZE, S | D, 4, -1, Told),
    opt(SOL_SOCKET, 0x3002, S | D, 4, 0, Not),    // SO_CONDITIONAL_ACCEPT
    opt(SOL_SOCKET, 0x3005, S | D, 4, 0, Keep),   // SO_RANDOMIZE_PORT
    opt(SOL_SOCKET, 0x3006, S, 1, 0, Keep),       // SO_PORT_SCALABILITY
    opt(SOL_SOCKET, 0x3007, S, 1, 0, Keep),       // SO_REUSE_UNICASTPORT
    opt(SOL_SOCKET, 0x7008, S | D, 4, 0, Keep),   // SO_OPENTYPE
    opt(SOL_SOCKET, SO_CONNECT_TIME, S | D, 4, -1, Told),
    opt(IPPROTO_IP, 3, S | D, 4, 0, Keep),        // IP_TOS, which Windows ignores too
    opt(IPPROTO_IP, 4, S | D, 4, 128, Kernel(13)), // IP_TTL
    opt(IPPROTO_IP, 9, D, 4, 0, Keep),            // IP_MULTICAST_IF
    opt(IPPROTO_IP, 10, D, 4, 1, Kernel(14)),     // IP_MULTICAST_TTL
    opt(IPPROTO_IP, 11, D, 4, 1, Keep),           // IP_MULTICAST_LOOP
    opt(IPPROTO_IP, 12, D, 4, 0, Not),            // IP_ADD_MEMBERSHIP
    opt(IPPROTO_IP, 13, D, 4, 0, Not),            // IP_DROP_MEMBERSHIP
    // Nothing is ever sent in fragments, so it is always so.
    opt(IPPROTO_IP, 14, S | D, 4, 1, Keep),       // IP_DONTFRAGMENT
    opt(IPPROTO_IP, 15, D, 4, 0, Not),            // IP_ADD_SOURCE_MEMBERSHIP
    opt(IPPROTO_IP, 19, D, 4, 0, Not),            // IP_PKTINFO
    opt(IPPROTO_IP, 21, D, 4, 0, Not),            // IP_RECVTTL
    opt(IPPROTO_IP, 31, S | D, 4, 0, Not),        // IP_UNICAST_IF
    opt(IPPROTO_IP, 40, D, 4, 0, Not),            // IP_RECVTOS
    opt(IPPROTO_IP, 50, D, 4, 0, Not),            // IP_RECVECN
    opt(IPPROTO_TCP, 1, S, 1, 0, Keep),           // TCP_NODELAY
    opt(IPPROTO_TCP, 2, S, 1, 0, Not),            // TCP_EXPEDITED_1122
    opt(IPPROTO_TCP, 3, S, 4, 7200, Seconds(6)),  // TCP_KEEPIDLE
    opt(IPPROTO_TCP, 5, S, 4, 0, Not),            // TCP_MAXRT
    opt(IPPROTO_TCP, 15, S, 1, 0, Not),           // TCP_FASTOPEN
    opt(IPPROTO_TCP, 16, S, 4, 10, Kernel(15)),   // TCP_KEEPCNT
    opt(IPPROTO_TCP, 17, S, 4, 1, Seconds(7)),    // TCP_KEEPINTVL
    opt(IPPROTO_UDP, 1, D, 1, 0, Keep),           // UDP_NOCHECKSUM, which allows and does not oblige
    opt(IPPROTO_UDP, 2, D, 4, 0, Not),            // UDP_SEND_MSG_SIZE
    opt(IPPROTO_UDP, 3, D, 4, 0, Not),            // UDP_RECV_MAX_COALESCED_SIZE
    opt(IPPROTO_IPV6, 27, S | D, 4, 0, Keep),     // IPV6_V6ONLY
];
pub const KEPT: usize = OPTIONS.len();
const _: () = assert!(KEPT <= 64);

fn place(level: i32, name: i32) -> Option<usize> {
    OPTIONS.iter().position(|o| o.level == level && o.name == name)
}

/// The option asked for, or what asking says.
fn find(state: &State, level: i32, name: i32) -> Result<usize, u32> {
    let kind = if state.stream() { S } else { D };
    match place(level, name) {
        Some(at) if OPTIONS[at].kinds & kind != 0 => Ok(at),
        Some(_) if level != SOL_SOCKET => Err(WSAEINVAL),
        Some(_) => Err(WSAENOPROTOOPT),
        None => Err(match level {
            SOL_SOCKET | IPPROTO_IP => WSAENOPROTOOPT,
            IPPROTO_TCP if kind == S => WSAENOPROTOOPT,
            _ => WSAEINVAL,
        }),
    }
}

/// A socket's setting as it was made, or as it begins.
fn kept(state: &State, at: usize) -> i32 {
    lock().find(state.id()).filter(|r| r.set >> at & 1 != 0).map_or(OPTIONS[at].first, |r| r.kept[at])
}

fn keep(state: &State, at: usize, value: i32) -> Result<(), u32> {
    let mut held = lock();
    let r = held.record(state.id()).ok_or(WSAENOBUFS)?;
    r.set |= 1 << at;
    r.kept[at] = value;
    Ok(())
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn setsockopt(s: usize, level: i32, name: i32, value: *const c_void, length: i32) -> i32 {
    match unsafe { choose(s, level, name, value as *const u8, length) } {
        Ok(()) => 0,
        Err(e) => failed(e),
    }
}

unsafe fn choose(s: usize, level: i32, name: i32, value: *const u8, length: i32) -> Result<(), u32> {
    let state = state(s)?;
    if level == SOL_SOCKET && (name == SO_UPDATE_CONNECT_CONTEXT || name == SO_UPDATE_ACCEPT_CONTEXT) {
        if name == SO_UPDATE_ACCEPT_CONTEXT {
            // The listener it came from.
            if value.is_null() || length < 8 {
                return Err(WSAEFAULT);
            }
            if !is_socket(unsafe { (value as *const usize).read_unaligned() }) {
                return Err(WSAENOTSOCK);
            }
        }
        if !state.is(CONNECTED) {
            return Err(WSAENOTCONN);
        }
        if let Some(r) = lock().find(state.id()) {
            r.without_context = false;
        }
        return Ok(());
    }
    let at = find(&state, level, name)?;
    let o = &OPTIONS[at];
    // A yes or no may be given in one byte whatever it is read in.
    if value.is_null() || length < 1 || name == SO_LINGER && level == SOL_SOCKET && length < 4 {
        return Err(WSAEFAULT);
    }
    let v = unsafe {
        if length >= 4 { (value as *const i32).read_unaligned() } else { value.read() as i32 }
    };
    let off = v == 0;
    match (level, name) {
        // Each is the other's opposite.
        (SOL_SOCKET, SO_REUSEADDR) if !off && kept(&state, place(level, SO_EXCLUSIVEADDRUSE).unwrap_or(0)) != 0 => {
            return Err(WSAEINVAL);
        }
        (SOL_SOCKET, SO_EXCLUSIVEADDRUSE) if !off && kept(&state, place(level, SO_REUSEADDR).unwrap_or(0)) != 0 => {
            return Err(WSAEINVAL);
        }
        (SOL_SOCKET, SO_LINGER) => {
            // LINGER: whether, and for how many seconds.
            let (on, seconds) = (v as u16 != 0, (v as u32 >> 16) as u64);
            set(s, 10, if on { seconds * 1000 + 1 } else { 0 })?;
            keep(&state, place(level, SO_DONTLINGER).unwrap_or(0), !on as i32)?;
        }
        (SOL_SOCKET, SO_DONTLINGER) => {
            if !off {
                set(s, 10, 0)?;
                keep(&state, place(level, SO_LINGER).unwrap_or(0), 0)?;
            }
        }
        (SOL_SOCKET, SO_RCVTIMEO) => lock().record(state.id()).ok_or(WSAENOBUFS)?.receive_for = v as u32,
        (SOL_SOCKET, SO_SNDTIMEO) => lock().record(state.id()).ok_or(WSAENOBUFS)?.send_for = v as u32,
        (IPPROTO_IP, 4 | 10) if !(-1..=255).contains(&v) => return Err(WSAEINVAL),
        // The one interface there is, by its address or by a number.
        (IPPROTO_IP, 9) => {
            let ip = v.to_ne_bytes();
            let ours = (unsafe { call(SYS_NETINFO, 0, 0, 0) } as u32).to_be_bytes();
            if ip[0] != 0 && ip[0] != 127 && ip != ours {
                return Err(WSAEADDRNOTAVAIL);
            }
        }
        _ => {}
    }
    match o.does {
        Told => return Err(WSAENOPROTOOPT),
        Not if !off || matches!((level, name), (IPPROTO_IP, 12 | 13 | 15)) => return Err(WSAENOPROTOOPT),
        Kernel(what) => {
            let v = match (level, name) {
                (IPPROTO_IP, _) if v == -1 => o.first,
                _ => v,
            };
            set(s, what, v as u32 as u64)?;
        }
        Seconds(what) => set(s, what, v as u32 as u64 * 1000)?,
        _ => {}
    }
    keep(&state, at, if o.size == 1 { !off as i32 } else { v })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getsockopt(s: usize, level: i32, name: i32, value: *mut c_void, length: *mut i32) -> i32 {
    match unsafe { read(s, level, name, value as *mut u8, length) } {
        Ok(()) => 0,
        Err(e) => failed(e),
    }
}

unsafe fn read(s: usize, level: i32, name: i32, value: *mut u8, length: *mut i32) -> Result<(), u32> {
    let state = state(s)?;
    let at = find(&state, level, name)?;
    let o = &OPTIONS[at];
    if value.is_null() || length.is_null() || unsafe { length.read_unaligned() } < o.size as i32 {
        return Err(WSAEFAULT);
    }
    let v = match (level, name) {
        (SOL_SOCKET, SO_ACCEPTCONN) => state.is(LISTENING) as i32,
        (SOL_SOCKET, SO_ERROR) => state.failed() as i32,
        (SOL_SOCKET, SO_TYPE) => if state.stream() { 1 } else { 2 },
        // As long as a stream likes; what fits one datagram.
        (SOL_SOCKET, SO_MAX_MSG_SIZE) => if state.stream() { -1 } else { 65_507 },
        (SOL_SOCKET, SO_CONNECT_TIME) if state.0[12] != u32::MAX => (state.0[12] / 1000) as i32,
        _ => kept(&state, at),
    };
    unsafe {
        if o.size == 1 {
            value.write(v as u8);
        } else {
            (value as *mut i32).write_unaligned(v);
        }
        length.write_unaligned(o.size as i32);
    }
    Ok(())
}

/// What `ioctlsocket` and `WSAIoctl` both do.
pub const FIONBIO: u32 = 0x8004_667E;
pub const FIONREAD: u32 = 0x4004_667F;
pub const SIOCATMARK: u32 = 0x4004_7307;

pub fn blocking(s: usize, state: &State, nonblocking: bool) -> Result<(), u32> {
    // One whose events are told is non-blocking for as long as they are.
    if !nonblocking && lock().find(state.id()).is_some_and(|r| r.mask != 0) {
        return Err(WSAEINVAL);
    }
    set(s, SET_NONBLOCKING, nonblocking as u64)
}

/// How much there is to receive. For datagrams that is all of them
/// together, and 1 when those that wait are empty, so that nobody takes
/// them for none.
pub fn waiting(state: &State) -> u32 {
    if state.0[3] == 0 && state.0[4] > 0 && !state.stream() { 1 } else { state.0[3] }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if argument.is_null() {
        return failed(WSAEFAULT);
    }
    let r = match command as u32 {
        FIONBIO => blocking(s, &state, unsafe { argument.read_unaligned() } != 0),
        FIONREAD => {
            unsafe { argument.write_unaligned(waiting(&state)) };
            Ok(())
        }
        // Whether all urgent data has been read: there never is any.
        SIOCATMARK => {
            unsafe { argument.write_unaligned(1) };
            Ok(())
        }
        _ => Err(WSAEOPNOTSUPP),
    };
    match r {
        Ok(()) => 0,
        Err(e) => failed(e),
    }
}

/// This end's address and port. A socket that is bound to every address
/// is 0.0.0.0 until it is connected.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getsockname(s: usize, address: *mut c_void, length: *mut i32) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if address.is_null() || !unsafe { room_for(address, length) } {
        return failed(WSAEFAULT);
    }
    // A connection accepted has a name without having been bound; one
    // accepted by AcceptEx, once the program has said it is to.
    let without = records::read(s, |r| r.without_context) == Some(true);
    if !state.is(BOUND) && (without || !state.is(PEER)) {
        return failed(WSAEINVAL);
    }
    unsafe { pack(address, length, state.local()) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getpeername(s: usize, address: *mut c_void, length: *mut i32) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if address.is_null() || !unsafe { room_for(address, length) } {
        return failed(WSAEFAULT);
    }
    if !state.is(PEER) || records::read(s, |r| r.without_context) == Some(true) {
        return failed(WSAENOTCONN);
    }
    unsafe { pack(address, length, state.peer()) };
    0
}
