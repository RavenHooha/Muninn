//! Overlapped receives with nothing to receive yet.
//!
//! A receive that finds nothing is written down here and the call that
//! made it returns WSA_IO_PENDING. A thread of this library's own looks
//! at what is written down once a millisecond, oldest first for each
//! socket, and finishes what can be finished: the data into the
//! program's buffers, the sender into its address, and the completion
//! indicated (scatter.rs, `complete`) as if the call had only now
//! returned. The thread is made by the first receive that has to wait
//! and sleeps while there are none; a program that never makes an
//! overlapped receive never has it.
//!
//! Looking rather than being told, because the kernel tells nobody when
//! a packet comes - `WSAPoll` waits the same way (poll.rs) - and
//! because asking is also what moves the network.
//!
//! The array of buffers is copied, as Winsock promises: a program may
//! make it on the stack of a function that has returned by the time the
//! receive finishes. The buffers themselves, the OVERLAPPED and the
//! sender's address are the program's and must stay until then, which
//! Winsock promises nothing about either.
//!
//! `closesocket` finishes what the socket still has with
//! WSA_OPERATION_ABORTED, before the socket goes: every receive that was
//! left pending is completed exactly once, and a program that frees its
//! buffer on completion frees every one.
//!
//! Not done: `CancelIo` and `CancelIoEx` do not reach here (kernel32
//! still answers that nothing is ever in flight), and a thread that
//! exits does not take its receives with it.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::scatter::{
    complete, CompletionRoutine, Overlapped, Progress, Receive, STATUS_PENDING, WSAECONNRESET, WSAENOTCONN,
    WSA_OPERATION_ABORTED,
};
use crate::{
    CloseHandle, CreateEventW, GetProcessHeap, HeapAlloc, HeapFree, ResetEvent, SetEvent,
    WaitForMultipleObjectsEx, WsaBuf, WSAENOTSOCK,
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn Sleep(ms: u32);
    fn CreateThread(
        security: *mut c_void, stack: usize, routine: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void, flags: u32, id: *mut u32,
    ) -> *mut c_void;
    fn DuplicateHandle(
        from: *mut c_void, handle: *mut c_void, to: *mut c_void, made: *mut *mut c_void, access: u32,
        inherit: i32, options: u32,
    ) -> i32;
}

const WSAENOBUFS: u32 = 10055;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const THIS_PROCESS: *mut c_void = -1isize as *mut c_void;
const THIS_THREAD: *mut c_void = -2isize as *mut c_void;

/// One receive, in one block of the process heap with its copy of the
/// buffer array after it.
struct Entry {
    next: *mut Entry,
    work: Receive,
    overlapped: *mut Overlapped,
    routine: Option<CompletionRoutine>,
    /// A handle on the thread that asked, when it asked for a completion
    /// routine: that is the thread the routine runs on. Null otherwise.
    thread: *mut c_void,
}

static LOCK: AtomicU32 = AtomicU32::new(0);
static mut FIRST: *mut Entry = core::ptr::null_mut();
/// Set when there is something to look at; made with the thread.
static SOMETHING: AtomicUsize = AtomicUsize::new(0);

/// Held across a look at the kernel and a completion, never across a
/// wait: what is taken off the list is completed before anyone else can
/// see the list without it. `closesocket` depends on that - once it has
/// the lock, a receive either is on the list or is completely finished.
struct Held;

fn lock() -> Held {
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

/// Starts an overlapped receive: finished now if it can be, otherwise
/// written down, which is `Progress::NotYet`. Only the second fills in
/// the OVERLAPPED; the first leaves the completion to the caller. Err is
/// a receive that could not be written down.
pub unsafe fn start(
    mut work: Receive, overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> Result<Progress, u32> {
    let _held = lock();
    unsafe {
        // Behind the ones already waiting on this socket, or it would
        // take what is theirs.
        let mut last = &raw mut FIRST;
        let mut behind = false;
        while !(*last).is_null() {
            behind |= (**last).work.s & 0xFF == work.s & 0xFF;
            last = &raw mut (**last).next;
        }
        if !behind {
            match work.attempt() {
                Progress::NotYet => {}
                finished => return Ok(finished),
            }
        }

        if !worker() {
            return Err(WSAENOBUFS);
        }
        let array = work.count as usize * size_of::<WsaBuf>();
        let entry = HeapAlloc(GetProcessHeap(), 0, size_of::<Entry>() + array) as *mut Entry;
        if entry.is_null() {
            return Err(WSAENOBUFS);
        }
        let copy = entry.add(1) as *mut WsaBuf;
        for i in 0..work.count as usize {
            copy.add(i).write(work.buffers.add(i).read());
        }
        work.buffers = copy;
        let mut thread = core::ptr::null_mut();
        if routine.is_some()
            && DuplicateHandle(THIS_PROCESS, THIS_THREAD, THIS_PROCESS, &mut thread, 0, 0, DUPLICATE_SAME_ACCESS) == 0
        {
            HeapFree(GetProcessHeap(), 0, entry as *mut c_void);
            return Err(WSAENOBUFS);
        }
        // The event is unset before anything can set it: a program that
        // waits on it waits for this receive and not the last.
        let event = ((*overlapped).event as usize & !1) as *mut c_void;
        if routine.is_none() && !event.is_null() {
            ResetEvent(event);
        }
        (*overlapped).internal_high = 0;
        (&raw mut (*overlapped).internal).write_volatile(STATUS_PENDING);
        entry.write(Entry { next: core::ptr::null_mut(), work, overlapped, routine, thread });
        *last = entry;
        SetEvent(SOMETHING.load(Ordering::Acquire) as *mut c_void);
    }
    Ok(Progress::NotYet)
}

/// Makes the thread, once. Called with the lock held.
unsafe fn worker() -> bool {
    if SOMETHING.load(Ordering::Acquire) != 0 {
        return true;
    }
    unsafe {
        let event = CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null());
        if event.is_null() {
            return false;
        }
        SOMETHING.store(event as usize, Ordering::Release);
        let thread = CreateThread(core::ptr::null_mut(), 0, look, core::ptr::null_mut(), 0, core::ptr::null_mut());
        if thread.is_null() {
            SOMETHING.store(0, Ordering::Release);
            CloseHandle(event);
            return false;
        }
        CloseHandle(thread);
    }
    true
}

unsafe extern "system" fn look(_: *mut c_void) -> u32 {
    loop {
        let empty = unsafe {
            let _held = lock();
            // A socket whose oldest receive still waits is passed over
            // for the rest of the round.
            let mut waiting = [false; 256];
            let mut at = &raw mut FIRST;
            while !(*at).is_null() {
                let entry = *at;
                let which = (*entry).work.s & 0xFF;
                let progress = if waiting[which] { Progress::NotYet } else { (*entry).work.attempt() };
                match progress {
                    Progress::NotYet => {
                        waiting[which] = true;
                        at = &raw mut (*entry).next;
                    }
                    Progress::Done(bytes) => {
                        *at = (*entry).next;
                        finish(entry, 0, bytes);
                    }
                    // The socket went without `closesocket` being asked -
                    // `CloseHandle`, or `shutdown`, which here is a close.
                    Progress::Failed(WSAENOTSOCK, _) => {
                        *at = (*entry).next;
                        finish(entry, WSA_OPERATION_ABORTED, 0);
                    }
                    // It was connected when the receive was started, and
                    // no end of the stream came first: that is a reset.
                    Progress::Failed(WSAENOTCONN, _) => {
                        *at = (*entry).next;
                        finish(entry, WSAECONNRESET, 0);
                    }
                    Progress::Failed(error, bytes) => {
                        *at = (*entry).next;
                        finish(entry, error, bytes);
                    }
                }
            }
            FIRST.is_null()
        };
        if empty {
            let event = SOMETHING.load(Ordering::Acquire) as *mut c_void;
            unsafe { WaitForMultipleObjectsEx(1, &event, 0, u32::MAX, 0) };
        } else {
            unsafe { Sleep(1) };
        }
    }
}

/// Indicates one completion and frees the entry, which is off the list.
unsafe fn finish(entry: *mut Entry, error: u32, bytes: u32) {
    unsafe {
        let e = &*entry;
        complete(e.work.s, e.overlapped, e.routine, error, bytes, e.thread);
        if !e.thread.is_null() {
            CloseHandle(e.thread);
        }
        HeapFree(GetProcessHeap(), 0, entry as *mut c_void);
    }
}

/// Ends every receive still waiting on a socket handle, because the
/// handle is about to close. Before it closes, not after: the number may
/// be another socket's a moment later, and that socket's data is not
/// for these.
pub fn abort(s: usize) {
    let _held = lock();
    unsafe {
        let mut at = &raw mut FIRST;
        while !(*at).is_null() {
            let entry = *at;
            if (*entry).work.s == s {
                *at = (*entry).next;
                finish(entry, WSA_OPERATION_ABORTED, 0);
            } else {
                at = &raw mut (*entry).next;
            }
        }
    }
}
