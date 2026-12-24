//! `WSAPoll`: which of a set of sockets can be read or written now, or
//! within a time.
//!
//! The answer comes from the kernel's readiness word for each socket
//! (SYS_SOCKREADY: live, connected, the other end finished, bytes
//! waiting) and the kind of socket this library recorded when it was
//! made, because the same word means different things for a stream, a
//! datagram socket and a listener. Asking is also what moves the
//! network - the kernel pumps the card when readiness is asked for - so
//! a wait here is a loop of asking with a millisecond's sleep between,
//! not a sleep the stack could finish behind.
//!
//! What a socket reports, as Microsoft documents the flags:
//!
//! - A stream socket is readable (POLLRDNORM) when bytes are waiting or
//!   the other end has finished, since `recv` then returns at once - with
//!   data or with the zero that means the end. A finished connection is
//!   also POLLHUP, which the documentation gives for a graceful close as
//!   well as an abortive one. It is writable (POLLWRNORM) while the
//!   connection is up.
//! - A listening socket is readable when a connection has arrived for
//!   `accept`, and never writable.
//! - A datagram socket is readable when a datagram is waiting for its
//!   port, and always writable: there is no connection to wait for.
//! - A handle that is not a live socket of this process is POLLNVAL.
//!
//! POLLERR is never reported: the kernel's word does not tell a reset
//! from a close, and both are already POLLHUP. POLLRDBAND (urgent data)
//! is never reported either, because the kernel's TCP keeps none.

use crate::{call, failed, kind, Kind, SYS_SOCKREADY, WSAEINVAL};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
    fn Sleep(ms: u32);
    fn SleepEx(ms: u32, alertable: i32) -> u32;
}

pub const POLLRDNORM: i16 = 0x0100;
pub const POLLRDBAND: i16 = 0x0200;
pub const POLLWRNORM: i16 = 0x0010;
pub const POLLERR: i16 = 0x0001;
pub const POLLHUP: i16 = 0x0002;
pub const POLLNVAL: i16 = 0x0004;

/// What a caller may ask for. POLLIN and POLLOUT are made of these.
/// POLLPRI (0x0400) is not among them: the documentation says WSAPoll
/// fails when it is set, and so does any flag outside the set the
/// provider supports, POLLWRBAND (0x0020) included. The three error flags are let through
/// and ignored - they are reported whether asked for or not, and a
/// program ported from POSIX often asks for them anyway.
const ASKABLE: i16 = POLLRDNORM | POLLRDBAND | POLLWRNORM | POLLERR | POLLHUP | POLLNVAL;

/// Reported whether asked for or not.
const ALWAYS: i16 = POLLERR | POLLHUP | POLLNVAL;

const WAIT_IO_COMPLETION: u32 = 0xC0;
const WSAEINTR: u32 = 10004;

/// WSAPOLLFD: the socket, what is asked, and what is so. Sixteen bytes
/// on x64, the two shorts after the eight-byte socket and padding after.
#[repr(C)]
pub struct PollFd {
    fd: usize,
    events: i16,
    revents: i16,
}

/// The kernel's readiness word for a socket: bit 63 live, 62 connected,
/// 61 the other end finished, the bytes waiting in the low 32.
pub fn readiness(s: usize) -> u64 {
    unsafe { call(SYS_SOCKREADY, s as u64, 0, 0) }
}

pub fn live(state: u64) -> bool {
    state >> 63 != 0
}

/// What is true of one socket right now, before masking by what was
/// asked.
fn now(s: usize) -> i16 {
    let state = readiness(s);
    if !live(state) {
        return POLLNVAL;
    }
    let connected = state >> 62 & 1 != 0;
    let finished = state >> 61 & 1 != 0;
    let waiting = state & 0xFFFF_FFFF;
    let mut so = 0;
    match kind(s) {
        // The kernel's listener becomes established when somebody
        // arrives, which is the moment `accept` stops waiting.
        Kind::Listening => {
            if connected {
                so |= POLLRDNORM;
            }
        }
        Kind::Datagram => {
            if waiting > 0 {
                so |= POLLRDNORM;
            }
            so |= POLLWRNORM;
        }
        Kind::Stream | Kind::Unknown => {
            if waiting > 0 || finished {
                so |= POLLRDNORM;
            }
            if connected {
                so |= POLLWRNORM;
            }
            if finished {
                so |= POLLHUP;
            }
        }
    }
    so
}

/// A negative socket - INVALID_SOCKET, as a SOCKET is unsigned - is an
/// entry to skip. Microsoft's two pages disagree on what it reports:
/// WSAPoll's says POLLNVAL, WSAPOLLFD's says revents is cleared. This
/// follows the structure's page, which is also what POSIX poll does with
/// a negative descriptor, so a program written for either reads nothing
/// into it.
fn skipped(fd: usize) -> bool {
    (fd as isize) < 0
}

/// `WSAPoll`. Returns how many entries have something to report, 0 if
/// none did before the time ran out, or SOCKET_ERROR.
///
/// A timeout above zero is milliseconds, zero is "look once", and below
/// zero is "until something happens". That last wait is alertable, as
/// the documentation says: an APC queued to the thread runs during it
/// and the call returns SOCKET_ERROR with WSAEINTR, the way a Winsock
/// wait interrupted by an APC does.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAPoll(fds: *mut PollFd, count: u32, timeout: i32) -> i32 {
    // WSAEINVAL covers a null array, a flag the provider does not take,
    // and an array with no valid socket in it at all.
    if fds.is_null() || count == 0 {
        return failed(WSAEINVAL);
    }
    let mut valid = 0;
    for i in 0..count as usize {
        let entry = unsafe { &*fds.add(i) };
        if entry.events & !ASKABLE != 0 {
            return failed(WSAEINVAL);
        }
        if !skipped(entry.fd) && live(readiness(entry.fd)) {
            valid += 1;
        }
    }
    if valid == 0 {
        return failed(WSAEINVAL);
    }

    let began = unsafe { GetTickCount64() };
    loop {
        let mut ready = 0;
        for i in 0..count as usize {
            let entry = unsafe { &mut *fds.add(i) };
            entry.revents = if skipped(entry.fd) {
                0
            } else {
                now(entry.fd) & (entry.events | ALWAYS)
            };
            if entry.revents != 0 {
                ready += 1;
            }
        }
        if ready > 0 || timeout == 0 {
            return ready;
        }
        if timeout > 0 {
            if unsafe { GetTickCount64() } - began >= timeout as u64 {
                return 0;
            }
            unsafe { Sleep(1) };
        } else if unsafe { SleepEx(1, 1) } == WAIT_IO_COMPLETION {
            return failed(WSAEINTR);
        }
    }
}
