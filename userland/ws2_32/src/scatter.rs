//! `WSASend` and `WSARecv`: `send` and `recv` over an array of buffers,
//! with Winsock's overlapped completion - and `WSAGetOverlappedResult`
//! to read one back.
//!
//! The buffers are gathered into one block before sending and a receive
//! lands in one block before it is spread over them, so each call is one
//! trip into the kernel and a datagram stays one datagram: a datagram
//! socket's message is everything the array holds, and the next datagram
//! is the next call, never the rest of this array.
//!
//! Nothing under this is asynchronous. The kernel's sockets block or say
//! "would block", so an overlapped call always finishes before it
//! returns, and Microsoft documents that case exactly: the call returns
//! 0, the byte count is written, and the completion is indicated at
//! once - the OVERLAPPED's Internal (the status, 0 for success) and
//! InternalHigh (the bytes) filled in, a completion port told if the
//! socket is associated with one, and then the event set, or the
//! completion routine queued to run at the thread's next alertable
//! wait. WSA_IO_PENDING is never returned, because nothing is ever left
//! pending. A call that fails, would-block included, fails at once and
//! indicates no completion at all, which is also as documented: "the
//! overlapped operation was not successfully initiated".

use core::ffi::c_void;

use crate::poll::{live, readiness};
use crate::{
    call, call_four, failed, kind, muninn_net_rearm, nonblocking, say, GetProcessHeap, HeapAlloc,
    HeapFree, Kind, SetEvent, WaitForMultipleObjectsEx, WsaBuf, REFUSED, SYS_RECV, SYS_SEND,
    WOULD_BLOCK, WSAEFAULT, WSAEINVAL, WSAENETDOWN, WSAEOPNOTSUPP, WSAEWOULDBLOCK,
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
    fn Sleep(ms: u32);
    fn GetCurrentThread() -> *mut c_void;
    fn QueueUserAPC(routine: unsafe extern "system" fn(usize), thread: *mut c_void, data: usize) -> u32;
    /// The shim's completion ports: posts the completion for an
    /// operation on `handle` to the port it is associated with, and says
    /// 1 when it did - 0 when the handle has no port, or was told to skip
    /// the port when an operation succeeds at once.
    fn muninn_iocp_complete(handle: *mut c_void, status: u32, bytes: u32, overlapped: *mut c_void) -> i32;
}

const MSG_OOB: u32 = 0x1;
const MSG_PEEK: u32 = 0x2;
const MSG_WAITALL: u32 = 0x8;
const MSG_PARTIAL: u32 = 0x8000;

const WSAENOTSOCK: u32 = 10038;
const WSAEMSGSIZE: u32 = 10040;
const WSAENOBUFS: u32 = 10055;
const WSAENOTCONN: u32 = 10057;
const WSAECONNRESET: u32 = 10054;
const WSA_IO_INCOMPLETE: u32 = 996;
const WSA_INVALID_HANDLE: u32 = 6;
const WSA_OPERATION_ABORTED: u32 = 995;

const STATUS_PENDING: usize = 0x103;
const STATUS_BUFFER_OVERFLOW: usize = 0x8000_0005;
const STATUS_CANCELLED: usize = 0xC000_0120;
const STATUS_CONNECTION_RESET: usize = 0xC000_020D;

/// The largest datagram the kernel will carry: an Ethernet frame's 1500
/// less the IP and UDP headers. One that would not fit is WSAEMSGSIZE,
/// which is what Winsock says for a datagram too big for the transport.
const LARGEST_DATAGRAM: usize = 1472;

/// The most the kernel moves in one send or receive.
const ONE_CALL: usize = 1 << 20;

/// WSAOVERLAPPED, which is OVERLAPPED: the status and byte count the
/// system writes, the offsets files use and sockets ignore, the event.
#[repr(C)]
#[allow(dead_code)]
pub struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: *mut c_void,
}

/// LPWSAOVERLAPPED_COMPLETION_ROUTINE: the error, the bytes moved, the
/// OVERLAPPED, and the flags.
pub type CompletionRoutine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

/// A completion routine waiting to be called, and what to call it with.
/// An APC carries one word, so the four arguments travel in this, made
/// on the process heap when the APC is queued and freed by the APC.
#[repr(C)]
struct Pending {
    routine: CompletionRoutine,
    error: u32,
    bytes: u32,
    overlapped: *mut Overlapped,
    flags: u32,
}

/// The APC: calls the routine with what was saved, then frees the
/// record. It runs on the thread that started the operation, in one of
/// its alertable waits, which is where Winsock runs a completion routine.
unsafe extern "system" fn deliver(data: usize) {
    unsafe {
        let pending = data as *mut Pending;
        let p = pending.read();
        HeapFree(GetProcessHeap(), 0, pending as *mut c_void);
        (p.routine)(p.error, p.bytes, p.overlapped, p.flags);
    }
}

/// Indicates a completion that has already happened, in the order the
/// documentation lays out: the OVERLAPPED first, so whoever is woken
/// reads a finished one; then the completion port; then the event or
/// the routine.
///
/// An event handle with its low bit set asks for the port not to be
/// told - the documented way to take one operation on a port-associated
/// handle out of the port - and is the event without that bit.
unsafe fn complete(s: usize, overlapped: *mut Overlapped, routine: Option<CompletionRoutine>, bytes: u32, flags: u32) {
    unsafe {
        (*overlapped).internal = 0;
        (*overlapped).internal_high = bytes as usize;
        let event = (*overlapped).event as usize;
        if event & 1 == 0 {
            muninn_iocp_complete(s as *mut c_void, 0, bytes, overlapped as *mut c_void);
        }
        match routine {
            // With a routine the event is the caller's to use as it
            // likes - often a pointer to its own state - and is not
            // signalled.
            Some(routine) => {
                let pending = HeapAlloc(GetProcessHeap(), 0, size_of::<Pending>()) as *mut Pending;
                if pending.is_null() {
                    say(&[b"no memory to queue a completion routine; it will not run"], &[]);
                    return;
                }
                pending.write(Pending { routine, error: 0, bytes, overlapped, flags });
                if QueueUserAPC(deliver, GetCurrentThread(), pending as usize) == 0 {
                    HeapFree(GetProcessHeap(), 0, pending as *mut c_void);
                    say(&[b"could not queue a completion routine; it will not run"], &[]);
                }
            }
            None => {
                let event = (event & !1) as *mut c_void;
                if !event.is_null() {
                    SetEvent(event);
                }
            }
        }
    }
}

/// The reason the kernel refused a send or a receive, in Winsock's
/// words, worked out from what the socket is now. The kernel says only
/// "no"; the readiness word says whether the socket is there at all,
/// whether its connection is up, and whether the other end has gone.
fn refusal(s: usize) -> u32 {
    let state = readiness(s);
    if !live(state) {
        return WSAENOTSOCK;
    }
    let connected = state >> 62 & 1 != 0;
    let finished = state >> 61 & 1 != 0;
    match kind(s) {
        Kind::Listening => WSAENOTCONN,
        Kind::Stream | Kind::Unknown if finished => WSAECONNRESET,
        Kind::Stream | Kind::Unknown if !connected => WSAENOTCONN,
        // A datagram send refused is an unconnected socket or a
        // destination with no way to it; the kernel does not say which,
        // and this is what `send` has always answered for both.
        _ => WSAENETDOWN,
    }
}

/// The total length of a buffer array, or WSAEFAULT for an array that is
/// not there or a buffer with a length and no memory.
unsafe fn measure(buffers: *const WsaBuf, count: u32) -> Result<usize, u32> {
    if count > 0 && buffers.is_null() {
        return Err(WSAEFAULT);
    }
    let mut total = 0usize;
    for i in 0..count as usize {
        let b = unsafe { &*buffers.add(i) };
        if b.length > 0 && b.buffer.is_null() {
            return Err(WSAEFAULT);
        }
        total += b.length as usize;
    }
    Ok(total)
}

/// A block of memory on the process heap for the length of one call.
struct Block(*mut u8);

impl Block {
    fn new(bytes: usize) -> Option<Block> {
        let at = unsafe { HeapAlloc(GetProcessHeap(), 0, bytes.max(1)) } as *mut u8;
        if at.is_null() { None } else { Some(Block(at)) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { HeapFree(GetProcessHeap(), 0, self.0 as *mut c_void) };
    }
}

/// `WSASend`. The buffers go in order, as one message for a datagram
/// socket and as one run of bytes for a stream.
///
/// MSG_OOB and MSG_PARTIAL are refused with WSAEOPNOTSUPP, as the
/// documentation gives for a transport without them: the kernel's TCP
/// sends no urgent data and neither of its protocols has partial
/// messages. MSG_DONTROUTE is a hint a provider may ignore, and is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSASend(
    s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    if flags & (MSG_OOB | MSG_PARTIAL) != 0 {
        return failed(WSAEOPNOTSUPP);
    }
    let total = match unsafe { measure(buffers, count) } {
        Ok(n) => n,
        Err(e) => return failed(e),
    };
    if !live(readiness(s)) {
        return failed(WSAENOTSOCK);
    }
    let datagram = kind(s) == Kind::Datagram;
    if datagram && total > LARGEST_DATAGRAM {
        return failed(WSAEMSGSIZE);
    }

    // One buffer is sent from where it is; several are gathered first.
    // An empty send still goes to the kernel - an empty datagram is a
    // datagram, and a stream that is not connected should say so - from
    // an address that is somewhere, since the kernel checks it.
    let nothing = 0u8;
    let gathered;
    let from: *const u8 = if total == 0 {
        &nothing
    } else if count == 1 {
        unsafe { (*buffers).buffer }
    } else {
        let Some(block) = Block::new(total) else { return failed(WSAENOBUFS) };
        let mut at = 0;
        for i in 0..count as usize {
            let b = unsafe { &*buffers.add(i) };
            unsafe { core::ptr::copy_nonoverlapping(b.buffer, block.0.add(at), b.length as usize) };
            at += b.length as usize;
        }
        gathered = block;
        gathered.0
    };

    // A stream's send can come back short, and the rest is offered again
    // until it stops taking any; what went is the answer. A datagram is
    // one call that sends all of it or none.
    let mut done = 0usize;
    loop {
        let piece = (total - done).min(ONE_CALL);
        let took = unsafe { call(SYS_SEND, s as u64, from.wrapping_add(done) as u64, piece as u64) };
        if took == REFUSED {
            if done == 0 {
                return failed(refusal(s));
            }
            break;
        }
        done += took as usize;
        if datagram || done >= total || took as usize != piece {
            break;
        }
    }

    let bytes = done as u32;
    unsafe {
        if !sent.is_null() {
            *sent = bytes;
        }
        if !overlapped.is_null() {
            // WSASend has no flags to give back; the routine's are zero.
            complete(s, overlapped, routine, bytes, 0);
        }
    }
    0
}

/// Waits until a receive would not wait - bytes there, or the end - for
/// a receive that has to look before it takes: a peek, which the kernel
/// answers with whatever is there even if that is nothing, and an empty
/// receive, which has nothing to take.
fn until_readable(s: usize) -> Result<(), u32> {
    loop {
        let state = readiness(s);
        if !live(state) {
            return Err(WSAENOTSOCK);
        }
        let connected = state >> 62 & 1 != 0;
        let finished = state >> 61 & 1 != 0;
        if state & 0xFFFF_FFFF > 0 || finished {
            return Ok(());
        }
        if kind(s) != Kind::Datagram && !connected {
            return Err(WSAENOTCONN);
        }
        if nonblocking(s) {
            return Err(WSAEWOULDBLOCK);
        }
        unsafe { Sleep(1) };
    }
}

/// `WSARecv`. What arrives fills the buffers in order.
///
/// - MSG_PEEK copies without taking, on a stream; a datagram socket's
///   datagram cannot be looked at without being taken by the kernel, so
///   a peek there is refused with WSAEOPNOTSUPP rather than answered
///   with an empty read.
/// - MSG_WAITALL keeps receiving on a blocking stream until the buffers
///   are full or the connection ends; the documentation refuses it with
///   WSAEOPNOTSUPP on a non-blocking socket, a datagram socket, and with
///   MSG_PEEK, MSG_OOB or MSG_PARTIAL, and so does this.
/// - MSG_OOB is refused: the kernel's TCP keeps no urgent data.
/// - MSG_PARTIAL asks for part of a message where a transport has partial
///   messages. Neither protocol here does, so it changes nothing, and it
///   is never set on the way out: a datagram longer than the buffers is
///   WSAEMSGSIZE with the buffers filled, as Winsock reports one.
///
/// The flags written back are therefore always zero.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSARecv(
    s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    if flags.is_null() {
        return failed(WSAEFAULT);
    }
    let asked = unsafe { *flags };
    let total = match unsafe { measure(buffers, count) } {
        Ok(n) => n,
        Err(e) => return failed(e),
    };
    if !live(readiness(s)) {
        return failed(WSAENOTSOCK);
    }
    let datagram = kind(s) == Kind::Datagram;
    let peek = asked & MSG_PEEK != 0;
    let wait_all = asked & MSG_WAITALL != 0;
    if asked & MSG_OOB != 0
        || (peek && datagram)
        || (wait_all && (datagram || nonblocking(s) || asked & (MSG_PEEK | MSG_PARTIAL) != 0))
    {
        return failed(WSAEOPNOTSUPP);
    }
    if kind(s) == Kind::Listening {
        return failed(WSAENOTCONN);
    }

    // Having received, the program may be told about the next data, as
    // `recv` arranges.
    unsafe { muninn_net_rearm(s as u64) };

    let bytes = if total == 0 || peek {
        if let Err(e) = until_readable(s) {
            return failed(e);
        }
        if total == 0 {
            Some(0)
        } else {
            None
        }
    } else {
        None
    };

    let mut truncated = false;
    let bytes = match bytes {
        Some(n) => n,
        None => {
            // One buffer is received into where it is, unless this is a
            // datagram socket: a datagram is received whole, so the
            // buffers can be filled from it and the rest of it measured.
            let room = if datagram { LARGEST_DATAGRAM } else { total.min(ONE_CALL) };
            let block = if count == 1 && !datagram {
                None
            } else {
                match Block::new(room) {
                    Some(b) => Some(b),
                    None => return failed(WSAENOBUFS),
                }
            };
            let into = block.as_ref().map_or(unsafe { (*buffers).buffer }, |b| b.0);
            let wait = (if nonblocking(s) { 1 } else { 0 }) | (if peek { 2 } else { 0 });

            let mut got = 0usize;
            loop {
                let began = unsafe { GetTickCount64() };
                let n = unsafe {
                    call_four(SYS_RECV, s as u64, into.wrapping_add(got) as u64, (room - got) as u64, wait)
                };
                match n {
                    WOULD_BLOCK => return failed(WSAEWOULDBLOCK),
                    REFUSED => {
                        // A blocking receive the kernel gave up on after
                        // its half-minute, on a socket that is still
                        // there and still open, is a receive that has
                        // not finished: Winsock's blocking receive waits
                        // as long as it takes, so this asks again.
                        let state = readiness(s);
                        let open = live(state) && (datagram || state >> 61 & 1 == 0);
                        let waited = unsafe { GetTickCount64() } - began >= 1_000;
                        if wait == 0 && open && waited {
                            continue;
                        }
                        if got > 0 {
                            break;
                        }
                        return failed(refusal(s));
                    }
                    n => {
                        got += n as usize;
                        if !wait_all || n == 0 || got >= room {
                            break;
                        }
                    }
                }
            }

            if datagram && got > total {
                truncated = true;
            }
            // Spread over the buffers, if it did not land in the one.
            if let Some(block) = &block {
                let mut from = 0usize;
                for i in 0..count as usize {
                    let b = unsafe { &*buffers.add(i) };
                    let take = (b.length as usize).min(got.min(total) - from);
                    unsafe { core::ptr::copy_nonoverlapping(block.0.add(from), b.buffer, take) };
                    from += take;
                }
            }
            got.min(total)
        }
    };

    if truncated {
        return failed(WSAEMSGSIZE);
    }
    let bytes = bytes as u32;
    unsafe {
        *flags = 0;
        if !received.is_null() {
            *received = bytes;
        }
        if !overlapped.is_null() {
            complete(s, overlapped, routine, bytes, 0);
        }
    }
    0
}

/// `WSAGetOverlappedResult`: the outcome of an overlapped operation, read
/// from its OVERLAPPED.
///
/// Every operation this library starts has finished by the time it
/// returns, so the status is already final. One that still says pending
/// - an OVERLAPPED the program marked itself, or one from somewhere
/// else - is WSA_IO_INCOMPLETE without `wait`, and with it is waited for
/// on its event, the only way the documentation allows.
///
/// The flags are those WSARecv would give back, which here are always
/// zero.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAGetOverlappedResult(
    s: usize, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32, flags: *mut u32,
) -> i32 {
    if overlapped.is_null() || transferred.is_null() || flags.is_null() {
        failed(WSAEFAULT);
        return 0;
    }
    if !live(readiness(s)) {
        failed(WSAENOTSOCK);
        return 0;
    }
    unsafe {
        let o = overlapped;
        if core::ptr::read_volatile(&raw const (*o).internal) == STATUS_PENDING {
            if wait == 0 {
                failed(WSA_IO_INCOMPLETE);
                return 0;
            }
            let event = ((*o).event as usize & !1) as *mut c_void;
            if event.is_null() {
                failed(WSA_INVALID_HANDLE);
                return 0;
            }
            if WaitForMultipleObjectsEx(1, &event, 0, u32::MAX, 0) != 0 {
                failed(WSA_INVALID_HANDLE);
                return 0;
            }
        }
        let status = core::ptr::read_volatile(&raw const (*o).internal);
        if status != 0 {
            // The few statuses a socket operation ends with, in the
            // Winsock words for them.
            failed(match status {
                STATUS_CANCELLED => WSA_OPERATION_ABORTED,
                STATUS_BUFFER_OVERFLOW => WSAEMSGSIZE,
                STATUS_CONNECTION_RESET => WSAECONNRESET,
                _ => WSAEINVAL,
            });
            return 0;
        }
        *transferred = (*o).internal_high as u32;
        *flags = 0;
    }
    1
}
