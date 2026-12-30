//! Pipes, by every call that makes, joins, reads or writes one, and the
//! overlapped calls on them that are not done at once.
//!
//! The pipes are the kernel's (its pipe.rs). A call that waits, waits
//! there. An overlapped call that cannot be done yet is kept here, in one
//! list, and one thread - started the first time there is anything in it -
//! sleeps until the kernel says that a pipe this program is waiting on has
//! changed, and tries again everything that may now be possible. What is
//! done it reports as Windows does: the OVERLAPPED, its event, a packet on
//! the handle's completion port, or the completion routine of the thread
//! that asked.
//!
//! Calls of one kind on one handle finish in the order they were made.
//!
//! What each call answers was read off Windows 11 by running the checks in
//! apitest's pipes.rs there.

use super::*;
use crate::files::refusal;

/// `pipes(op, handle, a, b, c)`: see the kernel's `pipe_call`.
const SYS_PIPES: u64 = 88;
const OP_CREATE: u64 = 0;
const OP_JOIN: u64 = 1;
const OP_CONNECT: u64 = 2;
const OP_DISCONNECT: u64 = 3;
const OP_ABOUT: u64 = 4;
const OP_PEEK: u64 = 5;
const OP_MODE: u64 = 6;
const OP_READ: u64 = 7;
const OP_WRITE: u64 = 8;
const OP_NEWS: u64 = 9;
const OP_WAIT_FREE: u64 = 10;
const OP_FLUSH: u64 = 11;
const OP_INHERIT: u64 = 12;
const OP_SIBLING: u64 = 13;
const OP_IS_OPEN: u64 = 14;
const OP_NAME: u64 = 15;
const OP_EXPECT: u64 = 16;
const FLAG: u64 = 1 << 40;

const SYS_ADDRESS: u64 = 60;

const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_IO_PENDING: u32 = 997;

const STATUS_PENDING: usize = 0x103;
const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;
const STATUS_CANCELLED: u32 = 0xC000_0120;

fn pipes(op: u64, handle: u64, a: u64, b: u64, c: u64) -> Result<u64, u32> {
    let answer = unsafe { call_five(SYS_PIPES, op, handle, a, b, c) };
    match refusal(answer) {
        None => Ok(answer),
        Some(code) => Err(code),
    }
}

fn answer<T>(done: Result<T, u32>) -> i32 {
    match done {
        Ok(_) => 1,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

fn own(handle: Handle) -> Result<u64, u32> {
    if is_pipe(handle) { Ok(handle as u64) } else { Err(ERROR_INVALID_HANDLE) }
}

/// What an access mask asks of a pipe, in the kernel's words: 1 to read, 2
/// to write.
pub fn kernel_access(access: u32) -> u32 {
    const READS: u32 = 0x8000_0000 | 0x1000_0000 | 1;
    const WRITES: u32 = 0x4000_0000 | 0x1000_0000 | 2 | 4;
    (access & READS != 0) as u32 | ((access & WRITES != 0) as u32) << 1
}

/// The error a status an operation here ends with means, and the status
/// for an error: the two are said in different places.
const STATUSES: [(u32, u32); 9] = [
    (0xC000_014B, ERROR_BROKEN_PIPE),
    (0xC000_00B1, 232), // STATUS_PIPE_CLOSING: ERROR_NO_DATA
    (0xC000_00B0, 233), // STATUS_PIPE_DISCONNECTED: ERROR_PIPE_NOT_CONNECTED
    (0xC000_00B2, 535), // STATUS_PIPE_CONNECTED
    (0xC000_00B3, 536), // STATUS_PIPE_LISTENING
    (0xC000_0022, 5),
    (0xC000_0008, 6),
    (0xC000_0005, 998),
    (STATUS_BUFFER_OVERFLOW, ERROR_MORE_DATA),
];

fn status_of(error: u32) -> u32 {
    STATUSES.iter().find(|s| s.1 == error).map_or(0xC000_000D, |s| s.0)
}

pub fn error_of(status: u32) -> Option<u32> {
    STATUSES.iter().find(|s| s.0 == status).map(|s| s.1)
}

// ---- names ---------------------------------------------------------------------

/// The part of a pipe's name after `\\.\pipe\`, in small letters and UTF-8.
/// None for a name that is not a pipe's.
struct Name {
    bytes: [u8; 1024],
    n: usize,
}

impl Name {
    unsafe fn of(name: *const u16) -> Option<Name> {
        if name.is_null() {
            return None;
        }
        let at = |i: usize| unsafe { name.add(i).read_unaligned() };
        let slash = |u: u16| u == b'\\' as u16 || u == b'/' as u16;
        // `\\.\` or `\\?\`, then `pipe\`; each letter looked at only once
        // the one before it was there.
        for i in 0..9 {
            let right = match i {
                0 | 1 | 3 | 8 => slash(at(i)),
                2 => at(i) == b'.' as u16 || at(i) == b'?' as u16,
                _ => at(i) < 0x80 && (at(i) as u8).eq_ignore_ascii_case(&b"pipe"[i - 4]),
            };
            if !right {
                return None;
            }
        }
        let mut n = 0;
        let mut bytes = [0u8; 1024];
        let mut i = 9;
        let units = core::iter::from_fn(|| {
            let u = at(i);
            i += 1;
            (u != 0).then_some(u)
        });
        for c in char::decode_utf16(units) {
            // As it is written: the kernel compares without regard to
            // case, and tells a handle the name its pipe was made with.
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            if n + 4 > bytes.len() {
                return None;
            }
            n += c.encode_utf8(&mut bytes[n..]).len();
        }
        (n > 0).then_some(Name { bytes, n })
    }

    fn at(&self) -> u64 {
        self.bytes.as_ptr() as u64
    }
}

/// The name of a handle's pipe, after `\\.\pipe\`, in UTF-8: how much of
/// `into` it filled. Nothing for a pipe that was made without a name.
pub fn name_of(handle: Handle, into: &mut [u8]) -> Result<usize, u32> {
    let whole = pipes(OP_NAME, own(handle)?, into.as_mut_ptr() as u64, into.len() as u64, 0)?;
    Ok((whole as usize).min(into.len()))
}

/// `CreateFile` of a pipe: a client's end. None if the name is not one.
pub unsafe fn open(name: *const u16, read: bool, write: bool) -> Option<Result<Handle, u32>> {
    let name = unsafe { Name::of(name) }?;
    let made = pipes(OP_JOIN, name.at(), name.n as u64, read as u64 | (write as u64) << 1, 0);
    Some(made.map(|h| h as usize as Handle))
}

// ---- making and joining --------------------------------------------------------

/// A pipe: two handles, one to read and one to write.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePipe(
    read_end: *mut Handle, write_end: *mut Handle, security: *const c_void, size: u32,
) -> i32 {
    unsafe {
        if read_end.is_null() || write_end.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let both = call(SYS_PIPE, size as u64, 0, 0);
        if both == REFUSED {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            return 0;
        }
        let (r, w) = ((both & 0xFFFF_FFFF) as usize as Handle, (both >> 32) as usize as Handle);
        handles::apply_security(r, security);
        handles::apply_security(w, security);
        read_end.write_unaligned(r);
        write_end.write_unaligned(w);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateNamedPipeW(
    name: *const u16, open: u32, mode: u32, most: u32, out: u32, inn: u32, ms: u32, security: *const c_void,
) -> Handle {
    const DUPLEX: u32 = 3;
    const FIRST_PIPE_INSTANCE: u32 = 0x8_0000;
    const TYPE_MESSAGE: u32 = 4;
    const READ_MESSAGE: u32 = 2;
    const NOWAIT: u32 = 1;
    const REJECT_REMOTE: u32 = 8;
    let refused = |code: u32| {
        set_error(code);
        HANDLE_INVALID as Handle
    };
    let message = mode & TYPE_MESSAGE != 0;
    if open & DUPLEX == 0 || most == 0 || most > 255 || (mode & READ_MESSAGE != 0 && !message)
        || mode & !(TYPE_MESSAGE | READ_MESSAGE | NOWAIT | REJECT_REMOTE) != 0
    {
        return refused(ERROR_INVALID_PARAMETER);
    }
    let Some(name) = (unsafe { Name::of(name) }) else { return refused(ERROR_INVALID_NAME) };
    let asked = [
        open & DUPLEX | if open & FIRST_PIPE_INSTANCE != 0 { 4 } else { 0 },
        message as u32,
        mode & (READ_MESSAGE | NOWAIT),
        most, out, inn, ms,
    ];
    match pipes(OP_CREATE, name.at(), name.n as u64, asked.as_ptr() as u64, 0) {
        Ok(made) => {
            let handle = (made & (FLAG - 1)) as usize as Handle;
            unsafe { handles::apply_security(handle, security) };
            set_error(if made & FLAG != 0 { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS });
            handle
        }
        Err(code) => refused(code),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateNamedPipeA(
    name: *const u8, open: u32, mode: u32, most: u32, out: u32, inn: u32, ms: u32, security: *const c_void,
) -> Handle {
    match files::widen_ansi(name) {
        Ok((wide, _)) => unsafe {
            CreateNamedPipeW(wide.get().as_ptr(), open, mode, most, out, inn, ms, security)
        },
        Err(_) => {
            set_error(ERROR_INVALID_NAME);
            HANDLE_INVALID as Handle
        }
    }
}

/// A server waits for its client. With an OVERLAPPED the wait is left to
/// finish; without one it is had here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ConnectNamedPipe(handle: Handle, overlapped: *mut usize) -> i32 {
    let h = match own(handle) {
        Ok(h) => h,
        Err(code) => return answer::<()>(Err(code)),
    };
    if overlapped.is_null() {
        return answer(pipes(OP_CONNECT, h, 1, 0, 0));
    }
    answer(unsafe { begin(Kind::Connect, handle, core::ptr::null_mut(), 0, overlapped, 0) })
}

#[unsafe(no_mangle)]
pub extern "win64" fn DisconnectNamedPipe(handle: Handle) -> i32 {
    answer(own(handle).and_then(|h| pipes(OP_DISCONNECT, h, 0, 0, 0)))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WaitNamedPipeW(name: *const u16, ms: u32) -> i32 {
    const AS_ITS_MAKER_SAID: u64 = 1 << 32;
    let Some(name) = (unsafe { Name::of(name) }) else {
        set_error(ERROR_INVALID_NAME);
        return 0;
    };
    let ms = if ms == 0 { AS_ITS_MAKER_SAID } else { ms as u64 };
    answer(pipes(OP_WAIT_FREE, name.at(), name.n as u64, ms, 0))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WaitNamedPipeA(name: *const u8, ms: u32) -> i32 {
    match files::widen_ansi(name) {
        Ok((wide, _)) => unsafe { WaitNamedPipeW(wide.get().as_ptr(), ms) },
        Err(_) => answer::<()>(Err(ERROR_INVALID_NAME)),
    }
}

// ---- asking about one ----------------------------------------------------------

#[repr(C)]
#[derive(Default)]
struct About {
    server: u32,
    message: u32,
    out_room: u32,
    in_room: u32,
    most: u32,
    mode: u32,
    instances: u32,
    client_process: u32,
    server_process: u32,
    patience: u32,
}

fn about(handle: Handle) -> Result<About, u32> {
    let mut a = About::default();
    pipes(OP_ABOUT, own(handle)?, &raw mut a as u64, 0, 0).map(|_| a)
}

unsafe fn give(into: *mut u32, value: u32) {
    if !into.is_null() {
        unsafe { into.write_unaligned(value) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNamedPipeInfo(
    handle: Handle, flags: *mut u32, out: *mut u32, inn: *mut u32, most: *mut u32,
) -> i32 {
    answer(about(handle).map(|a| unsafe {
        give(flags, a.server | a.message << 2);
        give(out, a.out_room);
        give(inn, a.in_room);
        give(most, a.most);
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNamedPipeHandleStateW(
    handle: Handle, mode: *mut u32, instances: *mut u32, collect: *mut u32, collect_ms: *mut u32,
    user: *mut u16, room: u32,
) -> i32 {
    answer(about(handle).map(|a| unsafe {
        give(mode, a.mode);
        give(instances, a.instances);
        // Nothing is collected before it is sent: these are for a pipe to
        // another machine.
        give(collect, 0);
        give(collect_ms, 0);
        if !user.is_null() && room > 0 {
            user.write_unaligned(0);
        }
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetNamedPipeHandleState(
    handle: Handle, mode: *const u32, _collect: *const u32, _collect_ms: *const u32,
) -> i32 {
    answer(own(handle).and_then(|h| match unsafe { mode.as_ref() } {
        None => Ok(0),
        Some(m) if *m > 3 => Err(ERROR_INVALID_PARAMETER),
        Some(m) => pipes(OP_MODE, h, *m as u64, 0, 0),
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNamedPipeClientProcessId(handle: Handle, id: *mut u32) -> i32 {
    answer(about(handle).map(|a| unsafe { give(id, a.client_process) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNamedPipeServerProcessId(handle: Handle, id: *mut u32) -> i32 {
    answer(about(handle).map(|a| unsafe { give(id, a.server_process) }))
}

/// What is there to read, without reading it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekNamedPipe(
    handle: Handle, buffer: *mut u8, room: u32, read: *mut u32, there: *mut u32, left: *mut u32,
) -> i32 {
    let mut words = [0u32; 3];
    let room = if buffer.is_null() { 0 } else { room };
    answer(own(handle)
        .and_then(|h| pipes(OP_PEEK, h, buffer as u64, room as u64, words.as_mut_ptr() as u64))
        .map(|_| unsafe {
            give(read, words[0]);
            give(there, words[1]);
            give(left, words[2]);
        }))
}

/// Waits until everything written has been read.
pub fn flush(handle: Handle) -> i32 {
    answer(pipes(OP_FLUSH, handle as u64, 0, 0, 0))
}

// ---- reading and writing -------------------------------------------------------

/// `ReadFile` of a pipe.
pub unsafe fn read(handle: Handle, buffer: *mut u8, most: u32, count: *mut u32, overlapped: *mut usize) -> i32 {
    unsafe {
        give(count, 0);
        let done = if overlapped.is_null() {
            pipes(OP_READ, handle as u64, buffer as u64, most as u64, 1)
                .map(|n| if n & FLAG != 0 { (STATUS_BUFFER_OVERFLOW, n as u32) } else { (0, n as u32) })
        } else {
            begin(Kind::Read, handle, buffer, most as usize, overlapped, 0)
        };
        match done {
            Ok((status, n)) => {
                give(count, n);
                if status == 0 { 1 } else { answer::<()>(Err(ERROR_MORE_DATA)) }
            }
            Err(code) => answer::<()>(Err(code)),
        }
    }
}

/// `WriteFile` to a pipe.
pub unsafe fn write(handle: Handle, buffer: *const u8, n: u32, count: *mut u32, overlapped: *mut usize) -> i32 {
    unsafe {
        give(count, 0);
        let done = if overlapped.is_null() {
            pipes(OP_WRITE, handle as u64, buffer as u64, n as u64, 1).map(|n| (0, n as u32))
        } else {
            begin(Kind::Write, handle, buffer as *mut u8, n as usize, overlapped, 0)
        };
        answer(done.map(|(_, n)| give(count, n)))
    }
}

/// `ReadFileEx` and `WriteFileEx` on one: the routine's place in the
/// calling thread's queue is the caller's to have reserved.
pub unsafe fn with_routine(
    write: bool, handle: Handle, buffer: *mut u8, n: u32, overlapped: *mut usize, routine: usize,
) -> Result<(), u32> {
    let kind = if write { Kind::Write } else { Kind::Read };
    match unsafe { begin(kind, handle, buffer, n as usize, overlapped, routine) } {
        Ok(_) | Err(ERROR_IO_PENDING) => Ok(()),
        Err(code) => Err(code),
    }
}

/// One message out and the answer to it back.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TransactNamedPipe(
    handle: Handle, send: *const u8, n: u32, into: *mut u8, room: u32, count: *mut u32, overlapped: *mut usize,
) -> i32 {
    const ERROR_BAD_PIPE: u32 = 230;
    unsafe {
        match about(handle) {
            Err(code) => return answer::<()>(Err(code)),
            Ok(a) if a.mode & 2 == 0 => return answer::<()>(Err(ERROR_BAD_PIPE)),
            Ok(_) => {}
        }
        // The read is asked for with the write, as on Windows: a server
        // that answers and lets its client go at once has still answered.
        if let Err(code) = own(handle).and_then(|h| pipes(OP_EXPECT, h, 0, 0, 0)) {
            return answer::<()>(Err(code));
        }
        let mut sent = 0;
        if write(handle, send, n, &mut sent, core::ptr::null_mut()) == 0 {
            return 0;
        }
        read(handle, into, room, count, overlapped)
    }
}

// ---- what is left to finish ----------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Connect,
    Read,
    Write,
}

struct Op {
    next: *mut Op,
    kind: Kind,
    handle: Handle,
    buffer: *mut u8,
    len: usize,
    /// How much of a write is in already.
    done: usize,
    overlapped: *mut usize,
    routine: usize,
    thread: u32,
    asked: bool,
}

/// The list, oldest first, and whether its thread has been started. Both
/// only under the lock.
struct List {
    first: core::cell::UnsafeCell<*mut Op>,
    running: core::cell::UnsafeCell<bool>,
}
unsafe impl Sync for List {}
static LIST: List = List {
    first: core::cell::UnsafeCell::new(core::ptr::null_mut()),
    running: core::cell::UnsafeCell::new(false),
};
static LOCK: AtomicU32 = AtomicU32::new(0);
/// How many are in it, so that a close and a cancel with nothing going cost
/// a load.
static WAITING: AtomicU32 = AtomicU32::new(0);

fn locked<T>(f: impl FnOnce() -> T) -> T {
    sync::mutex_lock(&LOCK, u64::MAX);
    let r = f();
    sync::mutex_unlock(&LOCK);
    r
}

/// Tries one: its status and count, or None if it still has to wait.
fn attempt(op: &mut Op) -> Option<(u32, u32)> {
    let h = op.handle as u64;
    let again = core::mem::replace(&mut op.asked, true);
    let answer = match op.kind {
        Kind::Connect => pipes(OP_CONNECT, h, if again { 2 } else { 0 }, 0, 0),
        Kind::Read => pipes(OP_READ, h, op.buffer as u64, op.len as u64, 0),
        Kind::Write => pipes(OP_WRITE, h, op.buffer as u64 + op.done as u64, (op.len - op.done) as u64, 0),
    };
    match (answer, op.kind) {
        (Err(ERROR_IO_PENDING), _) => None,
        // Closed while it waited: to whoever waits, a pipe that is gone.
        (Err(ERROR_INVALID_HANDLE), _) if again => Some((status_of(ERROR_BROKEN_PIPE), 0)),
        (Err(code), _) => Some((status_of(code), 0)),
        (Ok(_), Kind::Connect) => Some((0, 0)),
        (Ok(n), Kind::Read) => Some((if n & FLAG != 0 { STATUS_BUFFER_OVERFLOW } else { 0 }, n as u32)),
        (Ok(n), Kind::Write) => {
            op.done += n as u32 as usize;
            (n & FLAG != 0).then_some((0, op.done as u32))
        }
    }
}

/// Starts an overlapped call. `Ok` is one that was done at once, and has
/// been reported as those are; `Err(ERROR_IO_PENDING)` one that will be.
unsafe fn begin(
    kind: Kind, handle: Handle, buffer: *mut u8, len: usize, overlapped: *mut usize, routine: usize,
) -> Result<(u32, u32), u32> {
    unsafe {
        overlapped.write_volatile(STATUS_PENDING);
        overlapped.add(1).write_volatile(0);
        let event = if routine == 0 { overlapped.add(3).read_unaligned() & !1 } else { 0 };
        if event != 0 {
            ResetEvent(event as Handle);
        }
        let mut op = Op {
            next: core::ptr::null_mut(), kind, handle, buffer, len, done: 0, overlapped, routine,
            thread: GetCurrentThreadId(), asked: false,
        };
        locked(|| {
            // Behind any other of its kind on the handle.
            if !before(core::ptr::null_mut(), &op) {
                match attempt(&mut op) {
                    Some((status, _)) if status >> 30 == 3 => {
                        overlapped.write_volatile(status as usize);
                        return Err(error_of(status).unwrap_or(ERROR_INVALID_PARAMETER));
                    }
                    Some((status, n)) => {
                        finish(&op, status, n, false);
                        return Ok((status, n));
                    }
                    None => {}
                }
            }
            let node = heap_alloc(core::mem::size_of::<Op>()) as *mut Op;
            if node.is_null() || !ensure_running() {
                heap_free(node as *mut u8);
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            node.write(op);
            let mut at = LIST.first.get();
            while !(*at).is_null() {
                at = &raw mut (**at).next;
            }
            *at = node;
            WAITING.fetch_add(1, Ordering::Release);
            Err(ERROR_IO_PENDING)
        })
    }
}

/// Whether one like `op` is in the list ahead of `until`.
unsafe fn before(until: *mut Op, op: &Op) -> bool {
    unsafe {
        let mut at = *LIST.first.get();
        while !at.is_null() && at != until {
            if (*at).handle == op.handle && (*at).kind == op.kind {
                return true;
            }
            at = (*at).next;
        }
        false
    }
}

unsafe fn finish(op: &Op, status: u32, count: u32, later: bool) {
    unsafe {
        if op.routine != 0 {
            op.overlapped.add(1).write_volatile(count as usize);
            op.overlapped.write_volatile(status as usize);
            apc::queue_io_to(op.thread, op.routine, op.overlapped as usize);
        } else {
            iocp::report(op.handle, op.overlapped, status, count, later);
        }
        // Whoever waits on the OVERLAPPED itself. Its memory may be the
        // program's again by now; its address is only a name here.
        call(SYS_ADDRESS, 0, op.overlapped as u64, 0);
    }
}

/// Goes through the list with `each`, which says what becomes of one: its
/// status and count, or None to leave it.
unsafe fn sweep(mut each: impl FnMut(&mut Op) -> Option<(u32, u32)>) -> bool {
    let mut any = false;
    unsafe {
        let mut at = LIST.first.get();
        while !(*at).is_null() {
            let node = *at;
            match each(&mut *node) {
                Some((status, count)) => {
                    *at = (*node).next;
                    WAITING.fetch_sub(1, Ordering::Release);
                    finish(&*node, status, count, true);
                    heap_free(node as *mut u8);
                    any = true;
                }
                None => at = &raw mut (*node).next,
            }
        }
    }
    any
}

unsafe fn ensure_running() -> bool {
    unsafe {
        if *LIST.running.get() {
            return true;
        }
        let h = CreateThread(core::ptr::null_mut(), 0x1_0000, finisher as *mut c_void, core::ptr::null_mut(), 0,
                             core::ptr::null_mut());
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
        *LIST.running.get() = true;
        true
    }
}

unsafe extern "win64" fn finisher(_: *mut c_void) -> u32 {
    let mut seen = pipes(OP_NEWS, 0, u64::MAX, 0, 0).unwrap_or(0);
    loop {
        // What was missed by looking before it changed, `seen` will not be.
        locked(|| unsafe { sweep(|op| if before(op, op) { None } else { attempt(op) }) });
        seen = pipes(OP_NEWS, 0, seen, 60_000, 0).unwrap_or(0);
    }
}

/// Ends what is waiting on a handle - one call of it, or one thread's, or
/// all. False if there was none.
pub fn cancel(handle: Handle, overlapped: Option<*mut usize>, thread: Option<u32>) -> bool {
    if WAITING.load(Ordering::Acquire) == 0 {
        return false;
    }
    locked(|| unsafe {
        sweep(|op| {
            let this = op.handle == handle
                && overlapped.is_none_or(|o| o == op.overlapped)
                && thread.is_none_or(|t| t == op.thread);
            this.then_some((STATUS_CANCELLED, 0))
        })
    })
}

/// Closes a pipe's handle. What was waiting on it goes on through a
/// duplicate if there is one, and otherwise ends with the pipe.
pub fn close(handle: Handle) -> bool {
    let shut = || handles::close_kernels(handle);
    if WAITING.load(Ordering::Acquire) == 0 {
        return shut();
    }
    locked(|| unsafe {
        let other = pipes(OP_SIBLING, handle as u64, 0, 0, 0).ok();
        let done = shut();
        if done {
            sweep(|op| match other {
                _ if op.handle != handle => None,
                Some(h) => {
                    op.handle = h as usize as Handle;
                    None
                }
                None => Some((status_of(ERROR_BROKEN_PIPE), 0)),
            });
        }
        done
    })
}

/// Waits until an OVERLAPPED no longer says it is going.
pub unsafe fn wait_for(overlapped: *mut usize) {
    unsafe {
        while overlapped.read_volatile() as u32 as usize == STATUS_PENDING {
            crate::sync::sleep_while(overlapped as u64, 4, STATUS_PENDING as u64, u64::MAX);
        }
    }
}
