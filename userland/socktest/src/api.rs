//! The calls and structures under test, as winsock2.h, mswsock.h and
//! ws2def.h declare them, and the small helpers every group uses.

use core::ffi::c_void;
use core::ptr::{null, null_mut};

pub type Handle = *mut c_void;
pub type Socket = usize;
pub const NONE: Socket = usize::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buf {
    pub length: u32,
    pub at: *mut u8,
}

#[repr(C)]
pub struct Overlapped {
    pub internal: usize,
    pub high: usize,
    pub offset: u64,
    pub event: Handle,
}

impl Overlapped {
    pub const fn with(event: Handle) -> Overlapped {
        Overlapped { internal: 0, high: 0, offset: 0, event }
    }
}

/// WSANETWORKEVENTS.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Events {
    pub bits: i32,
    pub errors: [i32; 10],
}

/// FD_SET with room for four; the count says how many there are.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Set {
    pub count: u32,
    pub list: [Socket; 4],
}

impl Set {
    pub fn of(list: &[Socket]) -> Set {
        let mut s = Set { count: list.len() as u32, list: [0; 4] };
        for (to, from) in s.list.iter_mut().zip(list) {
            *to = *from;
        }
        s
    }

    pub fn is(&self, list: &[Socket]) -> bool {
        self.count as usize == list.len() && self.list.iter().zip(list).all(|(a, b)| a == b)
    }
}

#[repr(C)]
pub struct PollFd {
    pub s: Socket,
    pub asked: i16,
    pub got: i16,
}

/// WSAMSG.
#[repr(C)]
pub struct Message {
    pub name: *mut u8,
    pub name_length: i32,
    pub buffers: *mut Buf,
    pub count: u32,
    pub control: Buf,
    pub flags: u32,
}

#[repr(C)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const CONNECTEX: Guid = Guid(0x25a207b9, 0xddf3, 0x4660, [0x8e, 0xe9, 0x76, 0xe5, 0x8c, 0x74, 0x06, 0x3e]);
pub const ACCEPTEX: Guid = Guid(0xb5367df1, 0xcbac, 0x11cf, [0x95, 0xca, 0x00, 0x80, 0x5f, 0x48, 0xa1, 0x92]);
pub const ACCEPTEXSOCKADDRS: Guid = Guid(0xb5367df2, 0xcbac, 0x11cf, [0x95, 0xca, 0x00, 0x80, 0x5f, 0x48, 0xa1, 0x92]);
pub const DISCONNECTEX: Guid = Guid(0x7fda2e11, 0x8630, 0x436f, [0xa0, 0x31, 0xf5, 0x36, 0xa6, 0xee, 0xc1, 0x57]);
pub const TRANSMITFILE: Guid = Guid(0xb5367df0, 0xcbac, 0x11cf, [0x95, 0xca, 0x00, 0x80, 0x5f, 0x48, 0xa1, 0x92]);
pub const RECVMSG: Guid = Guid(0xf689d7c8, 0x6f1f, 0x436b, [0x8a, 0x53, 0xe5, 0x4f, 0xe3, 0x51, 0xc3, 0x22]);
pub const SENDMSG: Guid = Guid(0xa441e712, 0x754f, 0x43ca, [0x84, 0xa7, 0x0d, 0xee, 0x44, 0xcf, 0x60, 0x6d]);

pub type ConnectEx = unsafe extern "system" fn(Socket, *const u8, i32, *const u8, u32, *mut u32, *mut Overlapped) -> i32;
pub type AcceptEx = unsafe extern "system" fn(Socket, Socket, *mut u8, u32, u32, u32, *mut u32, *mut Overlapped) -> i32;
pub type AcceptAddrs = unsafe extern "system" fn(*const u8, u32, u32, u32, *mut *mut u8, *mut i32, *mut *mut u8, *mut i32);
pub type DisconnectEx = unsafe extern "system" fn(Socket, *mut Overlapped, u32, u32) -> i32;
pub type TransmitFile = unsafe extern "system" fn(Socket, Handle, u32, u32, *mut Overlapped, *const [usize; 4], u32) -> i32;
pub type RecvMsg = unsafe extern "system" fn(Socket, *mut Message, *mut u32, *mut Overlapped, usize) -> i32;
pub type SendMsg = unsafe extern "system" fn(Socket, *const Message, u32, *mut u32, *mut Overlapped, usize) -> i32;

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn WSAStartup(version: u16, data: *mut u8) -> i32;
    pub fn WSAGetLastError() -> i32;
    pub fn WSASetLastError(code: i32);
    pub fn socket(family: i32, kind: i32, protocol: i32) -> Socket;
    pub fn closesocket(s: Socket) -> i32;
    pub fn bind(s: Socket, name: *const u8, length: i32) -> i32;
    pub fn listen(s: Socket, backlog: i32) -> i32;
    pub fn accept(s: Socket, name: *mut u8, length: *mut i32) -> Socket;
    pub fn connect(s: Socket, name: *const u8, length: i32) -> i32;
    pub fn shutdown(s: Socket, how: i32) -> i32;
    pub fn send(s: Socket, at: *const u8, length: i32, flags: i32) -> i32;
    pub fn recv(s: Socket, at: *mut u8, length: i32, flags: i32) -> i32;
    pub fn sendto(s: Socket, at: *const u8, length: i32, flags: i32, to: *const u8, to_length: i32) -> i32;
    pub fn recvfrom(s: Socket, at: *mut u8, length: i32, flags: i32, from: *mut u8, from_length: *mut i32) -> i32;
    pub fn getsockname(s: Socket, name: *mut u8, length: *mut i32) -> i32;
    pub fn getpeername(s: Socket, name: *mut u8, length: *mut i32) -> i32;
    pub fn getsockopt(s: Socket, level: i32, name: i32, value: *mut u8, length: *mut i32) -> i32;
    pub fn setsockopt(s: Socket, level: i32, name: i32, value: *const u8, length: i32) -> i32;
    pub fn ioctlsocket(s: Socket, command: i32, argument: *mut u32) -> i32;
    pub fn select(n: i32, read: *mut Set, write: *mut Set, except: *mut Set, timeout: *const [i32; 2]) -> i32;
    pub fn __WSAFDIsSet(s: Socket, set: *const Set) -> i32;
    pub fn WSAPoll(list: *mut PollFd, count: u32, ms: i32) -> i32;
    pub fn WSAEventSelect(s: Socket, event: Handle, bits: i32) -> i32;
    pub fn WSAEnumNetworkEvents(s: Socket, event: Handle, into: *mut Events) -> i32;
    pub fn WSAIoctl(s: Socket, code: u32, from: *const c_void, from_length: u32, into: *mut c_void, into_length: u32, written: *mut u32, overlapped: *mut Overlapped, routine: usize) -> i32;
    pub fn WSASend(s: Socket, buffers: *const Buf, count: u32, sent: *mut u32, flags: u32, overlapped: *mut Overlapped, routine: usize) -> i32;
    pub fn WSARecv(s: Socket, buffers: *const Buf, count: u32, received: *mut u32, flags: *mut u32, overlapped: *mut Overlapped, routine: usize) -> i32;
    pub fn WSAGetOverlappedResult(s: Socket, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32, flags: *mut u32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn GetStdHandle(which: u32) -> Handle;
    pub fn WriteFile(file: Handle, from: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    pub fn ExitProcess(code: u32) -> !;
    pub fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    pub fn ResetEvent(event: Handle) -> i32;
    pub fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    pub fn CloseHandle(handle: Handle) -> i32;
    pub fn Sleep(ms: u32);
    pub fn GetTickCount64() -> u64;
    pub fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    pub fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, overlapped: *mut *mut Overlapped, ms: u32) -> i32;
    pub fn CreateThread(security: *mut c_void, stack: usize, start: unsafe extern "system" fn(*mut c_void) -> u32, parameter: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    pub fn GetTempPathW(room: u32, into: *mut u16) -> u32;
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle) -> Handle;
}

pub const FD_READ: i32 = 1;
pub const FD_WRITE: i32 = 2;
pub const FD_ACCEPT: i32 = 8;
pub const FD_CONNECT: i32 = 16;
pub const FD_CLOSE: i32 = 32;
pub const FD_ALL: i32 = 0x3FF;
/// Where each event's error is in `Events::errors`.
pub const CONNECT_BIT: usize = 4;
pub const CLOSE_BIT: usize = 5;

pub const SOL_SOCKET: i32 = 0xFFFF;
pub const SO_ERROR: i32 = 0x1007;
pub const SO_TYPE: i32 = 0x1008;
pub const SO_LINGER: i32 = 0x80;
pub const SO_REUSEADDR: i32 = 4;
pub const SO_EXCLUSIVEADDRUSE: i32 = !4;
pub const SO_BROADCAST: i32 = 0x20;
pub const SO_RCVBUF: i32 = 0x1002;
pub const SO_SNDBUF: i32 = 0x1001;
pub const SO_RCVTIMEO: i32 = 0x1006;
pub const SO_ACCEPTCONN: i32 = 2;
pub const SO_CONNECT_TIME: i32 = 0x700C;
pub const SO_UPDATE_ACCEPT_CONTEXT: i32 = 0x700B;
pub const SO_UPDATE_CONNECT_CONTEXT: i32 = 0x7010;

pub const FIONBIO: i32 = 0x8004_667Eu32 as i32;
pub const FIONREAD: i32 = 0x4004_667F;
pub const GET_EXTENSION: u32 = 0xC800_0006;

pub const PENDING: i32 = 997;
pub const ABORTED: i32 = 995;
pub const WSAEACCES: i32 = 10013;
pub const WSAEFAULT: i32 = 10014;
pub const WSAEINVAL: i32 = 10022;
pub const WSAEWOULDBLOCK: i32 = 10035;
pub const WSAEALREADY: i32 = 10037;
pub const WSAENOTSOCK: i32 = 10038;
pub const WSAEDESTADDRREQ: i32 = 10039;
pub const WSAEMSGSIZE: i32 = 10040;
pub const WSAENOPROTOOPT: i32 = 10042;
pub const WSAEOPNOTSUPP: i32 = 10045;
pub const WSAEADDRINUSE: i32 = 10048;
pub const WSAEADDRNOTAVAIL: i32 = 10049;
pub const WSAECONNABORTED: i32 = 10053;
pub const WSAECONNRESET: i32 = 10054;
pub const WSAEISCONN: i32 = 10056;
pub const WSAENOTCONN: i32 = 10057;
pub const WSAESHUTDOWN: i32 = 10058;
pub const WSAETIMEDOUT: i32 = 10060;
pub const WSAECONNREFUSED: i32 = 10061;

pub const HOME: [u8; 4] = [127, 0, 0, 1];

// ---- saying and counting ------------------------------------------------

static mut CHECKS: u32 = 0;
static mut WRONG: u32 = 0;

pub fn say(text: &[u8]) {
    let mut n = 0;
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut n, null_mut()) };
}

pub fn number(v: i64) {
    let mut d = [0u8; 21];
    let mut at = d.len();
    let mut n = v.unsigned_abs();
    loop {
        at -= 1;
        d[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        at -= 1;
        d[at] = b'-';
    }
    say(&d[at..]);
}

pub fn section(name: &str) {
    say(b"socktest: ");
    say(name.as_bytes());
    say(b"\n");
}

/// One check. The value is printed when it is wrong.
pub fn check(ok: bool, what: &str, value: i64) {
    unsafe {
        CHECKS += 1;
        if !ok {
            WRONG += 1;
        }
    }
    say(if ok { b"  ok    " } else { b"  WRONG " });
    say(what.as_bytes());
    if !ok {
        say(b"  [");
        number(value);
        say(b"]");
    }
    say(b"\n");
}

/// A call that must have failed, and with this.
pub fn fails(failed: bool, code: i32, what: &str) {
    let e = unsafe { WSAGetLastError() };
    check(failed && e == code, what, if failed { e as i64 } else { 0 });
}

pub fn finish() -> ! {
    unsafe {
        let (all, wrong) = ((&raw const CHECKS).read(), (&raw const WRONG).read());
        if wrong == 0 {
            say(b"socktest: all ");
            number(all as i64);
            say(b" checks passed\n");
            ExitProcess(0);
        }
        say(b"socktest: ");
        number(wrong as i64);
        say(b" of ");
        number(all as i64);
        say(b" checks FAILED\n");
        ExitProcess(100 + wrong.min(100));
    }
}

// ---- helpers ------------------------------------------------------------

pub fn name(ip: [u8; 4], port: u16) -> [u8; 16] {
    let p = port.to_be_bytes();
    [2, 0, p[0], p[1], ip[0], ip[1], ip[2], ip[3], 0, 0, 0, 0, 0, 0, 0, 0]
}

pub fn port_of(n: &[u8; 16]) -> u16 {
    u16::from_be_bytes([n[2], n[3]])
}

pub fn stream() -> Socket {
    unsafe { socket(2, 1, 6) }
}

pub fn datagram() -> Socket {
    unsafe { socket(2, 2, 17) }
}

pub fn event() -> Handle {
    unsafe { CreateEventW(null_mut(), 1, 0, null()) }
}

pub fn is_set(e: Handle) -> bool {
    unsafe { WaitForSingleObject(e, 0) == 0 }
}

pub fn nonblocking(s: Socket, on: bool) -> i32 {
    let mut v = on as u32;
    unsafe { ioctlsocket(s, FIONBIO, &mut v) }
}

pub fn bind_to(s: Socket, port: u16) -> i32 {
    unsafe { bind(s, name(HOME, port).as_ptr(), 16) }
}

/// The socket's own port.
pub fn own(s: Socket) -> u16 {
    let mut n = [0u8; 16];
    let mut l = 16;
    unsafe { getsockname(s, n.as_mut_ptr(), &mut l) };
    port_of(&n)
}

/// A listener on a port of 127.0.0.1 it was given.
pub fn listener() -> (Socket, u16) {
    let s = stream();
    let r = unsafe { [bind_to(s, 0), listen(s, 5)] };
    check(s != NONE && r == [0, 0] && own(s) != 0, "a listener on 127.0.0.1, on a port it was given", own(s) as i64);
    (s, own(s))
}

/// Two connected streams, both blocking: the one that connected and the
/// one that was accepted.
pub fn pair() -> (Socket, Socket) {
    unsafe {
        let l = stream();
        bind_to(l, 0);
        listen(l, 5);
        let a = stream();
        let r = connect(a, name(HOME, own(l)).as_ptr(), 16);
        let b = accept(l, null_mut(), null_mut());
        if r != 0 || b == NONE {
            check(false, "a connected pair", WSAGetLastError() as i64);
        }
        closesocket(l);
        (a, b)
    }
}

pub fn put(s: Socket, text: &[u8]) -> i32 {
    unsafe { send(s, text.as_ptr(), text.len() as i32, 0) }
}

pub fn get(s: Socket, into: &mut [u8]) -> i32 {
    unsafe { recv(s, into.as_mut_ptr(), into.len() as i32, 0) }
}

/// Waits for the event and says what it was set for, or with nothing in
/// it when it was not set in that time.
pub fn news(s: Socket, e: Handle, ms: u32) -> Events {
    let mut ev = Events { bits: 0, errors: [0; 10] };
    unsafe {
        if WaitForSingleObject(e, ms) == 0 {
            WSAEnumNetworkEvents(s, e, &mut ev);
        }
    }
    ev
}

/// The same, gathered until all of `want` has come or the time is up:
/// events that belong together need not come together.
pub fn gather(s: Socket, e: Handle, want: i32, ms: u32) -> Events {
    let mut all = Events { bits: 0, errors: [0; 10] };
    let began = unsafe { GetTickCount64() };
    loop {
        let ev = news(s, e, 50);
        for i in 0..10 {
            if ev.bits & 1 << i != 0 {
                all.errors[i] = ev.errors[i];
            }
        }
        all.bits |= ev.bits;
        if all.bits & want == want || unsafe { GetTickCount64() } - began > ms as u64 {
            return all;
        }
    }
}

pub fn option(s: Socket, name: i32) -> i32 {
    let mut v = -1i32;
    let mut l = 4;
    if unsafe { getsockopt(s, SOL_SOCKET, name, &raw mut v as *mut u8, &mut l) } != 0 {
        return -1;
    }
    v
}

pub fn set_option(s: Socket, name: i32, value: i32) -> i32 {
    unsafe { setsockopt(s, SOL_SOCKET, name, &raw const value as *const u8, 4) }
}

/// Makes a close say so with a reset.
pub fn abortive(s: Socket) -> i32 {
    let linger = [1u16, 0];
    unsafe { setsockopt(s, SOL_SOCKET, SO_LINGER, linger.as_ptr() as *const u8, 4) }
}

/// An extension function, or null.
pub fn extension(s: Socket, id: &Guid) -> *const c_void {
    let mut f: *const c_void = null();
    let mut n = 0;
    let r = unsafe {
        WSAIoctl(s, GET_EXTENSION, id as *const Guid as *const c_void, 16, &raw mut f as *mut c_void, 8, &mut n, null_mut(), 0)
    };
    if r != 0 || n != 8 { null() } else { f }
}

pub fn finished(s: Socket, o: &mut Overlapped, ms: u32) -> (i32, u32) {
    let (mut n, mut flags) = (0, 0);
    unsafe {
        if WaitForSingleObject(o.event, ms) != 0 {
            return (-1, 0);
        }
        if WSAGetOverlappedResult(s, o, &mut n, 0, &mut flags) == 0 {
            return (WSAGetLastError(), n);
        }
    }
    (0, n)
}
