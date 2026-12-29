//! Operations that could not be finished at once: overlapped receives
//! with nothing to receive, sends with no room, connections under way
//! and connections not yet come.
//!
//! One that cannot be finished is written down here and the call that
//! made it returns WSA_IO_PENDING. A thread of this library's own waits
//! in the kernel for something to happen to any socket that has work
//! written down or an event to be set, and does what can then be done:
//! the data into the program's buffers, the sender into its address, and
//! the completion indicated (scatter.rs, `complete`). The thread is made
//! by the first operation that has to wait, or the first event asked
//! for; a program with neither never has it.
//!
//! In order, for each socket: receives finish in the order they were
//! made, and so do sends, but neither waits for the other.
//!
//! The array of buffers is copied, as Winsock promises: a program may
//! make it on the stack of a function that has returned by the time the
//! operation finishes. The buffers themselves, the OVERLAPPED and the
//! sender's address are the program's and must stay until then, which
//! Winsock promises nothing about either.
//!
//! `closesocket` finishes what the socket still has with
//! WSA_OPERATION_ABORTED, before the socket goes: every operation left
//! pending is completed exactly once, and a program that frees its
//! buffer on completion frees every one.
//!
//! Not done: a thread that exits does not take its operations with it.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::extensions::{Accept, Connect, Transmit};
use crate::kernel::*;
use crate::records::{lock, tell, Held};
use crate::scatter::{complete, CompletionRoutine, Overlapped, Progress, Receive, Send, STATUS_PENDING, WSA_OPERATION_ABORTED};
use crate::{
    CloseHandle, CreateEventW, GetProcessHeap, HeapAlloc, HeapFree, ResetEvent, WaitForMultipleObjectsEx, WsaBuf,
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateThread(
        security: *mut c_void, stack: usize, routine: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void, flags: u32, id: *mut u32,
    ) -> *mut c_void;
    fn GetCurrentThreadId() -> u32;
    fn DuplicateHandle(
        from: *mut c_void, handle: *mut c_void, to: *mut c_void, made: *mut *mut c_void, access: u32,
        inherit: i32, options: u32,
    ) -> i32;
}

const DUPLICATE_SAME_ACCESS: u32 = 2;
const THIS_PROCESS: *mut c_void = -1isize as *mut c_void;
const THIS_THREAD: *mut c_void = -2isize as *mut c_void;

/// The end of a connection, behind the sends before it.
pub struct End {
    pub s: usize,
    /// The kernel's: receiving, sending, or the connection altogether.
    pub how: u64,
    /// Once everything sent has been acknowledged, and not before.
    pub drained: bool,
    /// What the operation says it moved: a file, before this.
    pub bytes: u32,
}

pub enum Work {
    Receive(Receive),
    Send(Send),
    Connect(Connect),
    Accept(Accept),
    Transmit(Transmit),
    End(End),
}

impl Work {
    /// What waits its turn behind what: receives behind receives, and
    /// everything that sends behind everything that sends.
    fn lane(&self) -> usize {
        match self {
            Work::Receive(_) => 0,
            Work::Accept(_) => 1,
            _ => 2,
        }
    }

    /// Whether the call that starts it always returns before it is done.
    /// Connecting and accepting do on Windows, even to this machine
    /// itself and refused already, and a program may count on being told
    /// by the completion alone.
    fn always_pends(&self) -> bool {
        matches!(self, Work::Connect(_) | Work::Accept(_))
    }

    unsafe fn attempt(&mut self, held: &mut Held) -> Progress {
        unsafe {
            match self {
                Work::Receive(r) => r.attempt(false, 0),
                Work::Send(w) => w.attempt(),
                Work::Connect(c) => c.attempt(held),
                Work::Accept(a) => a.attempt(held),
                Work::Transmit(t) => t.attempt(),
                Work::End(e) => e.attempt(held),
            }
        }
    }
}

impl End {
    fn attempt(&mut self, held: &mut Held) -> Progress {
        match state(self.s) {
            Err(e) => return Progress::Failed(e, 0),
            Ok(state) if self.drained && state.is(UNSENT) => return Progress::NotYet,
            Ok(_) => {}
        }
        match try_call(SYS_SOCKEND, [self.s as u64, self.how, 0, 0, 0, 0]) {
            Ok(_) => {
                // A socket to be connected anew is as it was made.
                if self.how & 4 != 0 && let Some(r) = state(self.s).ok().and_then(|state| held.find(state.id())) {
                    r.without_context = false;
                }
                Progress::Done(self.bytes)
            }
            Err(e) => Progress::Failed(e, 0),
        }
    }
}

/// One operation, in one block of the process heap with its copy of the
/// buffer array after it, and after that the bytes of a send that had
/// nobody to keep them.
struct Entry {
    next: *mut Entry,
    /// The socket, by its own number, and the handle it was asked
    /// through, which is the one a completion port knows.
    id: u32,
    s: usize,
    work: Work,
    /// Null for one nobody is told the end of.
    overlapped: *mut Overlapped,
    routine: Option<CompletionRoutine>,
    /// A handle on the thread that asked, when it asked for a completion
    /// routine: that is the thread the routine runs on. Null otherwise.
    thread: *mut c_void,
    asked_by: u32,
}

static mut FIRST: *mut Entry = core::ptr::null_mut();
/// How many of the operations written down send: until there is one, a
/// plain `send` has nothing to wait behind.
static SENDS: AtomicU32 = AtomicU32::new(0);

/// An operation, as it is asked for.
pub struct Asked<'a> {
    pub s: usize,
    pub id: u32,
    pub buffers: &'a [WsaBuf],
    pub overlapped: *mut Overlapped,
    pub routine: Option<CompletionRoutine>,
}

/// Starts an operation: finished now if it can be, otherwise written
/// down, which is `Progress::NotYet`. Only the second fills in the
/// OVERLAPPED; the first leaves the completion to the caller. Err is one
/// that could not be written down.
///
/// `work` is given the buffers, which are this function's copy of them.
pub unsafe fn start(asked: Asked, work: impl FnOnce(*const WsaBuf) -> Work) -> Result<Progress, u32> {
    let mut held = lock();
    unsafe { begin(&mut held, asked, 0, |buffers, _| work(buffers)) }
}

unsafe fn begin(
    held: &mut Held, asked: Asked, room: usize, work: impl FnOnce(*const WsaBuf, *mut u8) -> Work,
) -> Result<Progress, u32> {
    unsafe {
        let array = size_of_val(asked.buffers);
        let entry = HeapAlloc(GetProcessHeap(), 0, size_of::<Entry>() + array + room) as *mut Entry;
        if entry.is_null() {
            return Err(WSAENOBUFS);
        }
        let copy = entry.add(1) as *mut WsaBuf;
        core::ptr::copy_nonoverlapping(asked.buffers.as_ptr(), copy, asked.buffers.len());
        entry.write(Entry {
            next: core::ptr::null_mut(),
            id: asked.id,
            s: asked.s,
            work: work(copy, copy.add(asked.buffers.len()) as *mut u8),
            overlapped: asked.overlapped,
            routine: asked.routine,
            thread: core::ptr::null_mut(),
            asked_by: GetCurrentThreadId(),
        });
        let e = &mut *entry;

        // Behind the ones already waiting on this socket, or it would
        // take what is theirs.
        let mut last = &raw mut FIRST;
        let mut behind = false;
        while !(*last).is_null() {
            behind |= (**last).id == e.id && (**last).work.lane() == e.work.lane();
            last = &raw mut (**last).next;
        }
        while !behind && !e.work.always_pends() {
            match e.work.attempt(held) {
                Progress::NotYet => break,
                Progress::Becomes(id, work) => (e.id, e.work) = (id, work),
                finished => {
                    free(entry);
                    return Ok(finished);
                }
            }
        }

        if !worker() {
            free(entry);
            return Err(WSAENOBUFS);
        }
        if e.routine.is_some()
            && DuplicateHandle(THIS_PROCESS, THIS_THREAD, THIS_PROCESS, &mut e.thread, 0, 0, DUPLICATE_SAME_ACCESS) == 0
        {
            free(entry);
            return Err(WSAENOBUFS);
        }
        if let Some(o) = e.overlapped.as_mut() {
            // The event is unset before anything can set it: a program
            // that waits on it waits for this and not the last.
            let event = (o.event as usize & !1) as *mut c_void;
            if e.routine.is_none() && !event.is_null() {
                ResetEvent(event);
            }
            o.internal_high = 0;
            (&raw mut o.internal).write_volatile(STATUS_PENDING);
        }
        if e.work.lane() == 2 {
            SENDS.fetch_add(1, Ordering::AcqRel);
        }
        *last = entry;
        // Which has the thread look at it once at least, whatever came
        // between the attempt and here.
        let _ = set(by_number(e.id), SET_WATCHED, 1);
    }
    Ok(Progress::NotYet)
}

/// A plain `send` on a stream with overlapped sends still waiting: it
/// goes after them. Its bytes are copied and it is done as far as the
/// program is concerned, as Windows, whose sockets keep what they have
/// not sent, has it. None when there is nothing to be behind.
pub unsafe fn send_behind(s: usize, from: *const u8, length: usize) -> Option<Result<u64, u32>> {
    if SENDS.load(Ordering::Acquire) == 0 || length == 0 {
        return None;
    }
    let state = state(s).ok().filter(|state| state.stream())?;
    let mut held = lock();
    unsafe {
        let mut at = FIRST;
        while !at.is_null() && !((*at).id == state.id() && (*at).work.lane() == 2) {
            at = (*at).next;
        }
        if at.is_null() {
            return None;
        }
        let one = [WsaBuf { length: length as u32, buffer: core::ptr::null_mut() }];
        let asked = Asked { s, id: state.id(), buffers: &one, overlapped: core::ptr::null_mut(), routine: None };
        let r = begin(&mut held, asked, length, |buffers, room| {
            core::ptr::copy_nonoverlapping(from, room, length);
            (*(buffers as *mut WsaBuf)).buffer = room;
            Work::Send(Send { s: by_number(state.id()), buffers, count: 1, total: length, done: 0 })
        });
        Some(r.and_then(|p| match p {
            Progress::Failed(e, _) => Err(e),
            _ => Ok(length as u64),
        }))
    }
}

/// Ends a direction of a connection or both, after what was sent before.
pub fn end(s: usize, how: u64) -> Result<(), u32> {
    let id = state(s)?.id();
    if SENDS.load(Ordering::Acquire) == 0 || how & 2 == 0 {
        return try_call(SYS_SOCKEND, [s as u64, how, 0, 0, 0, 0]).map(|_| ());
    }
    let asked = Asked { s, id, buffers: &[], overlapped: core::ptr::null_mut(), routine: None };
    let work = |_| Work::End(End { s: by_number(id), how, drained: false, bytes: 0 });
    match unsafe { start(asked, work) }? {
        Progress::Failed(e, _) => Err(e),
        _ => Ok(()),
    }
}

/// Makes the thread, once. Called with the lock held.
pub fn worker() -> bool {
    static mut MADE: bool = false;
    unsafe {
        if !MADE {
            let thread = CreateThread(core::ptr::null_mut(), 0, look, core::ptr::null_mut(), 0, core::ptr::null_mut());
            if thread.is_null() {
                return false;
            }
            CloseHandle(thread);
            MADE = true;
        }
    }
    true
}

unsafe extern "system" fn look(_: *mut c_void) -> u32 {
    let mut ids = [0u32; 64];
    loop {
        let n = unsafe { call(SYS_SOCKWAIT, ids.as_mut_ptr() as u64, ids.len() as u64, u64::MAX) };
        for &id in ids.iter().take(if n == REFUSED { 0 } else { n as usize }) {
            let mut held = lock();
            unsafe { carry_on(&mut held, id) };
            if let Some(r) = held.find(id) {
                tell(r);
            }
        }
    }
}

/// Does what can be done now of a socket's work.
unsafe fn carry_on(held: &mut Held, id: u32) {
    unsafe {
        // One that still waits has those of its lane behind it wait too.
        let mut waiting = [false; 3];
        let mut at = &raw mut FIRST;
        while !(*at).is_null() {
            let e = &mut **at;
            let lane = e.work.lane();
            if e.id != id || waiting[lane] {
                at = &raw mut e.next;
                continue;
            }
            match e.work.attempt(held) {
                Progress::NotYet => {
                    waiting[lane] = true;
                    at = &raw mut e.next;
                }
                Progress::Becomes(to, work) => {
                    (e.id, e.work) = (to, work);
                    // That socket's now, and looked at when it is.
                    let _ = set(by_number(to), SET_WATCHED, 1);
                    at = &raw mut e.next;
                }
                Progress::Done(bytes) => take_off(at, 0, bytes),
                // The socket went without `closesocket` being asked.
                Progress::Failed(WSAENOTSOCK, _) => take_off(at, WSA_OPERATION_ABORTED, 0),
                Progress::Failed(error, bytes) => take_off(at, error, bytes),
            }
        }
    }
}

/// Takes an entry off the list, indicates its completion and frees it.
unsafe fn take_off(at: *mut *mut Entry, error: u32, bytes: u32) {
    unsafe {
        let entry = *at;
        let e = &mut *entry;
        *at = e.next;
        if e.work.lane() == 2 {
            SENDS.fetch_sub(1, Ordering::AcqRel);
        }
        if !e.overlapped.is_null() {
            complete(e.s, e.overlapped, e.routine, error, bytes, e.thread, true);
        }
        free(entry);
    }
}

/// Lets go of an entry and what it has.
unsafe fn free(entry: *mut Entry) {
    unsafe {
        if !(*entry).thread.is_null() {
            CloseHandle((*entry).thread);
        }
        core::ptr::drop_in_place(entry);
        HeapFree(GetProcessHeap(), 0, entry as *mut c_void);
    }
}

/// Ends every operation that `which` picks, as aborted; how many.
unsafe fn abort_where(which: impl Fn(&Entry) -> bool) -> u32 {
    let mut n = 0;
    unsafe {
        let mut at = &raw mut FIRST;
        while !(*at).is_null() {
            if which(&**at) {
                take_off(at, WSA_OPERATION_ABORTED, 0);
                n += 1;
            } else {
                at = &raw mut (**at).next;
            }
        }
    }
    n
}

/// Ends everything still waiting on a socket handle, because the handle
/// is about to close. Before it closes, not after: the number may be
/// another socket's a moment later.
pub fn abort(s: usize) {
    let _held = lock();
    // What nobody is to be told of is not the handle's: a send taken
    // from the program is still sent if the socket lives on.
    unsafe { abort_where(|e| e.s == s && !e.overlapped.is_null()) };
}

/// The same for the socket itself, once it has closed: and for a
/// connection that was to be accepted as it.
pub fn gone(id: u32) {
    let _held = lock();
    unsafe { abort_where(|e| e.id == id || matches!(&e.work, Work::Accept(a) if a.to_id == id)) };
}

/// For kernel32's `CancelIo` and `CancelIoEx`: ends what is pending on a
/// socket handle with ERROR_OPERATION_ABORTED - all of it, or the one
/// with this OVERLAPPED, or only what one thread asked for - and says
/// how many there were. What has finished already is not among them.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_ws2_cancel(s: usize, overlapped: *mut c_void, thread: u32) -> u32 {
    let _held = lock();
    unsafe {
        abort_where(|e| {
            e.s == s
                && !e.overlapped.is_null()
                && (overlapped.is_null() || e.overlapped as *mut c_void == overlapped)
                && (thread == 0 || e.asked_by == thread)
        })
    }
}

/// Starts an operation and waits for it, for the calls that may be made
/// without an OVERLAPPED.
pub unsafe fn start_and_wait(asked: Asked, work: impl FnOnce(*const WsaBuf) -> Work) -> Progress {
    unsafe {
        let event = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        if event.is_null() {
            return Progress::Failed(WSAENOBUFS, 0);
        }
        // Not for the socket's completion port, which is what the low
        // bit says.
        let mut own = Overlapped::with((event as usize | 1) as *mut c_void);
        let r = match start(Asked { overlapped: &mut own, ..asked }, work) {
            Ok(Progress::NotYet) => {
                WaitForMultipleObjectsEx(1, &event, 0, u32::MAX, 0);
                let bytes = (&raw const own.internal_high).read_volatile() as u32;
                match crate::scatter::error_of((&raw const own.internal).read_volatile()) {
                    0 => Progress::Done(bytes),
                    e => Progress::Failed(e, bytes),
                }
            }
            Ok(finished) => finished,
            Err(e) => Progress::Failed(e, 0),
        };
        CloseHandle(event);
        r
    }
}
