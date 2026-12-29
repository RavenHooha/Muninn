//! `WSASend` and `WSARecv`, `WSASendTo` and `WSARecvFrom`: `send` and
//! `recv` over an array of buffers, with Winsock's overlapped completion
//! - and `WSAGetOverlappedResult` to read one back.
//!
//! A datagram socket's message is everything the array holds, gathered
//! into one block to be sent and received into one to be spread, so that
//! the next datagram is the next call and never the rest of this array.
//! A stream's buffers are sent and filled one after another.
//!
//! An overlapped operation that can be finished at once is, and
//! Microsoft documents that case exactly: the call returns 0, the byte
//! count is written, and the completion is indicated - the OVERLAPPED's
//! Internal (the status, 0 for success) and InternalHigh (the bytes)
//! filled in, a completion port told if the socket is associated with
//! one, and then the event set, or the completion routine queued to run
//! at the thread's next alertable wait.
//!
//! One that cannot - a receive with nothing there yet, a send with more
//! than there is room for - is left pending (pending.rs): the call
//! returns WSA_IO_PENDING, whether or not the socket is non-blocking,
//! and the same completion is indicated when it is finished. A send is
//! finished when all of it has been taken, as on Windows, not when the
//! other end has it.
//!
//! A call that fails, fails at once and indicates no completion at all,
//! which is also as documented: "the overlapped operation was not
//! successfully initiated".

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::kernel::*;
use crate::pending::{self, Asked, Work};
use crate::records::settle;
use crate::sockets::{pack, receive_for, room_for, send_datagram, send_for, sender, unpack};
use crate::{
    failed, say, GetModuleHandleW, GetProcAddress, GetProcessHeap, HeapAlloc, HeapFree, SetEvent,
    WaitForMultipleObjectsEx, WsaBuf,
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut c_void;
    fn WakeByAddressAll(address: *const c_void);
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

const WSA_IO_INCOMPLETE: u32 = 996;
const WSA_INVALID_HANDLE: u32 = 6;
pub const WSA_OPERATION_ABORTED: u32 = 995;
pub const WSA_IO_PENDING: u32 = 997;

pub const STATUS_PENDING: usize = 0x103;

/// The NTSTATUS an operation that failed after it was started ends with,
/// and back: the OVERLAPPED and the completion port carry the one, and
/// `WSAGetOverlappedResult` and the completion routine the other.
const FAILURES: [(u32, usize); 12] = [
    (WSA_OPERATION_ABORTED, 0xC000_0120), // STATUS_CANCELLED
    (WSAEMSGSIZE, 0x8000_0005),           // STATUS_BUFFER_OVERFLOW
    (WSAECONNRESET, 0xC000_020D),         // STATUS_CONNECTION_RESET
    (WSAENOTCONN, 0xC000_020C),           // STATUS_CONNECTION_DISCONNECTED
    (WSAECONNREFUSED, 0xC000_0236),       // STATUS_CONNECTION_REFUSED
    (WSAETIMEDOUT, 0xC000_00B5),          // STATUS_IO_TIMEOUT
    (WSAECONNABORTED, 0xC000_0241),       // STATUS_CONNECTION_ABORTED
    (WSAENETUNREACH, 0xC000_023C),        // STATUS_NETWORK_UNREACHABLE
    (WSAEADDRNOTAVAIL, 0xC000_0141),      // STATUS_INVALID_ADDRESS
    (WSAENOBUFS, 0xC000_009A),            // STATUS_INSUFFICIENT_RESOURCES
    (WSAEINVAL, 0xC000_000D),             // STATUS_INVALID_PARAMETER
    (WSAENETDOWN, UNEXPECTED),
];
/// STATUS_UNEXPECTED_NETWORK_ERROR.
const UNEXPECTED: usize = 0xC000_00C4;

fn status_of(error: u32) -> usize {
    if error == 0 {
        return 0;
    }
    FAILURES.iter().find(|f| f.0 == error).map_or(UNEXPECTED, |f| f.1)
}

pub fn error_of(status: usize) -> u32 {
    if status == 0 {
        return 0;
    }
    FAILURES.iter().find(|f| f.1 == status).map_or(WSAENETDOWN, |f| f.0)
}

/// The largest datagram there is: 65535 less the IP and UDP headers. The
/// kernel sends one that large to this machine itself; to another it has
/// to fit one Ethernet frame, 1472, because nothing here is sent in
/// fragments. WSAEMSGSIZE is what Winsock says of either.
const LARGEST_DATAGRAM: usize = 65_507;

/// The most the kernel moves in one receive.
const ONE_CALL: usize = 1 << 20;

/// WSAOVERLAPPED, which is OVERLAPPED: the status and byte count the
/// system writes, the offsets files use and sockets ignore, the event.
#[repr(C)]
#[allow(dead_code)]
pub struct Overlapped {
    pub internal: usize,
    pub internal_high: usize,
    pub offset: u64,
    pub event: *mut c_void,
}

impl Overlapped {
    pub fn with(event: *mut c_void) -> Overlapped {
        Overlapped { internal: 0, internal_high: 0, offset: 0, event }
    }
}

/// LPWSAOVERLAPPED_COMPLETION_ROUTINE: the error, the bytes moved, the
/// OVERLAPPED, and the flags.
pub type CompletionRoutine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

/// A completion routine waiting to be called, and what to call it with.
/// An APC carries one word, so the four arguments travel in this, made
/// on the process heap when the APC is queued and freed by the APC.
#[repr(C)]
struct Call {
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
        let call = data as *mut Call;
        let p = call.read();
        HeapFree(GetProcessHeap(), 0, call as *mut c_void);
        (p.routine)(p.error, p.bytes, p.overlapped, p.flags);
    }
}

/// kernel32's hook for an operation that finished after its call had
/// returned WSA_IO_PENDING. A program can ask that its port not be told
/// of what succeeds at once; it has still to be told of what did not. An
/// older kernel32 has only the one hook.
fn tell_port(handle: *mut c_void, status: u32, bytes: u32, overlapped: *mut c_void, late: bool) {
    type Hook = unsafe extern "system" fn(*mut c_void, u32, u32, *mut c_void) -> i32;
    static LATE: AtomicUsize = AtomicUsize::new(0);
    unsafe {
        if !late {
            muninn_iocp_complete(handle, status, bytes, overlapped);
            return;
        }
        let mut hook = LATE.load(Ordering::Acquire);
        if hook == 0 {
            let name = b"kernel32.dll\0".map(|c| c as u16);
            let found = GetProcAddress(GetModuleHandleW(name.as_ptr()), c"muninn_iocp_complete_late".as_ptr().cast());
            hook = if found.is_null() { muninn_iocp_complete as Hook as usize } else { found as usize };
            LATE.store(hook, Ordering::Release);
        }
        core::mem::transmute::<usize, Hook>(hook)(handle, status, bytes, overlapped);
    }
}

/// Indicates a completion, in the order the documentation lays out: the
/// OVERLAPPED first, so whoever is woken reads a finished one; then the
/// completion port; then the event or the routine. `error` is 0 or the
/// Winsock error the operation ended with, `thread` the one that started
/// it, which is where a completion routine runs, and `late` whether the
/// call that started it has returned.
///
/// An event handle with its low bit set asks for the port not to be
/// told - the documented way to take one operation on a port-associated
/// handle out of the port - and is the event without that bit.
pub unsafe fn complete(
    s: usize, overlapped: *mut Overlapped, routine: Option<CompletionRoutine>, error: u32, bytes: u32,
    thread: *mut c_void, late: bool,
) {
    unsafe {
        let status = status_of(error);
        // The event is read before the status is written: a program that
        // polls the status may take the OVERLAPPED back as soon as it
        // says finished.
        let event = (*overlapped).event as usize;
        (&raw mut (*overlapped).internal_high).write_volatile(bytes as usize);
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        (&raw mut (*overlapped).internal).write_volatile(status);
        if late {
            // Whoever sleeps in GetOverlappedResult, on the status.
            WakeByAddressAll(overlapped as *const c_void);
        }
        if event & 1 == 0 {
            tell_port(s as *mut c_void, status as u32, bytes, overlapped as *mut c_void, late);
        }
        match routine {
            // With a routine the event is the caller's to use as it
            // likes - often a pointer to its own state - and is not
            // signalled.
            Some(routine) => {
                let call = HeapAlloc(GetProcessHeap(), 0, size_of::<Call>()) as *mut Call;
                if call.is_null() {
                    say(&[b"no memory to queue a completion routine; it will not run"], &[]);
                    return;
                }
                // Neither direction has flags to give the routine.
                call.write(Call { routine, error, bytes, overlapped, flags: 0 });
                if QueueUserAPC(deliver, thread, call as usize) == 0 {
                    HeapFree(GetProcessHeap(), 0, call as *mut c_void);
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

/// The total length of a buffer array, or WSAEFAULT for an array that is
/// not there or a buffer with a length and no memory.
pub unsafe fn measure(buffers: *const WsaBuf, count: u32) -> Result<usize, u32> {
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
pub struct Block(pub *mut u8);

impl Block {
    pub fn new(bytes: usize) -> Option<Block> {
        let at = unsafe { HeapAlloc(GetProcessHeap(), 0, bytes.max(1)) } as *mut u8;
        if at.is_null() { None } else { Some(Block(at)) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { HeapFree(GetProcessHeap(), 0, self.0 as *mut c_void) };
    }
}

/// The caller's array, or nothing for a null one.
pub unsafe fn array<'a>(buffers: *const WsaBuf, count: u32) -> &'a [WsaBuf] {
    if buffers.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(buffers, count as usize) } }
}

/// What an operation came to, as the call that made it returns it: the
/// bytes written where they are asked for and the completion indicated
/// if it is over, WSA_IO_PENDING if it is not.
pub unsafe fn report(
    s: usize, progress: Result<Progress, u32>, bytes_at: *mut u32, overlapped: *mut Overlapped,
    routine: Option<CompletionRoutine>,
) -> i32 {
    let bytes = match progress {
        Ok(Progress::Done(bytes)) => bytes,
        Ok(Progress::Failed(e, _)) | Err(e) => return failed(e),
        Ok(_) if overlapped.is_null() => return failed(WSAEWOULDBLOCK),
        Ok(_) => return failed(WSA_IO_PENDING),
    };
    unsafe {
        if !bytes_at.is_null() {
            *bytes_at = bytes;
        }
        if !overlapped.is_null() {
            complete(s, overlapped, routine, 0, bytes, GetCurrentThread(), false);
        }
    }
    0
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
    unsafe { transmit(s, buffers, count, sent, flags, None, overlapped, routine) }
}

/// `WSASendTo`: a datagram to the address given, for this datagram only -
/// where the socket is connected, if it is, does not change. The first
/// send gives a socket that was never bound its port.
///
/// With no address it goes where the socket is connected, and
/// WSAENOTCONN says it is connected nowhere - WSAEDESTADDRREQ, says the
/// documentation, and Windows does not. A stream socket ignores the
/// address, as documented, and this is then `WSASend`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn WSASendTo(
    s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32,
    to: *const c_void, to_length: i32,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    if sent.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    let mut destination = None;
    if !to.is_null() && state(s).is_ok_and(|state| !state.stream()) {
        destination = match unsafe { unpack(to, to_length) } {
            Ok(to) => Some(to),
            Err(e) => return failed(e),
        };
    }
    unsafe { transmit(s, buffers, count, sent, flags, destination, overlapped, routine) }
}

/// A stream's send: what was asked, and how much of it has been taken.
pub struct Send {
    pub s: usize,
    pub buffers: *const WsaBuf,
    pub count: u32,
    pub total: usize,
    pub done: usize,
}

impl Send {
    pub unsafe fn attempt(&mut self) -> Progress {
        loop {
            // The buffer the next byte is in, and where. An empty send
            // goes to the kernel too: a stream that is not connected
            // should say so.
            let (mut from, mut length, mut skip) = (core::ptr::null(), 0, self.done);
            for b in unsafe { array(self.buffers, self.count) } {
                if skip < b.length as usize {
                    (from, length) = (b.buffer.wrapping_add(skip) as *const u8, b.length as usize - skip);
                    break;
                }
                skip -= b.length as usize;
            }
            match try_call(SYS_SEND, [self.s as u64, from as u64, length as u64, NOWAIT | QUIETLY, 0, 0]) {
                Ok(n) => self.done += n as usize,
                Err(WSAEWOULDBLOCK) => return Progress::NotYet,
                Err(e) => return Progress::Failed(e, 0),
            }
            if self.done >= self.total {
                return Progress::Done(self.done as u32);
            }
        }
    }
}

/// What the sends share.
#[allow(clippy::too_many_arguments)]
pub unsafe fn transmit(
    s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, to: Option<([u8; 4], u16)>,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    if flags & (MSG_OOB | MSG_PARTIAL) != 0 {
        return failed(WSAEOPNOTSUPP);
    }
    let total = match unsafe { measure(buffers, count) } {
        Ok(n) => n,
        Err(e) => return failed(e),
    };
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if state.stream() && !overlapped.is_null() {
        let asked = Asked { s, id: state.id(), buffers: unsafe { array(buffers, count) }, overlapped, routine };
        let work = |buffers| Work::Send(Send { s: by_number(state.id()), buffers, count, total, done: 0 });
        return unsafe { report(s, pending::start(asked, work), sent, overlapped, routine) };
    }

    // One buffer is sent from where it is; several are gathered first. An
    // empty datagram is a datagram, and goes.
    let gathered;
    let from: *const u8 = if total == 0 {
        core::ptr::null()
    } else if count == 1 {
        unsafe { (*buffers).buffer }
    } else {
        let Some(block) = Block::new(total) else { return failed(WSAENOBUFS) };
        let mut at = 0;
        for b in unsafe { array(buffers, count) } {
            unsafe { core::ptr::copy_nonoverlapping(b.buffer, block.0.add(at), b.length as usize) };
            at += b.length as usize;
        }
        gathered = block;
        gathered.0
    };
    // A datagram never waits: it goes, or is lost on the way like any
    // other.
    let went = if !state.stream() {
        send_datagram(s, from, total, to)
    } else if let Some(r) = unsafe { pending::send_behind(s, from, total) } {
        r
    } else {
        try_call(SYS_SEND, [s as u64, from as u64, total as u64, 0, send_for(s), 0])
    };
    settle(s);
    unsafe { report(s, went.map(|n| Progress::Done(n as u32)), sent, overlapped, routine) }
}

/// Copies what was received over the buffers, starting `skip` bytes into
/// them: they fill in order, with no holes.
unsafe fn spread(buffers: &[WsaBuf], mut skip: usize, mut from: &[u8]) {
    for b in buffers {
        let room = b.length as usize;
        if skip >= room {
            skip -= room;
            continue;
        }
        let take = (room - skip).min(from.len());
        unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), b.buffer.add(skip), take) };
        from = &from[take..];
        skip = 0;
        if from.is_empty() {
            return;
        }
    }
}

/// Where what is known of a datagram besides its bytes is to be written:
/// `lpFrom` and `lpFromlen`, and for `WSARecvMsg` its two words of
/// flags and of control data. Null for what is not wanted.
#[derive(Clone, Copy)]
pub struct Sender {
    pub address: *mut c_void,
    pub length: *mut i32,
    pub flags: *mut u32,
    pub control: *mut u32,
}

impl Sender {
    pub const NOBODY: Sender = Sender {
        address: core::ptr::null_mut(),
        length: core::ptr::null_mut(),
        flags: core::ptr::null_mut(),
        control: core::ptr::null_mut(),
    };

    unsafe fn write(&self, who: &[u8; 8], cut: bool) {
        const MSG_TRUNC: u32 = 0x100;
        unsafe {
            pack(self.address, self.length, sender(who));
            if !self.flags.is_null() {
                *self.flags = if cut { MSG_TRUNC } else { 0 };
            }
            if !self.control.is_null() {
                *self.control = 0;
            }
        }
    }
}

/// A receive: what was asked, and how much of it has been done.
pub struct Receive {
    pub s: usize,
    pub buffers: *const WsaBuf,
    pub count: u32,
    pub total: usize,
    pub done: usize,
    pub datagram: bool,
    pub peek: bool,
    pub wait_all: bool,
    pub from: Sender,
}

/// Where an operation has got to.
pub enum Progress {
    /// Nothing there, no room, or not all that is wanted.
    NotYet,
    /// Finished, with this many bytes.
    Done(u32),
    /// Finished, with an error and this many bytes: only WSAEMSGSIZE
    /// comes with any.
    Failed(u32, u32),
    /// Half done, and the rest of it is this, on that socket.
    Becomes(u32, Work),
}

impl Receive {
    /// Takes one datagram. One longer than the buffers fills them and is
    /// WSAEMSGSIZE, the rest of it lost, as Winsock has it for a protocol
    /// without partial messages.
    unsafe fn datagram(&mut self, how: u64, ms: u64) -> Progress {
        let buffers = unsafe { array(self.buffers, self.count) };
        // Straight into the one buffer there usually is.
        let block;
        let (into, room) = match buffers {
            [one] if one.length > 0 => (one.buffer, one.length as usize),
            _ => {
                let room = self.total.clamp(1, LARGEST_DATAGRAM);
                let Some(b) = Block::new(room) else { return Progress::Failed(WSAENOBUFS, 0) };
                block = b;
                (block.0, room)
            }
        };
        let mut who = [0u8; 8];
        let r = try_call(SYS_RECVFROM, [self.s as u64, into as u64, room as u64, how, &raw mut who as u64, ms]);
        let whole = match r {
            Ok(n) => n as usize,
            Err(WSAEWOULDBLOCK) => return Progress::NotYet,
            Err(e) => return Progress::Failed(e, 0),
        };
        let took = whole.min(room).min(self.total);
        unsafe {
            if !matches!(buffers, [one] if one.length > 0) {
                spread(buffers, 0, core::slice::from_raw_parts(into, took));
            }
            self.from.write(&who, whole > self.total);
        }
        self.done = took;
        if whole > self.total {
            return Progress::Failed(WSAEMSGSIZE, took as u32);
        }
        Progress::Done(took as u32)
    }

    /// Takes what is there, waiting for something first if `wait` - `ms`
    /// at the longest, 0 for as long as it takes - and the socket is one
    /// that waits.
    ///
    /// An empty receive is how a program asks to be told that there is
    /// something, without giving up a buffer to it: it finishes when
    /// there is, and takes nothing.
    pub unsafe fn attempt(&mut self, wait: bool, ms: u64) -> Progress {
        let how = if wait { 0 } else { NOWAIT } | if self.peek { LEAVE } else { 0 };
        if self.datagram {
            return unsafe { self.datagram(how, ms) };
        }
        let buffers = unsafe { array(self.buffers, self.count) };
        loop {
            let room = (self.total - self.done).min(ONE_CALL);
            let block = match buffers {
                [_] => None,
                _ if room == 0 => None,
                _ => match Block::new(room) {
                    Some(b) => Some(b),
                    None => return Progress::Failed(WSAENOBUFS, 0),
                },
            };
            let into = match (&block, buffers) {
                (Some(b), _) => b.0,
                (None, [one]) if room > 0 => one.buffer.wrapping_add(self.done),
                _ => core::ptr::null_mut(),
            };
            let n = match try_call(SYS_RECV, [self.s as u64, into as u64, room as u64, how, ms, 0]) {
                Ok(n) => n as usize,
                Err(WSAEWOULDBLOCK) => return Progress::NotYet,
                // The connection ending is the end of what MSG_WAITALL
                // waits for: what came before it is the answer.
                Err(_) if self.done > 0 => 0,
                Err(e) => return Progress::Failed(e, 0),
            };
            if let Some(b) = &block {
                unsafe { spread(buffers, self.done, core::slice::from_raw_parts(b.0, n)) };
            }
            self.done += n;
            if !self.wait_all || n == 0 || self.done >= self.total {
                return Progress::Done(self.done as u32);
            }
        }
    }
}

/// `WSARecv`. What arrives fills the buffers in order.
///
/// - MSG_PEEK copies without taking. Microsoft documents it for receives
///   that are not overlapped only, and an overlapped one is refused with
///   WSAEOPNOTSUPP.
/// - MSG_WAITALL keeps receiving on a stream until the buffers are full
///   or the connection ends; the documentation refuses it with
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
    unsafe { receive(s, buffers, count, received, flags, Sender::NOBODY, overlapped, routine) }
}

/// `WSARecvFrom`: `WSARecv`, and who sent the datagram. The address is
/// taken with the datagram, so it is this one's sender whatever other
/// threads receive; for a receive left pending it is written, like the
/// data, when the completion is indicated.
///
/// A socket that has no port yet - never bound, and nothing sent from it
/// - can receive nothing, and is WSAEINVAL. A stream socket ignores the
/// address, as documented.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn WSARecvFrom(
    s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32,
    from: *mut c_void, from_length: *mut i32,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    if flags.is_null() || received.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    let mut sender = Sender::NOBODY;
    if state(s).is_ok_and(|state| !state.stream()) {
        if !unsafe { room_for(from, from_length) } {
            return failed(WSAEFAULT);
        }
        sender = Sender { address: from, length: from_length, ..Sender::NOBODY };
    }
    unsafe { receive(s, buffers, count, received, flags, sender, overlapped, routine) }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn receive(
    s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, from: Sender,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    let asked = unsafe { *flags };
    let total = match unsafe { measure(buffers, count) } {
        Ok(n) => n,
        Err(e) => return failed(e),
    };
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    let datagram = !state.stream();
    let peek = asked & MSG_PEEK != 0;
    let wait_all = asked & MSG_WAITALL != 0;
    if asked & MSG_OOB != 0
        || (peek && !overlapped.is_null())
        || (wait_all && (datagram || state.is(NONBLOCKING) || asked & (MSG_PEEK | MSG_PARTIAL) != 0))
    {
        return failed(WSAEOPNOTSUPP);
    }
    let work = |buffers| Receive {
        s: by_number(state.id()), buffers, count, total, done: 0, datagram, peek, wait_all, from,
    };
    let progress = if overlapped.is_null() {
        Ok(unsafe { work(buffers).attempt(true, receive_for(s)) })
    } else {
        let asked = Asked { s, id: state.id(), buffers: unsafe { array(buffers, count) }, overlapped, routine };
        unsafe { pending::start(asked, |buffers| Work::Receive(work(buffers))) }
    };
    settle(s);
    if matches!(progress, Ok(Progress::Done(_))) {
        unsafe { *flags = 0 };
    }
    unsafe { report(s, progress, received, overlapped, routine) }
}

/// `WSAGetOverlappedResult`: the outcome of an overlapped operation, read
/// from its OVERLAPPED.
///
/// One that still says pending is WSA_IO_INCOMPLETE without `wait`, and
/// with it is waited for on its event, the only way the documentation
/// allows.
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
    if !is_socket(s) {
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
            if event.is_null() || WaitForMultipleObjectsEx(1, &event, 0, u32::MAX, 0) != 0 {
                failed(WSA_INVALID_HANDLE);
                return 0;
            }
        }
        let status = core::ptr::read_volatile(&raw const (*o).internal);
        // A datagram cut short still says how much of it there is.
        *transferred = (*o).internal_high as u32;
        *flags = 0;
        if status != 0 {
            failed(error_of(status));
            return 0;
        }
    }
    1
}
