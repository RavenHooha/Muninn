//! `select` and `WSAPoll`: which of a set of sockets can be read or
//! written now, or within a time.
//!
//! The answer is how each socket stands in the kernel. Looking also
//! moves the network on, so a wait is a loop of looking with a
//! millisecond's sleep between.
//!
//! What a socket reports to `WSAPoll`:
//!
//! - A stream is readable (POLLRDNORM) when bytes are waiting or the
//!   other end has finished, since `recv` then returns at once - with
//!   data or with the zero that means the end - and writable
//!   (POLLWRNORM) while there is room. One whose other end has finished
//!   is POLLHUP as well, and can still be written to.
//! - A connection that was lost is POLLERR and POLLHUP; so is an attempt
//!   to connect that failed, which is writable besides, as Windows has
//!   it. One not connected yet reports nothing.
//! - A listener is readable when a connection has arrived for `accept`.
//! - A datagram socket is readable when a datagram is waiting, an empty
//!   one too, and always writable.
//! - A handle that is not a socket of this process is POLLNVAL.
//!
//! POLLRDBAND (urgent data) is never reported, because the kernel's TCP
//! keeps none.

use core::ffi::c_void;

use crate::kernel::*;
use crate::{failed, GetProcessHeap, HeapAlloc, HeapFree};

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

/// WSAPOLLFD: the socket, what is asked, and what is so. Sixteen bytes
/// on x64, the two shorts after the eight-byte socket and padding after.
#[repr(C)]
pub struct PollFd {
    fd: usize,
    events: i16,
    revents: i16,
}

/// What is true of one socket right now, before masking by what was
/// asked.
fn now(s: usize) -> i16 {
    let Ok(state) = state(s) else { return POLLNVAL };
    if state.is(LOST) {
        return POLLERR | POLLHUP;
    }
    if state.stream() && !state.is(CONNECTED | LISTENING) {
        return if state.failed() != 0 && !state.is(CONNECTING) { POLLERR | POLLHUP | POLLWRNORM } else { 0 };
    }
    let mut so = 0;
    if state.is(READABLE) {
        so |= POLLRDNORM;
    }
    if state.is(WRITABLE) {
        so |= POLLWRNORM;
    }
    if state.is(FINISHED) {
        so |= POLLHUP;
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
        if !skipped(entry.fd) && is_socket(entry.fd) {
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

// ---- select ---------------------------------------------------------------

/// FD_SET: how many, and then the sockets. Declared with room for 64, and
/// a program may have declared it with more: the count is what says.
#[repr(C)]
pub struct FdSet {
    count: u32,
    first: [usize; 0],
}

unsafe fn listed<'a>(set: *mut FdSet) -> &'a mut [usize] {
    if set.is_null() {
        return &mut [];
    }
    unsafe { core::slice::from_raw_parts_mut((&raw mut (*set).first) as *mut usize, (*set).count as usize) }
}

/// Whether a socket belongs in a set that is given back: 0 those to read
/// from, 1 those to write to, 2 those a connection to somewhere failed
/// on.
fn belongs(s: usize, which: usize) -> Result<bool, u32> {
    let state = state(s)?;
    Ok(match which {
        0 => state.is(READABLE),
        1 => state.is(WRITABLE),
        _ => state.stream() && state.failed() != 0 && !state.is(CONNECTING | CONNECTED | LISTENING | LOST),
    })
}

/// `select`. The sets are cut down to the sockets that are ready, and how
/// many that is, over all three, is the answer: 0 when the time runs out,
/// with every set empty. The first argument means nothing on Windows.
///
/// It used to say that everything asked about was ready.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn select(
    _n: i32, read: *mut FdSet, write: *mut FdSet, except: *mut FdSet, timeout: *const i32,
) -> i32 {
    unsafe {
        let sets = [read, write, except];
        if sets.iter().all(|&s| listed(s).is_empty()) {
            return failed(WSAEINVAL);
        }
        // TIMEVAL: seconds and microseconds. None is for ever.
        let ms = if timeout.is_null() {
            u64::MAX
        } else {
            let (seconds, micros) = (timeout.read_unaligned(), timeout.add(1).read_unaligned());
            if seconds < 0 || micros < 0 {
                return failed(WSAEINVAL);
            }
            seconds as u64 * 1000 + (micros as u64).div_ceil(1000)
        };
        let began = GetTickCount64();
        loop {
            // Each asked once, and the answers written down before any set
            // is touched: a set may only be cut when the call is over.
            let total: usize = sets.iter().map(|&s| listed(s).len()).sum();
            let ready = HeapAlloc(GetProcessHeap(), 0, total) as *mut bool;
            if ready.is_null() {
                return failed(WSAENOBUFS);
            }
            let (mut at, mut found, mut wrong) = (0, 0, None);
            for (which, &set) in sets.iter().enumerate() {
                for &s in listed(set).iter() {
                    let yes = belongs(s, which).unwrap_or_else(|e| {
                        wrong = Some(e);
                        false
                    });
                    ready.add(at).write(yes);
                    found += yes as i32;
                    at += 1;
                }
            }
            let over = found > 0 || GetTickCount64() - began >= ms;
            if over && wrong.is_none() {
                let mut at = 0;
                for &set in &sets {
                    let list = listed(set);
                    let mut n = 0;
                    for i in 0..list.len() {
                        if ready.add(at).read() {
                            list[n] = list[i];
                            n += 1;
                        }
                        at += 1;
                    }
                    if !set.is_null() {
                        (*set).count = n as u32;
                    }
                }
            }
            HeapFree(GetProcessHeap(), 0, ready as *mut c_void);
            if let Some(e) = wrong {
                return failed(e);
            }
            if over {
                return found;
            }
            Sleep(1);
        }
    }
}

/// FD_ISSET, which the headers make a call.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn __WSAFDIsSet(s: usize, set: *mut FdSet) -> i32 {
    unsafe { listed(set) }.contains(&s) as i32
}
