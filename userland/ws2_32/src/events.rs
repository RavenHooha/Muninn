//! `WSAEventSelect`, `WSAEnumNetworkEvents` and `WSAAsyncSelect`: being
//! told of what happens to a socket, by an event or by a message to a
//! window.
//!
//! What happened is written down by the kernel, as it happens, whether
//! or not anybody has asked (kernel/src/socket.rs, its "news"; the bits
//! are Winsock's). Microsoft describes the rules as functions that
//! "re-enable" an event: FD_READ is not said again until the program has
//! called `recv`. What Windows 11 does is a little more than that, and
//! this does the same (userland/socktest, events.rs): each arrival is
//! written down, a receive that leaves something behind writes it down
//! again, one that leaves nothing strikes it out, and asking
//! (`WSAEnumNetworkEvents`) takes what is written.
//!
//! The event is set, or the message posted, by this library's thread
//! (pending.rs), which waits in the kernel for news of the sockets it
//! watches, and by the calls that themselves make news (records.rs,
//! `settle`).

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::kernel::*;
use crate::pending;
use crate::records::{lock, tell, Record};
use crate::{failed, say, GetModuleHandleW, GetProcAddress, ResetEvent, SetEvent};

const FD_READ: u32 = 1;
const FD_WRITE: u32 = 2;
const FD_ACCEPT: u32 = 8;
const FD_CONNECT: u32 = 16;
const FD_CLOSE: u32 = 32;
/// FD_OOB, FD_QOS and the rest can be asked for and never happen: there
/// is no urgent data here, no quality of service and no changing routes.
const FD_ALL: u32 = 0x3FF;

/// WSANETWORKEVENTS.
#[repr(C)]
pub struct NetworkEvents {
    bits: u32,
    errors: [u32; 10],
}

/// What the two ways of being told share: both make the socket
/// non-blocking, each puts an end to the other, and neither forgets what
/// has been written down.
fn choose(s: usize, mask: u32, how: impl FnOnce(&mut Record)) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    let mut held = lock();
    if mask == 0 && held.find(state.id()).is_none() {
        return 0;
    }
    if mask != 0 && !pending::worker() {
        return failed(WSAENOBUFS);
    }
    let Some(r) = held.record(state.id()) else { return failed(WSAENOBUFS) };
    (r.mask, r.event, r.window, r.message, r.handle) = (mask & FD_ALL, core::ptr::null_mut(), 0, 0, s);
    if mask != 0 {
        how(r);
        let _ = set(s, SET_NONBLOCKING, 1);
        let _ = set(s, SET_WATCHED, 1);
        // What is written down and was never asked for is said now, told
        // or not.
        if r.window != 0 {
            post_news(r, true);
        } else {
            if news(s, r.mask, LOOK).is_ok_and(|n| n.bits != 0) {
                unsafe { SetEvent(r.event) };
            }
            let _ = news(s, r.mask, TAKE_UNTOLD);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAEventSelect(s: usize, event: *mut c_void, mask: i32) -> i32 {
    if event.is_null() && mask != 0 {
        return failed(if is_socket(s) { WSAEINVAL } else { WSAENOTSOCK });
    }
    choose(s, mask as u32, |r| r.event = event)
}

/// What has happened since it was last asked, of the kinds the socket's
/// event is for, with an error for each. The event is unset first, so
/// that whatever happens from here on sets it again.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAEnumNetworkEvents(s: usize, event: *mut c_void, out: *mut NetworkEvents) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if out.is_null() {
        return failed(WSAEINVAL);
    }
    let mut held = lock();
    // Whatever is about to be taken has set the event, even if the
    // thread whose work that is has not come round to it.
    let mask = held.find(state.id()).map_or(0, |r| {
        tell(r);
        r.mask
    });
    if !event.is_null() {
        unsafe { ResetEvent(event) };
    }
    let n = match news(s, mask, TAKE) {
        Ok(n) => n,
        Err(e) => return failed(e),
    };
    let mut errors = [0; 10];
    errors[4] = n.connect;
    errors[5] = n.close;
    unsafe { out.write(NetworkEvents { bits: n.bits, errors }) };
    0
}

/// A socket accepted from a listener that has an event or a window has
/// the same.
pub fn inherit(from: usize, to: usize) {
    let (Ok(a), Ok(b)) = (news(from, 0, LOOK), news(to, 0, LOOK)) else { return };
    let mut held = lock();
    let Some((mask, event, window, message)) =
        held.find(a.id).filter(|r| r.mask != 0).map(|r| (r.mask, r.event, r.window, r.message))
    else {
        return;
    };
    let Some(r) = held.record(b.id) else { return };
    (r.mask, r.event, r.window, r.message, r.handle) = (mask, event, window, message, to);
    let _ = set(to, SET_WATCHED, 1);
    tell(r);
}

// ---- windows ------------------------------------------------------------

type Post = unsafe extern "system" fn(usize, u32, usize, isize) -> i32;

/// user32's PostMessageW, found when it is first wanted: a program with a
/// window has user32, and one without need not be given it.
fn post() -> Option<Post> {
    static FOUND: AtomicUsize = AtomicUsize::new(0);
    let mut at = FOUND.load(Ordering::Acquire);
    if at == 0 {
        let name = b"user32.dll\0".map(|c| c as u16);
        at = unsafe {
            let user32 = GetModuleHandleW(name.as_ptr());
            if user32.is_null() { 0 } else { GetProcAddress(user32, c"PostMessageW".as_ptr().cast()) as usize }
        };
        FOUND.store(at, Ordering::Release);
    }
    (at != 0).then(|| unsafe { core::mem::transmute::<usize, Post>(at) })
}

/// Posts a socket's window a message for each thing that has happened -
/// that it has not been told, or `all` - with the socket in one word and
/// in the other the kind, and its error above it.
pub fn post_news(r: &Record, all: bool) {
    let Some(post) = post() else { return };
    let s = by_number(r.id);
    // Connected before anything that comes of it, and the end after
    // everything.
    for bit in [FD_CONNECT, FD_ACCEPT, FD_WRITE, FD_READ, FD_CLOSE] {
        let how = if all { LOOK } else { LOOK_UNTOLD };
        let Some(new) = news(s, r.mask & bit, how).ok().filter(|n| n.bits != 0) else { continue };
        let _ = news(s, bit, TAKE_UNTOLD);
        let error = new.connect | new.close;
        unsafe { post(r.window, r.message, r.handle, (error << 16 | bit) as isize) };
    }
}

/// Being told by messages, which is how PuTTY's window learns that a
/// socket is readable.
#[unsafe(no_mangle)]
pub extern "win64" fn WSAAsyncSelect(s: usize, window: *mut c_void, message: u32, mask: i32) -> i32 {
    say(&[b"socket ", b" tells window ", b" message ", b" events "],
        &[s as u64 & 0xFFFF, window as u64 & 0xFFFF, message as u64, mask as u64]);
    if mask != 0 && (window.is_null() || post().is_none()) {
        return failed(if is_socket(s) { WSAEINVAL } else { WSAENOTSOCK });
    }
    choose(s, mask as u32, |r| (r.window, r.message) = (window as usize, message))
}
