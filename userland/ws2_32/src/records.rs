//! What this library keeps about a socket, beside what the kernel does:
//! the event or window it tells of what happens, and the settings that
//! are only ever read back.
//!
//! By the socket's own number, so that a duplicated handle finds the
//! same one, and only for a socket that has something to keep.
//!
//! One lock is over these and over the operations left pending
//! (pending.rs). It is held across system calls that do not wait, never
//! across one that does.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::kernel::*;
use crate::options::KEPT;
use crate::{GetProcessHeap, HeapAlloc, HeapFree, SetEvent};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn Sleep(ms: u32);
}

pub struct Record {
    next: *mut Record,
    pub id: u32,
    /// The handle events are told by, which is the one asked with.
    pub handle: usize,
    /// WSAEventSelect: the kinds wanted, and the event. Or
    /// WSAAsyncSelect: the kinds, and the window and its message.
    pub mask: u32,
    pub event: *mut c_void,
    pub window: usize,
    pub message: u32,
    /// Connected by ConnectEx or accepted by AcceptEx, and the program
    /// has not yet said it is to be used as any other.
    pub without_context: bool,
    pub receive_for: u32,
    pub send_for: u32,
    /// The options of `options.rs`, by their place in its table: whether
    /// set, and to what.
    pub set: u64,
    pub kept: [i32; KEPT],
}

static mut RECORDS: [*mut Record; 64] = [core::ptr::null_mut(); 64];
static LOCK: AtomicU32 = AtomicU32::new(0);
/// Whether any socket has ever had a record: until then nothing need be
/// looked for.
static ANY: AtomicBool = AtomicBool::new(false);

pub struct Held;

pub fn lock() -> Held {
    while LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { Sleep(0) };
    }
    Held
}

impl Drop for Held {
    fn drop(&mut self) {
        LOCK.store(0, Ordering::Release);
    }
}

impl Held {
    fn place(&mut self, id: u32) -> *mut *mut Record {
        unsafe {
            let mut at = (&raw mut RECORDS as *mut *mut Record).add(id as usize % 64);
            while !(*at).is_null() && (**at).id != id {
                at = &raw mut (**at).next;
            }
            at
        }
    }

    pub fn find(&mut self, id: u32) -> Option<&mut Record> {
        unsafe { (*self.place(id)).as_mut() }
    }

    /// A socket's record, made if it has none. None without memory.
    pub fn record(&mut self, id: u32) -> Option<&mut Record> {
        unsafe {
            let at = self.place(id);
            if (*at).is_null() {
                let new = HeapAlloc(GetProcessHeap(), 0, size_of::<Record>()) as *mut Record;
                if new.is_null() {
                    return None;
                }
                new.write(Record {
                    next: core::ptr::null_mut(),
                    id,
                    handle: 0,
                    mask: 0,
                    event: core::ptr::null_mut(),
                    window: 0,
                    message: 0,
                    without_context: false,
                    receive_for: 0,
                    send_for: 0,
                    set: 0,
                    kept: [0; KEPT],
                });
                *at = new;
                ANY.store(true, Ordering::Release);
            }
            (*at).as_mut()
        }
    }

    pub fn forget(&mut self, id: u32) {
        unsafe {
            let at = self.place(id);
            let gone = *at;
            if !gone.is_null() {
                *at = (*gone).next;
                HeapFree(GetProcessHeap(), 0, gone as *mut c_void);
            }
        }
    }
}

/// Reads something of a socket's record; None when it has none.
pub fn read<R>(s: usize, f: impl FnOnce(&Record) -> R) -> Option<R> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let id = news(s, 0, LOOK).ok()?.id;
    lock().find(id).map(|r| f(r))
}

/// Sets a socket's event, or posts to its window, for whatever has
/// happened that it has not been told.
pub fn tell(r: &Record) {
    if r.mask == 0 {
        return;
    }
    if r.window != 0 {
        return crate::events::post_news(r, false);
    }
    if news(by_number(r.id), r.mask, TAKE_UNTOLD).is_ok_and(|n| n.bits != 0) {
        unsafe { SetEvent(r.event) };
    }
}

/// The same after a call of the program's own, which may have made it
/// so: a receive that left something is news of it, and Windows has the
/// event set by the time the receive returns. The error the call is to
/// report is left alone.
pub fn settle(s: usize) {
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    let Ok(n) = news(s, 0, LOOK) else { return };
    if let Some(r) = lock().find(n.id) {
        tell(r);
    }
}
