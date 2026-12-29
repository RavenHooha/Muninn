//! `WSASend` and `WSARecv`, `WSASendTo` and `WSARecvFrom`: `send` and
//! `recv` over an array of buffers, with Winsock's overlapped completion
//! - and `WSAGetOverlappedResult` to read one back.
//!
//! The buffers are gathered into one block before sending and a receive
//! lands in one block before it is spread over them, so each call is one
//! trip into the kernel and a datagram stays one datagram: a datagram
//! socket's message is everything the array holds, and the next datagram
//! is the next call, never the rest of this array.
//!
//! The kernel's sockets are not asynchronous: they block or say "would
//! block". A send always finishes before it returns, and so does a
//! receive with something there to receive, and Microsoft documents that
//! case exactly: the call returns 0, the byte count is written, and the
//! completion is indicated at once - the OVERLAPPED's Internal (the
//! status, 0 for success) and InternalHigh (the bytes) filled in, a
//! completion port told if the socket is associated with one, and then
//! the event set, or the completion routine queued to run at the
//! thread's next alertable wait.
//!
//! An overlapped receive with nothing there yet is left pending
//! (pending.rs): the call returns WSA_IO_PENDING, whether or not the
//! socket is non-blocking, and the same completion is indicated when
//! something comes. It used to block, or on a non-blocking socket to
//! fail with WSAEWOULDBLOCK - which stops a program that has one thread
//! for all its sockets, as Chromium has, until a reply comes that may
//! never come.
//!
//! A call that fails, fails at once and indicates no completion at all,
//! which is also as documented: "the overlapped operation was not
//! successfully initiated".

use core::ffi::c_void;

use crate::pending;
use crate::poll::{live, readiness};
use crate::{
    call, call_five, call_four, failed, kind, muninn_net_rearm, nonblocking, say, unpack, GetProcessHeap,
    HeapAlloc, HeapFree, Kind, SetEvent, SockAddrIn, WaitForMultipleObjectsEx, WsaBuf, NO_NAME, REFUSED,
    SYS_RECV, SYS_RECVFROM, SYS_SEND, SYS_SENDTO, WOULD_BLOCK, WSAEAFNOSUPPORT, WSAEFAULT, WSAEINVAL,
    WSAENETDOWN, WSAEOPNOTSUPP, WSAEWOULDBLOCK,
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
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
const WSAEDESTADDRREQ: u32 = 10039;
const WSAEADDRNOTAVAIL: u32 = 10049;
const WSAEMSGSIZE: u32 = 10040;
const WSAENOBUFS: u32 = 10055;
pub const WSAENOTCONN: u32 = 10057;
pub const WSAECONNRESET: u32 = 10054;
const WSA_IO_INCOMPLETE: u32 = 996;
const WSA_INVALID_HANDLE: u32 = 6;
pub const WSA_OPERATION_ABORTED: u32 = 995;
const WSA_IO_PENDING: u32 = 997;

pub const STATUS_PENDING: usize = 0x103;
const STATUS_BUFFER_OVERFLOW: usize = 0x8000_0005;
const STATUS_CANCELLED: usize = 0xC000_0120;
const STATUS_CONNECTION_RESET: usize = 0xC000_020D;
const STATUS_CONNECTION_DISCONNECTED: usize = 0xC000_020C;
const STATUS_UNEXPECTED_NETWORK_ERROR: usize = 0xC000_00C4;

/// The NTSTATUS an operation that failed after it was started ends with,
/// and back: the OVERLAPPED and the completion port carry the one, and
/// `WSAGetOverlappedResult` and the completion routine the other.
const FAILURES: [(u32, usize); 5] = [
    (WSA_OPERATION_ABORTED, STATUS_CANCELLED),
    (WSAEMSGSIZE, STATUS_BUFFER_OVERFLOW),
    (WSAECONNRESET, STATUS_CONNECTION_RESET),
    (WSAENOTCONN, STATUS_CONNECTION_DISCONNECTED),
    (WSAENETDOWN, STATUS_UNEXPECTED_NETWORK_ERROR),
];

fn status_of(error: u32) -> usize {
    if error == 0 {
        return 0;
    }
    FAILURES.iter().find(|f| f.0 == error).map_or(STATUS_UNEXPECTED_NETWORK_ERROR, |f| f.1)
}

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
    pub internal: usize,
    pub internal_high: usize,
    offset: u32,
    offset_high: u32,
    pub event: *mut c_void,
}

/// LPWSAOVERLAPPED_COMPLETION_ROUTINE: the error, the bytes moved, the
/// OVERLAPPED, and the flags.
pub type CompletionRoutine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

/// A completion routine waiting to be called (LPWSAOVERLAPPED's), and what to call it with.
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

/// Indicates a completion, in the order the documentation lays out: the
/// OVERLAPPED first, so whoever is woken reads a finished one; then the
/// completion port; then the event or the routine. `error` is 0 or the
/// Winsock error the operation ended with, and `thread` the one that
/// started it, which is where a completion routine runs.
///
/// An event handle with its low bit set asks for the port not to be
/// told - the documented way to take one operation on a port-associated
/// handle out of the port - and is the event without that bit.
pub unsafe fn complete(
    s: usize, overlapped: *mut Overlapped, routine: Option<CompletionRoutine>, error: u32, bytes: u32,
    thread: *mut c_void,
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
        if event & 1 == 0 {
            muninn_iocp_complete(s as *mut c_void, status as u32, bytes, overlapped as *mut c_void);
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
    unsafe { transmit(s, buffers, count, sent, flags, None, WSAENOTCONN, overlapped, routine) }
}

/// `WSASendTo`: a datagram to the address given, for this datagram only -
/// where the socket is connected, if it is, does not change. The first
/// send gives a socket that was never bound its port.
///
/// With no address it goes where the socket is connected, and
/// WSAEDESTADDRREQ says it is connected nowhere. A stream socket ignores
/// the address, as documented, and this is then `WSASend`.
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
    if live(readiness(s)) && kind(s) == Kind::Datagram && !to.is_null() {
        if (to_length as isize) < size_of::<SockAddrIn>() as isize {
            return failed(WSAEFAULT);
        }
        let Some((ip, port)) = (unsafe { unpack(to, to_length) }) else {
            return failed(WSAEAFNOSUPPORT);
        };
        if ip == [0; 4] || port == 0 {
            return failed(WSAEADDRNOTAVAIL);
        }
        destination = Some((ip, port));
    }
    unsafe { transmit(s, buffers, count, sent, flags, destination, WSAEDESTADDRREQ, overlapped, routine) }
}

/// What the two sends share. `nowhere` is what a datagram with no
/// destination is refused with, the one thing they word differently.
#[allow(clippy::too_many_arguments)]
unsafe fn transmit(
    s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, to: Option<([u8; 4], u16)>,
    nowhere: u32, overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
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

    // A datagram is one call that sends all of it or none. A stream's
    // send can come back short, and the rest is offered again until it
    // stops taking any; what went is the answer.
    let mut done = 0usize;
    if datagram {
        let (ip, port) = to.unwrap_or(([0; 4], 0));
        let address = u32::from_be_bytes(ip) as u64;
        match unsafe { call_five(SYS_SENDTO, s as u64, from as u64, total as u64, address, port as u64) } {
            NO_NAME => return failed(nowhere),
            REFUSED => return failed(refusal(s)),
            took => done = took as usize,
        }
    }
    while !datagram {
        let piece = (total - done).min(ONE_CALL);
        let took = unsafe { call(SYS_SEND, s as u64, from.wrapping_add(done) as u64, piece as u64) };
        if took == REFUSED {
            if done == 0 {
                return failed(refusal(s));
            }
            break;
        }
        done += took as usize;
        if done >= total || took as usize != piece {
            break;
        }
    }

    let bytes = done as u32;
    unsafe {
        if !sent.is_null() {
            *sent = bytes;
        }
        if !overlapped.is_null() {
            complete(s, overlapped, routine, 0, bytes, GetCurrentThread());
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

/// Copies what was received over the buffers, starting `skip` bytes into
/// them: they fill in order, with no holes.
unsafe fn spread(buffers: *const WsaBuf, count: u32, mut skip: usize, mut from: &[u8]) {
    for i in 0..count as usize {
        let b = unsafe { &*buffers.add(i) };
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

/// Where a datagram's sender is to be written: `lpFrom` and `lpFromlen`,
/// or two nulls.
#[derive(Clone, Copy)]
pub struct Sender {
    pub address: *mut c_void,
    pub length: *mut i32,
}

impl Sender {
    pub const NOBODY: Sender = Sender { address: core::ptr::null_mut(), length: core::ptr::null_mut() };

    unsafe fn write(&self, who: &[u8; 8]) {
        if self.address.is_null() {
            return;
        }
        // The kernel gives the port low byte first; the network's order
        // is the other.
        let from = SockAddrIn {
            family: 2,
            port: u16::from_le_bytes([who[4], who[5]]).to_be(),
            address: [who[0], who[1], who[2], who[3]],
            zero: [0; 8],
        };
        unsafe {
            (self.address as *mut SockAddrIn).write_unaligned(from);
            self.length.write_unaligned(size_of::<SockAddrIn>() as i32);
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

/// Where a receive has got to.
pub enum Progress {
    /// Nothing there, or not all that MSG_WAITALL wants.
    NotYet,
    /// Finished, with this many bytes.
    Done(u32),
    /// Finished, with an error and this many bytes: only WSAEMSGSIZE
    /// comes with any.
    Failed(u32, u32),
}

impl Receive {
    /// Takes one datagram, waiting for it if `wait`. One longer than the
    /// buffers fills them and is WSAEMSGSIZE, the rest of it lost, as
    /// Winsock has it for a protocol without partial messages.
    unsafe fn datagram(&mut self, wait: bool) -> Progress {
        let Some(block) = Block::new(LARGEST_DATAGRAM) else { return Progress::Failed(WSAENOBUFS, 0) };
        let mut who = [0u8; 8];
        let how = !wait as u64 | (self.peek as u64) << 1;
        let whole = loop {
            let n = unsafe {
                call_five(SYS_RECVFROM, self.s as u64, block.0 as u64, LARGEST_DATAGRAM as u64, how,
                          &raw mut who as u64)
            };
            match n {
                // The kernel gives up after half a minute; Winsock's
                // blocking receive waits as long as it takes.
                WOULD_BLOCK if wait => continue,
                WOULD_BLOCK => return Progress::NotYet,
                NO_NAME => return Progress::Failed(WSAEINVAL, 0),
                REFUSED => return Progress::Failed(refusal(self.s), 0),
                n => break n as usize,
            }
        };
        let took = whole.min(LARGEST_DATAGRAM).min(self.total);
        unsafe {
            spread(self.buffers, self.count, 0, core::slice::from_raw_parts(block.0, took));
            self.from.write(&who);
        }
        self.done = took;
        if whole > self.total {
            return Progress::Failed(WSAEMSGSIZE, took as u32);
        }
        Progress::Done(took as u32)
    }

    /// Takes what is there now, without waiting.
    pub unsafe fn attempt(&mut self) -> Progress {
        if self.datagram {
            return unsafe { self.datagram(false) };
        }
        loop {
            let state = readiness(self.s);
            if !live(state) {
                return Progress::Failed(WSAENOTSOCK, 0);
            }
            // The connection ending is the end of what MSG_WAITALL waits
            // for: what came before it is the answer.
            if self.done > 0 && state & 0xFFFF_FFFF == 0 && state >> 62 & 1 == 0 {
                return Progress::Done(self.done as u32);
            }
            let connected = state >> 62 & 1 != 0;
            let finished = state >> 61 & 1 != 0;
            if state & 0xFFFF_FFFF == 0 && !finished {
                return if connected { Progress::NotYet } else { Progress::Failed(WSAENOTCONN, 0) };
            }
            // An empty receive is how a program asks to be told that
            // there is something, without giving up a buffer to it: it
            // finishes when there is, and takes nothing.
            if self.total == 0 {
                return Progress::Done(0);
            }
            let room = (self.total - self.done).min(ONE_CALL);
            let block = if self.count == 1 {
                None
            } else {
                match Block::new(room) {
                    Some(b) => Some(b),
                    None => return Progress::Failed(WSAENOBUFS, 0),
                }
            };
            let into = match &block {
                Some(b) => b.0,
                None => unsafe { (*self.buffers).buffer.add(self.done) },
            };
            let how = 1 | (self.peek as u64) << 1;
            let n = unsafe { call_four(SYS_RECV, self.s as u64, into as u64, room as u64, how) };
            let n = match n {
                WOULD_BLOCK => return Progress::NotYet,
                REFUSED if self.done > 0 => 0,
                REFUSED => return Progress::Failed(refusal(self.s), 0),
                n => n as usize,
            };
            if let Some(b) = &block {
                unsafe { spread(self.buffers, self.count, self.done, core::slice::from_raw_parts(b.0, n)) };
            }
            self.done += n;
            if !self.wait_all || n == 0 || self.done >= self.total {
                return Progress::Done(self.done as u32);
            }
        }
    }

    /// The same for a call that is not overlapped: waits, unless the
    /// socket is non-blocking.
    unsafe fn now_or_wait(&mut self) -> Progress {
        let wait = !nonblocking(self.s);
        if self.datagram {
            return unsafe { self.datagram(wait) };
        }
        loop {
            match unsafe { self.attempt() } {
                Progress::NotYet if wait => {
                    // The kernel's own wait takes what comes, so the
                    // look before it is by the readiness word.
                    if let Err(e) = until_readable(self.s) {
                        if self.done > 0 {
                            return Progress::Done(self.done as u32);
                        }
                        return Progress::Failed(e, 0);
                    }
                }
                other => return other,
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
    if received.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    let mut sender = Sender::NOBODY;
    if live(readiness(s)) && kind(s) == Kind::Datagram && !from.is_null() {
        if from_length.is_null()
            || (unsafe { from_length.read_unaligned() } as isize) < size_of::<SockAddrIn>() as isize
        {
            return failed(WSAEFAULT);
        }
        sender = Sender { address: from, length: from_length };
    }
    unsafe { receive(s, buffers, count, received, flags, sender, overlapped, routine) }
}

#[allow(clippy::too_many_arguments)]
unsafe fn receive(
    s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, from: Sender,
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
        || (peek && !overlapped.is_null())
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

    let mut work = Receive { s, buffers, count, total, done: 0, datagram, peek, wait_all, from };
    let progress = if overlapped.is_null() {
        unsafe { work.now_or_wait() }
    } else {
        match unsafe { pending::start(work, overlapped, routine) } {
            Ok(progress) => progress,
            Err(e) => return failed(e),
        }
    };
    let bytes = match progress {
        Progress::Done(bytes) => bytes,
        Progress::NotYet if overlapped.is_null() => return failed(WSAEWOULDBLOCK),
        Progress::NotYet => return failed(WSA_IO_PENDING),
        Progress::Failed(e, _) => return failed(e),
    };
    unsafe {
        *flags = 0;
        if !received.is_null() {
            *received = bytes;
        }
        if !overlapped.is_null() {
            complete(s, overlapped, routine, 0, bytes, GetCurrentThread());
        }
    }
    0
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
            // Winsock words for them. A datagram cut short still says
            // how much of it there is.
            *transferred = (*o).internal_high as u32;
            *flags = 0;
            failed(FAILURES.iter().find(|f| f.1 == status).map_or(WSAEINVAL, |f| f.0));
            return 0;
        }
        *transferred = (*o).internal_high as u32;
        *flags = 0;
    }
    1
}
