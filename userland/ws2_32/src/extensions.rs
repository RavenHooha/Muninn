//! `WSAIoctl`, and the functions that are had by asking it for them:
//! ConnectEx, AcceptEx, GetAcceptExSockaddrs, DisconnectEx,
//! TransmitFile, WSARecvMsg and WSASendMsg.
//!
//! `WSAIoctl` used to say it had succeeded whatever it was asked, and
//! write nothing: a program that asked for ConnectEx then called through
//! whatever its pointer had held. Every code here is now either done or
//! refused with WSAEOPNOTSUPP.
//!
//! The functions are operations like any other (pending.rs): they finish
//! at once if they can, and otherwise return WSA_IO_PENDING and finish
//! later. What Microsoft requires of them is required - a socket bound
//! before ConnectEx, one that is not before AcceptEx - and what Windows
//! 11 answered to doing it wrong is what is answered here.

use core::ffi::c_void;
use core::mem::offset_of;

use crate::kernel::*;
use crate::options::{blocking, waiting, FIONBIO, FIONREAD, SIOCATMARK};
use crate::pending::{self, Asked, End, Work};
use crate::records::{lock, settle, Held};
use crate::scatter::{
    array, receive, report, transmit, Block, CompletionRoutine, Overlapped, Progress, Receive, Send, Sender,
};
use crate::sockets::{pack, unpack, NAME};
use crate::{failed, GetLastError, WsaBuf};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ReadFile(
        file: *mut c_void, into: *mut u8, length: u32, read: *mut u32, overlapped: *mut Overlapped,
    ) -> i32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;

/// A GUID as the sixteen bytes it is in memory.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// The family AcceptEx, GetAcceptExSockaddrs and TransmitFile share.
const CBAC: [u8; 8] = [0x95, 0xCA, 0x00, 0x80, 0x5F, 0x48, 0xA1, 0x92];

/// The function of a GUID (mswsock.h), or None for one there is not.
fn function(id: &[u8; 16]) -> Option<usize> {
    let functions = [
        (guid(0x25A2_07B9, 0xDDF3, 0x4660, [0x8E, 0xE9, 0x76, 0xE5, 0x8C, 0x74, 0x06, 0x3E]), ConnectEx as *const c_void),
        (guid(0xB536_7DF1, 0xCBAC, 0x11CF, CBAC), AcceptEx as *const c_void),
        (guid(0xB536_7DF2, 0xCBAC, 0x11CF, CBAC), GetAcceptExSockaddrs as *const c_void),
        (guid(0x7FDA_2E11, 0x8630, 0x436F, [0xA0, 0x31, 0xF5, 0x36, 0xA6, 0xEE, 0xC1, 0x57]), DisconnectEx as *const c_void),
        (guid(0xB536_7DF0, 0xCBAC, 0x11CF, CBAC), TransmitFile as *const c_void),
        (guid(0xF689_D7C8, 0x6F1F, 0x436B, [0x8A, 0x53, 0xE5, 0x4F, 0xE3, 0x51, 0xC3, 0x22]), WSARecvMsg as *const c_void),
        (guid(0xA441_E712, 0x754F, 0x43CA, [0x84, 0xA7, 0x0D, 0xEE, 0x44, 0xCF, 0x60, 0x6D]), WSASendMsg as *const c_void),
    ];
    functions.iter().find(|f| f.0 == *id).map(|f| f.1 as usize)
}

const SIO_GET_EXTENSION_FUNCTION_POINTER: u32 = 0xC800_0006;
const SIO_ROUTING_INTERFACE_QUERY: u32 = 0xC800_0014;
const SIO_BASE_HANDLE: u32 = 0x4800_0022;
const SIO_KEEPALIVE_VALS: u32 = 0x9800_0004;
const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
const SIO_UDP_NETRESET: u32 = 0x9800_000F;
const SIO_LOOPBACK_FAST_PATH: u32 = 0x9800_0010;

/// Nothing asked here takes any time, so with an OVERLAPPED it is an
/// operation that finished at once.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn WSAIoctl(
    s: usize, code: u32, from: *const u8, from_length: u32, into: *mut u8, into_length: u32, written: *mut u32,
    overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return failed(e),
    };
    if written.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    // Words in and an answer out, each only if there is that much room.
    let given = |n: u32| if from.is_null() || from_length < 4 * (n + 1) {
        Err(WSAEFAULT)
    } else {
        Ok(unsafe { (from as *const u32).add(n as usize).read_unaligned() })
    };
    let answer = |bytes: &[u8]| {
        if into.is_null() || (into_length as usize) < bytes.len() {
            return Err(WSAEFAULT);
        }
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), into, bytes.len()) };
        Ok(bytes.len() as u32)
    };
    let r = (|| match code {
        FIONBIO => blocking(s, &state, given(0)? != 0).map(|_| 0),
        FIONREAD => answer(&waiting(&state).to_ne_bytes()),
        // Whether all urgent data has been read: there never is any.
        SIOCATMARK => answer(&1u32.to_ne_bytes()),
        SIO_GET_EXTENSION_FUNCTION_POINTER => {
            given(3)?;
            let id = unsafe { (from as *const [u8; 16]).read_unaligned() };
            answer(&function(&id).ok_or(WSAEINVAL)?.to_ne_bytes())
        }
        // Nothing is ever layered over a socket here.
        SIO_BASE_HANDLE => answer(&s.to_ne_bytes()),
        SIO_KEEPALIVE_VALS if state.stream() => {
            let (on, after, every) = (given(0)?, given(1)?, given(2)?);
            if on != 0 {
                set(s, SET_KEEP_AFTER, after as u64)?;
                set(s, SET_KEEP_EVERY, every as u64)?;
            }
            set(s, SET_KEEP, on as u64).map(|_| 0)
        }
        // Whether a datagram that found nobody is reported by the next
        // receive.
        SIO_UDP_CONNRESET if !state.stream() => set(s, SET_NOBODY_TOLD, (given(0)? != 0) as u64).map(|_| 0),
        // The same of one whose time ran out on the way, which is not
        // reported here, and can only be left so.
        SIO_UDP_NETRESET if !state.stream() && given(0)? == 0 => Ok(0),
        // There is no slower path between two sockets of this machine.
        SIO_LOOPBACK_FAST_PATH if state.stream() => given(0).map(|_| 0),
        // The address of this machine's that a destination is reached
        // from.
        SIO_ROUTING_INTERFACE_QUERY => {
            let (to, _) = unsafe { unpack(from as *const c_void, from_length as i32) }?;
            if into.is_null() || into_length < NAME as u32 {
                return Err(WSAEFAULT);
            }
            let ours = (unsafe { call(SYS_NETINFO, 0, 0, 0) } as u32).to_be_bytes();
            let us = if to[0] == 127 { [127, 0, 0, 1] } else { ours };
            unsafe { pack(into as *mut c_void, core::ptr::null_mut(), (us, 0)) };
            Ok(NAME as u32)
        }
        _ => Err(WSAEOPNOTSUPP),
    })();
    unsafe { report(s, r.map(Progress::Done), written, overlapped, routine) }
}

/// What a function that says TRUE for finished, and FALSE for all else,
/// says of an operation.
unsafe fn truth(s: usize, progress: Result<Progress, u32>, bytes: *mut u32, overlapped: *mut Overlapped) -> i32 {
    (unsafe { report(s, progress, bytes, overlapped, None) } == 0) as i32
}

fn refuse(code: u32) -> i32 {
    failed(code);
    0
}

// ---- connecting ---------------------------------------------------------

pub struct Connect {
    s: usize,
    id: u32,
    /// What goes with it, once it is made.
    first: Send,
}

impl Connect {
    pub unsafe fn attempt(&mut self, held: &mut Held) -> Progress {
        let state = match state(self.s) {
            Ok(state) => state,
            Err(e) => return Progress::Failed(e, 0),
        };
        if state.is(CONNECTING) {
            return Progress::NotYet;
        }
        if state.failed() != 0 {
            return Progress::Failed(state.failed(), 0);
        }
        if self.first.done == 0 && let Some(r) = held.find(self.id) {
            r.without_context = true;
        }
        if self.first.total == 0 { Progress::Done(0) } else { unsafe { self.first.attempt() } }
    }
}

/// Connects, and sends what is to go first. The socket has to have been
/// bound. Until SO_UPDATE_CONNECT_CONTEXT is set it can be sent on and
/// received from, and `getpeername` and `shutdown` say it is not
/// connected.
unsafe extern "win64" fn ConnectEx(
    s: usize, name: *const c_void, length: i32, first: *mut u8, first_length: u32, sent: *mut u32,
    overlapped: *mut Overlapped,
) -> i32 {
    if overlapped.is_null() {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let r = (|| {
        let state = state(s)?;
        let (ip, port) = unsafe { unpack(name, length) }?;
        if !state.stream() || !state.is(BOUND) {
            return Err(WSAEINVAL);
        }
        lock().record(state.id()).ok_or(WSAENOBUFS)?.without_context = false;
        match try_call(SYS_CONNECT, [s as u64, u32::from_be_bytes(ip) as u64, port as u64, NOWAIT, 0, 0]) {
            Ok(_) | Err(WSAEWOULDBLOCK) => {}
            Err(e) => return Err(e),
        }
        let total = if first.is_null() { 0 } else { first_length as usize };
        let buffers = [WsaBuf { length: total as u32, buffer: first }];
        let asked = Asked { s, id: state.id(), buffers: &buffers, overlapped, routine: None };
        let work = |buffers| {
            let to = by_number(state.id());
            Work::Connect(Connect { s: to, id: state.id(), first: Send { s: to, buffers, count: 1, total, done: 0 } })
        };
        unsafe { pending::start(asked, work) }
    })();
    unsafe { truth(s, r, sent, overlapped) }
}

// ---- accepting ----------------------------------------------------------

pub struct Accept {
    listener: usize,
    to: usize,
    pub to_id: u32,
    /// The first data, in the one buffer of this array, and the two
    /// addresses after it.
    buffers: *const WsaBuf,
    ours: u32,
}

/// The least an address is given: the documentation wants sixteen bytes
/// more than the largest there is.
const ADDRESS_ROOM: u32 = NAME as u32 + 16;

impl Accept {
    pub unsafe fn attempt(&mut self, held: &mut Held) -> Progress {
        match try_call(SYS_ACCEPTINTO, [self.listener as u64, self.to as u64, 0, 0, 0, 0]) {
            Ok(_) => {}
            Err(WSAEWOULDBLOCK) => return Progress::NotYet,
            Err(e) => return Progress::Failed(e, 0),
        }
        if let Some(r) = held.find(self.to_id) {
            r.without_context = true;
        }
        unsafe {
            let data = &*self.buffers;
            if let Ok(state) = state(self.to) {
                let at = data.buffer.add(data.length as usize);
                if self.ours >= NAME as u32 {
                    pack(at as *mut c_void, core::ptr::null_mut(), state.local());
                }
                pack(at.add(self.ours as usize) as *mut c_void, core::ptr::null_mut(), state.peer());
            }
            if data.length == 0 {
                return Progress::Done(0);
            }
            Progress::Becomes(self.to_id, Work::Receive(Receive {
                s: self.to,
                buffers: self.buffers,
                count: 1,
                total: data.length as usize,
                done: 0,
                datagram: false,
                peek: false,
                wait_all: false,
                from: Sender::NOBODY,
            }))
        }
    }
}

/// Accepts the next connection to a listener as the socket given, which
/// has to be one that is neither bound nor connected; with room for
/// data, finishes when the first of it has come. A null address is for
/// no listener.
unsafe extern "win64" fn AcceptEx(
    listener: usize, to: usize, out: *mut u8, data: u32, ours: u32, theirs: u32, received: *mut u32,
    overlapped: *mut Overlapped,
) -> i32 {
    if overlapped.is_null() {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let r = (|| {
        let (from, target) = (state(listener)?, state(to)?);
        if !from.is(LISTENING) || !target.stream() || target.is(BOUND | PEER | LISTENING) || theirs < ADDRESS_ROOM {
            return Err(WSAEINVAL);
        }
        if out.is_null() {
            return Err(WSAEFAULT);
        }
        lock().record(target.id()).ok_or(WSAENOBUFS)?;
        let buffers = [WsaBuf { length: data, buffer: out }];
        let asked = Asked { s: listener, id: from.id(), buffers: &buffers, overlapped, routine: None };
        let work = |buffers| Work::Accept(Accept {
            listener: by_number(from.id()), to: by_number(target.id()), to_id: target.id(), buffers, ours,
        });
        unsafe { pending::start(asked, work) }
    })();
    unsafe { truth(listener, r, received, overlapped) }
}

/// Where in AcceptEx's buffer the two addresses are.
#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn GetAcceptExSockaddrs(
    out: *mut u8, data: u32, ours: u32, _theirs: u32, local: *mut *mut u8, local_length: *mut i32,
    remote: *mut *mut u8, remote_length: *mut i32,
) {
    unsafe {
        let at = out.add(data as usize);
        for (to, length, at) in [(local, local_length, at), (remote, remote_length, at.add(ours as usize))] {
            if !to.is_null() {
                *to = at;
            }
            if !length.is_null() {
                *length = NAME;
            }
        }
    }
}

// ---- disconnecting ------------------------------------------------------

const TF_DISCONNECT: u32 = 1;
const TF_REUSE_SOCKET: u32 = 2;

/// The kernel's way to end a connection: both directions, or the socket
/// taken from it, to be connected or accepted into anew.
fn ending(reuse: bool) -> u64 {
    if reuse { 4 } else { 3 }
}

/// Ends the connection once all that was sent has arrived.
unsafe extern "win64" fn DisconnectEx(s: usize, overlapped: *mut Overlapped, flags: u32, reserved: u32) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return refuse(e),
    };
    if !state.stream() || !state.is(CONNECTED) {
        return refuse(WSAENOTCONN);
    }
    if reserved != 0 || flags & !TF_REUSE_SOCKET != 0 {
        return refuse(WSAEINVAL);
    }
    let asked = Asked { s, id: state.id(), buffers: &[], overlapped, routine: None };
    let work = |_| Work::End(End { s: by_number(state.id()), how: ending(flags != 0), drained: true, bytes: 0 });
    let r = unsafe {
        if overlapped.is_null() { Ok(pending::start_and_wait(asked, work)) } else { pending::start(asked, work) }
    };
    unsafe { truth(s, r, core::ptr::null_mut(), overlapped) }
}

// ---- sending a file -----------------------------------------------------

/// TRANSMIT_FILE_BUFFERS: what goes before the file and after it.
#[repr(C)]
pub struct Around {
    head: *mut u8,
    head_length: u32,
    tail: *mut u8,
    tail_length: u32,
}

/// How much of the file is read at a time.
const PIECE: usize = 64 << 10;

pub struct Transmit {
    s: usize,
    id: u32,
    file: *mut c_void,
    /// Where in the file the next piece is; None is wherever its handle
    /// stands.
    at: Option<u64>,
    left: u64,
    piece: Block,
    /// What is being sent: 0 the head, then a piece of the file (1) and
    /// one after it until there are no more, then the tail (2).
    stage: u8,
    sending: Send,
    /// The piece as the array of one buffer a send takes.
    part: WsaBuf,
    around: *const WsaBuf,
    gone: u32,
    end: Option<u64>,
}

impl Transmit {
    /// The next piece of the file; empty at its end.
    unsafe fn read(&mut self) -> Result<u32, u32> {
        const ERROR_HANDLE_EOF: u32 = 38;
        let want = self.left.min(PIECE as u64) as u32;
        if self.file.is_null() || want == 0 {
            return Ok(0);
        }
        let mut n = 0;
        // The low bit keeps this out of a completion port the file may
        // have.
        let mut from = Overlapped::with(1 as *mut c_void);
        let ok = unsafe {
            let from = match self.at {
                Some(at) => {
                    from.offset = at;
                    &raw mut from
                }
                None => core::ptr::null_mut(),
            };
            ReadFile(self.file, self.piece.0, want, &mut n, from)
        };
        if ok == 0 {
            return match unsafe { GetLastError() } {
                ERROR_HANDLE_EOF => Ok(0),
                e => Err(e),
            };
        }
        self.at = self.at.map(|at| at + n as u64);
        self.left -= n as u64;
        Ok(n)
    }

    pub unsafe fn attempt(&mut self) -> Progress {
        loop {
            if self.sending.done < self.sending.total {
                // The array is in this, which may have been moved since.
                if self.stage == 1 {
                    self.sending.buffers = &self.part;
                }
                match unsafe { self.sending.attempt() } {
                    Progress::Done(_) => self.gone += self.sending.total as u32,
                    Progress::Failed(e, _) => return Progress::Failed(e, self.gone),
                    waiting => return waiting,
                }
            }
            match self.stage {
                0 | 1 => {
                    let n = match unsafe { self.read() } {
                        Ok(n) => n,
                        Err(e) => return Progress::Failed(e, self.gone),
                    };
                    if n > 0 {
                        self.stage = 1;
                        self.part = WsaBuf { length: n, buffer: self.piece.0 };
                    } else {
                        self.stage = 2;
                        self.sending.buffers = unsafe { self.around.add(1) };
                    }
                    self.sending.done = 0;
                    self.sending.total = if n > 0 { n as usize } else { unsafe { (*self.sending.buffers).length as usize } };
                }
                _ => {
                    let Some(how) = self.end else { return Progress::Done(self.gone) };
                    let end = End { s: self.s, how, drained: true, bytes: self.gone };
                    return Progress::Becomes(self.id, Work::End(end));
                }
            }
        }
    }
}

/// Sends a file, or part of one from where the OVERLAPPED says, with
/// something before it and after it, and ends the connection behind it
/// if that is asked. The other flags are about which of Windows' threads
/// do the work and are of no account here.
unsafe extern "win64" fn TransmitFile(
    s: usize, file: *mut c_void, bytes: u32, _at_a_time: u32, overlapped: *mut Overlapped, around: *const Around,
    flags: u32,
) -> i32 {
    let state = match state(s) {
        Ok(state) => state,
        Err(e) => return refuse(e),
    };
    if !state.stream() || !state.is(CONNECTED) {
        return refuse(WSAENOTCONN);
    }
    let around = if around.is_null() {
        Around { head: core::ptr::null_mut(), head_length: 0, tail: core::ptr::null_mut(), tail_length: 0 }
    } else {
        unsafe { around.read() }
    };
    let buffers = [
        WsaBuf { length: around.head_length, buffer: around.head },
        WsaBuf { length: around.tail_length, buffer: around.tail },
    ];
    let Some(piece) = Block::new(PIECE) else { return refuse(WSAENOBUFS) };
    let asked = Asked { s, id: state.id(), buffers: &buffers, overlapped, routine: None };
    let work = |around: *const WsaBuf| {
        let to = by_number(state.id());
        Work::Transmit(Transmit {
            s: to,
            id: state.id(),
            file,
            at: unsafe { overlapped.as_ref() }.map(|o| o.offset),
            left: if bytes == 0 { u64::MAX } else { bytes as u64 },
            piece,
            stage: 0,
            sending: Send { s: to, buffers: around, count: 1, total: buffers[0].length as usize, done: 0 },
            part: WsaBuf { length: 0, buffer: core::ptr::null_mut() },
            around,
            gone: 0,
            end: (flags & (TF_DISCONNECT | TF_REUSE_SOCKET) != 0).then(|| ending(flags & TF_REUSE_SOCKET != 0)),
        })
    };
    let r = unsafe {
        if overlapped.is_null() { Ok(pending::start_and_wait(asked, work)) } else { pending::start(asked, work) }
    };
    unsafe { truth(s, r, core::ptr::null_mut(), overlapped) }
}

// ---- messages -----------------------------------------------------------

/// WSAMSG: the buffers, the other end's address, and what is called
/// control data - which address a datagram was sent to, how it was
/// marked. There is none of that here: the options that ask for it are
/// refused (options.rs), and a receive says that it got none.
#[repr(C)]
pub struct Message {
    name: *mut c_void,
    name_length: i32,
    buffers: *mut WsaBuf,
    count: u32,
    control: WsaBuf,
    flags: u32,
}

/// `WSARecvFrom` by another name, for datagram sockets only.
unsafe extern "win64" fn WSARecvMsg(
    s: usize, message: *mut Message, received: *mut u32, overlapped: *mut Overlapped,
    routine: Option<CompletionRoutine>,
) -> i32 {
    match state(s) {
        Err(e) => return failed(e),
        Ok(state) if state.stream() => return failed(WSAEOPNOTSUPP),
        Ok(_) => {}
    }
    if message.is_null() || received.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    unsafe {
        let at = |offset: usize| (message as *mut u8).add(offset) as *mut u32;
        let m = &*message;
        if !m.name.is_null() && m.name_length < NAME {
            return failed(WSAEFAULT);
        }
        let flags = at(offset_of!(Message, flags));
        let from = Sender {
            address: m.name,
            length: at(offset_of!(Message, name_length)) as *mut i32,
            flags,
            control: at(offset_of!(Message, control)),
        };
        receive(s, m.buffers, m.count, received, flags, from, overlapped, routine)
    }
}

/// `WSASendTo` by another name, for datagram sockets only. Control data
/// asks for something of the datagram that would not be done.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSASendMsg(
    s: usize, message: *const Message, flags: u32, sent: *mut u32, overlapped: *mut Overlapped,
    routine: Option<CompletionRoutine>,
) -> i32 {
    match state(s) {
        Err(e) => return failed(e),
        Ok(state) if state.stream() => return failed(WSAEOPNOTSUPP),
        Ok(_) => {}
    }
    if message.is_null() || sent.is_null() && overlapped.is_null() {
        return failed(WSAEFAULT);
    }
    unsafe {
        let m = &*message;
        if m.control.length != 0 {
            return failed(WSAEOPNOTSUPP);
        }
        let to = if m.name.is_null() {
            None
        } else {
            match unpack(m.name, m.name_length) {
                Ok(to) => Some(to),
                Err(e) => return failed(e),
            }
        };
        transmit(s, array(m.buffers, m.count).as_ptr(), m.count, sent, flags, to, overlapped, routine)
    }
}

/// Ends receiving, with "disconnect data" for a protocol that has any,
/// which TCP does not.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSARecvDisconnect(s: usize, data: *mut WsaBuf) -> i32 {
    if !data.is_null() && unsafe { (*data).length } != 0 {
        return failed(if is_socket(s) { WSAENOPROTOOPT } else { WSAENOTSOCK });
    }
    let r = crate::sockets::shutdown(s, 0);
    settle(s);
    r
}
