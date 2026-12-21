//! `ws2_32.dll`: Winsock, over this project's own sockets.
//!
//! This file used to be thirty refusals, with a note saying it should be
//! deleted rather than extended once there was a network stack. There is
//! one now, so it was.
//!
//! Nothing of Winsock reaches the kernel. A `SOCKET` here is a kernel
//! socket handle, a `sockaddr_in` is unpacked on this side, and the
//! errors are Winsock's numbers translated from a refusal. The Linux
//! socket calls reach the same sockets by their own route, and neither
//! API's shape is visible from the other - which is the whole reason the
//! stack is in the kernel rather than in either of these.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetLastError() -> u32;
}

// The shim's own functions, which no Windows import library knows -
// named straight into the DLL the loader resolves against.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_net_watch(socket: u64, window: u64, message: u32, events: u32);
    fn muninn_net_rearm(socket: u64);
    fn muninn_log(text: *const u8, len: u64);
}

/// A line on the log: parts, with a number after each part that has one.
fn say(parts: &[&[u8]], numbers: &[u64]) {
    let mut line = [0u8; 256];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() {
                line[n] = c;
                n += 1;
            }
        }
    };
    put(b"ws2_32: ");
    for (i, part) in parts.iter().enumerate() {
        put(part);
        if let Some(&v) = numbers.get(i) {
            let mut d = [0u8; 20];
            let mut k = d.len();
            let mut v = v;
            loop {
                k -= 1;
                d[k] = b'0' + (v % 10) as u8;
                v /= 10;
                if v == 0 { break; }
            }
            put(&d[k..]);
        }
    }
    unsafe { muninn_log(line.as_ptr(), n as u64) };
}

const SYS_SOCKREADY: u64 = 53;

/// A system call with a fourth argument, in r10.
unsafe fn call_four(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}
const WOULD_BLOCK: u64 = u64::MAX - 1;
const WSAEWOULDBLOCK: u32 = 10035;

/// Sockets a program has made non-blocking - by FIONBIO, or by asking
/// for events, which on Windows makes a socket non-blocking as a side
/// effect. By the socket's slot, which is its low byte.
static mut NONBLOCKING: [bool; 256] = [false; 256];

fn nonblocking(s: usize) -> bool {
    unsafe { (&raw const NONBLOCKING as *const bool).add(s & 0xFF).read() }
}

fn set_nonblocking(s: usize, on: bool) {
    unsafe { (&raw mut NONBLOCKING as *mut bool).add(s & 0xFF).write(on) }
}

// The calls this library is made of.
const SYS_SOCKET: u64 = 39;
const SYS_CONNECT: u64 = 40;
const SYS_SEND: u64 = 41;
const SYS_RECV: u64 = 42;
const SYS_SHUT: u64 = 43;
const SYS_RESOLVE: u64 = 44;
const SYS_BIND: u64 = 45;
const SYS_LISTEN: u64 = 46;
const SYS_ACCEPT: u64 = 47;
const SYS_NETINFO: u64 = 48;

const REFUSED: u64 = u64::MAX;

/// Winsock's numbers for the few things that can go wrong here.
const WSAENETDOWN: u32 = 10050;
const WSAECONNREFUSED: u32 = 10061;
const WSAEINVAL: u32 = 10022;
const WSAHOST_NOT_FOUND: u32 = 11001;

const SOCKET_ERROR: i32 = -1;
const INVALID_SOCKET: usize = usize::MAX;

#[inline(always)]
unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

fn failed(code: u32) -> i32 {
    unsafe { SetLastError(code) };
    SOCKET_ERROR
}

/// `sockaddr_in`, which is what every one of these takes.
#[repr(C)]
struct SockAddrIn {
    family: u16,
    /// Network order, which is why nothing here looks at it directly.
    port: u16,
    address: [u8; 4],
    zero: [u8; 8],
}

/// Reads one, refusing anything that is not IPv4 or is too short.
unsafe fn unpack(at: *const c_void, length: i32) -> Option<([u8; 4], u16)> {
    if at.is_null() || length < 8 {
        return None;
    }
    let a = at as *const SockAddrIn;
    unsafe {
        if (*a).family != 2 {
            return None;
        }
        Some(((*a).address, u16::from_be((*a).port)))
    }
}

// ---- starting and stopping -------------------------------------------

/// `WSAStartup`. Fills in the version block and says yes.
///
/// A program checks the version it is handed back, so this reports the
/// one it asked for rather than the one it would prefer - which is what
/// Windows does and what the field is for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAStartup(wanted: u16, data: *mut u8) -> i32 {
    if data.is_null() {
        return failed(WSAEINVAL) ;
    }
    unsafe {
        (data as *mut u16).write_unaligned(wanted);
        (data.add(2) as *mut u16).write_unaligned(wanted);
        // The description and status strings, which a program may print.
        let description = b"Muninn sockets\0";
        core::ptr::copy_nonoverlapping(description.as_ptr(), data.add(4), description.len());
        let status = b"running\0";
        core::ptr::copy_nonoverlapping(status.as_ptr(), data.add(4 + 257), status.len());
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSACleanup() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAGetLastError() -> i32 {
    unsafe { GetLastError() as i32 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSASetLastError(code: u32) {
    unsafe { SetLastError(code) }
}

// ---- the sockets themselves ------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn socket(family: i32, kind: i32, _protocol: i32) -> usize {
    if family != 2 {
        failed(WSAEINVAL);
        return INVALID_SOCKET;
    }
    // SOCK_STREAM is 1, SOCK_DGRAM is 2.
    let stream = match kind {
        1 => 1u64,
        2 => 0u64,
        _ => {
            failed(WSAEINVAL);
            return INVALID_SOCKET;
        }
    };
    match unsafe { call(SYS_SOCKET, stream, 0, 0) } {
        REFUSED => {
            failed(WSAENETDOWN);
            INVALID_SOCKET
        }
        handle => handle as usize,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSASocketA(
    family: i32, kind: i32, protocol: i32, _info: *mut c_void, _group: u32, _flags: u32,
) -> usize {
    socket(family, kind, protocol)
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSASocketW(
    family: i32, kind: i32, protocol: i32, _info: *mut c_void, _group: u32, _flags: u32,
) -> usize {
    socket(family, kind, protocol)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn connect(s: usize, name: *const c_void, length: i32) -> i32 {
    let Some((ip, port)) = (unsafe { unpack(name, length) }) else {
        return failed(WSAEINVAL);
    };
    let address = u32::from_be_bytes(ip) as u64;
    say(&[b"connect to ", b".", b".", b".", b" port "],
        &[ip[0] as u64, ip[1] as u64, ip[2] as u64, ip[3] as u64, port as u64]);
    match unsafe { call(SYS_CONNECT, s as u64, address, port as u64) } {
        REFUSED => {
            say(&[b"connect refused"], &[]);
            failed(WSAECONNREFUSED)
        }
        _ => {
            say(&[b"connected"], &[]);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn bind(s: usize, name: *const c_void, length: i32) -> i32 {
    let Some((_, port)) = (unsafe { unpack(name, length) }) else {
        return failed(WSAEINVAL);
    };
    match unsafe { call(SYS_BIND, s as u64, port as u64, 0) } {
        REFUSED => failed(WSAEINVAL),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn listen(s: usize, _backlog: i32) -> i32 {
    match unsafe { call(SYS_LISTEN, s as u64, 0, 0) } {
        REFUSED => failed(WSAEINVAL),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn accept(
    s: usize, address: *mut c_void, length: *mut i32,
) -> usize {
    match unsafe { call(SYS_ACCEPT, s as u64, 0, 0) } {
        REFUSED => {
            failed(WSAENETDOWN);
            INVALID_SOCKET
        }
        handle => {
            // Who arrived, if they asked.
            if !address.is_null() && !length.is_null() && unsafe { *length } >= 16 {
                unsafe {
                    let a = address as *mut SockAddrIn;
                    (*a).family = 2;
                    (*a).port = 0;
                    (*a).address = [0; 4];
                    (*a).zero = [0; 8];
                    *length = 16;
                }
            }
            handle as usize
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn send(s: usize, buffer: *const u8, length: i32, _flags: i32) -> i32 {
    if buffer.is_null() || length < 0 {
        return failed(WSAEINVAL);
    }
    let sent = unsafe { call(SYS_SEND, s as u64, buffer as u64, length as u64) };
    match sent {
        REFUSED => failed(WSAENETDOWN),
        n => n as i32,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn recv(s: usize, buffer: *mut u8, length: i32, flags: i32) -> i32 {
    if buffer.is_null() || length < 0 {
        return failed(WSAEINVAL);
    }
    // Having received, the program may be told about the next data.
    unsafe { muninn_net_rearm(s as u64) };
    const MSG_PEEK: i32 = 2;
    let wait = (if nonblocking(s) { 1 } else { 0 }) | (if flags & MSG_PEEK != 0 { 2 } else { 0 });
    let got = unsafe { call_four(SYS_RECV, s as u64, buffer as u64, length as u64, wait) };
    match got {
        WOULD_BLOCK => failed(WSAEWOULDBLOCK),
        REFUSED => failed(WSAENETDOWN),
        n => n as i32,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn sendto(
    s: usize, buffer: *const u8, length: i32, flags: i32,
    to: *const c_void, to_length: i32,
) -> i32 {
    // Addressed datagrams go to wherever this socket was last pointed,
    // which is what `connect` does for a datagram socket.
    if !to.is_null() {
        if let Some((ip, port)) = (unsafe { unpack(to, to_length) }) {
            unsafe {
                call(SYS_CONNECT, s as u64, u32::from_be_bytes(ip) as u64, port as u64)
            };
        }
    }
    send(s, buffer, length, flags)
}

#[unsafe(no_mangle)]
pub extern "win64" fn recvfrom(
    s: usize, buffer: *mut u8, length: i32, flags: i32,
    _from: *mut c_void, _from_length: *mut i32,
) -> i32 {
    recv(s, buffer, length, flags)
}

#[unsafe(no_mangle)]
pub extern "win64" fn closesocket(s: usize) -> i32 {
    unsafe { call(SYS_SHUT, s as u64, 0, 0) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn shutdown(s: usize, _how: i32) -> i32 {
    unsafe { call(SYS_SHUT, s as u64, 0, 0) };
    0
}

// ---- the small arithmetic --------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn htons(value: u16) -> u16 {
    value.to_be()
}

#[unsafe(no_mangle)]
pub extern "win64" fn ntohs(value: u16) -> u16 {
    u16::from_be(value)
}

#[unsafe(no_mangle)]
pub extern "win64" fn htonl(value: u32) -> u32 {
    value.to_be()
}

#[unsafe(no_mangle)]
pub extern "win64" fn ntohl(value: u32) -> u32 {
    u32::from_be(value)
}

/// `inet_addr`. Returns the address already in network order, which is
/// why nothing swaps it afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn inet_addr(text: *const u8) -> u32 {
    if text.is_null() {
        return u32::MAX;
    }
    let mut parts = [0u32; 4];
    let mut which = 0usize;
    let mut digits = 0;
    let mut at = 0usize;
    loop {
        let c = unsafe { *text.add(at) };
        at += 1;
        match c {
            b'0'..=b'9' => {
                parts[which] = parts[which] * 10 + (c - b'0') as u32;
                if parts[which] > 255 {
                    return u32::MAX;
                }
                digits += 1;
            }
            b'.' | 0 => {
                if digits == 0 {
                    return u32::MAX;
                }
                digits = 0;
                if c == 0 {
                    break;
                }
                which += 1;
                if which > 3 {
                    return u32::MAX;
                }
            }
            _ => return u32::MAX,
        }
        if at > 20 {
            return u32::MAX;
        }
    }
    if which != 3 {
        return u32::MAX;
    }
    u32::from_be_bytes([parts[0] as u8, parts[1] as u8, parts[2] as u8, parts[3] as u8])
}

// ---- names ------------------------------------------------------------

/// Room for one answer at a time, which is what the shape of
/// `gethostbyname` forces: it returns a pointer to storage the library
/// owns, so there can only be one live answer per thread and Windows has
/// the same limitation.
static mut ADDRESS: [u8; 4] = [0; 4];
static mut ADDRESS_LIST: [*const u8; 2] = [core::ptr::null(), core::ptr::null()];
static mut HOST: HostEnt = HostEnt {
    name: core::ptr::null(),
    aliases: core::ptr::null(),
    family: 2,
    length: 4,
    list: core::ptr::null(),
};

#[repr(C)]
struct HostEnt {
    name: *const u8,
    aliases: *const *const u8,
    family: i16,
    length: i16,
    list: *const *const u8,
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn gethostbyname(name: *const u8) -> *mut c_void {
    if name.is_null() {
        failed(WSAHOST_NOT_FOUND);
        return core::ptr::null_mut();
    }
    let mut length = 0usize;
    while unsafe { *name.add(length) } != 0 && length < 254 {
        length += 1;
    }
    let mut found = [0u8; 4];
    let answered = unsafe {
        call(SYS_RESOLVE, name as u64, length as u64, &raw mut found as u64)
    };
    if answered == REFUSED {
        failed(WSAHOST_NOT_FOUND);
        return core::ptr::null_mut();
    }
    unsafe {
        ADDRESS = found;
        ADDRESS_LIST[0] = (&raw const ADDRESS).cast();
        ADDRESS_LIST[1] = core::ptr::null();
        HOST.name = name;
        HOST.list = (&raw const ADDRESS_LIST).cast();
        (&raw mut HOST) as *mut c_void
    }
}

/// `getaddrinfo`, which is what anything written this century calls.
///
/// One answer, allocated out of a static for the same reason as above -
/// except that this one is handed back and then freed, so a program that
/// holds two at once would see the second overwrite the first. Windows
/// allocates; this does not have a heap to allocate from.
#[repr(C)]
struct AddrInfo {
    flags: i32,
    family: i32,
    socktype: i32,
    protocol: i32,
    addrlen: usize,
    canonname: *const u8,
    addr: *mut c_void,
    next: *mut c_void,
}

static mut RESULT: AddrInfo = AddrInfo {
    flags: 0,
    family: 2,
    socktype: 1,
    protocol: 6,
    addrlen: 16,
    canonname: core::ptr::null(),
    addr: core::ptr::null_mut(),
    next: core::ptr::null_mut(),
};
static mut RESULT_ADDRESS: SockAddrIn = SockAddrIn {
    family: 2,
    port: 0,
    address: [0; 4],
    zero: [0; 8],
};

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getaddrinfo(
    node: *const u8,
    service: *const u8,
    hints: *const AddrInfo,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return WSAEINVAL as i32;
    }
    let mut found = [0u8; 4];
    if !node.is_null() {
        // A dotted address first, because a program that was given one
        // should not need a resolver to use it.
        let literal = unsafe { inet_addr(node) };
        if literal != u32::MAX {
            found = literal.to_be_bytes();
        } else {
            let mut length = 0usize;
            while unsafe { *node.add(length) } != 0 && length < 254 {
                length += 1;
            }
            let answered = unsafe {
                call(SYS_RESOLVE, node as u64, length as u64, &raw mut found as u64)
            };
            if answered == REFUSED {
                return WSAHOST_NOT_FOUND as i32;
            }
        }
    }

    // The service, which may be a number written out.
    let mut port = 0u16;
    if !service.is_null() {
        let mut at = 0usize;
        loop {
            let c = unsafe { *service.add(at) };
            if !c.is_ascii_digit() {
                break;
            }
            port = port.saturating_mul(10).saturating_add((c - b'0') as u16);
            at += 1;
            if at > 5 {
                break;
            }
        }
    }

    unsafe {
        RESULT_ADDRESS.family = 2;
        RESULT_ADDRESS.port = port.to_be();
        RESULT_ADDRESS.address = found;
        RESULT.family = 2;
        RESULT.socktype = if hints.is_null() { 1 } else {
            match (*hints).socktype { 0 => 1, other => other }
        };
        RESULT.protocol = if RESULT.socktype == 2 { 17 } else { 6 };
        RESULT.addrlen = 16;
        RESULT.addr = (&raw mut RESULT_ADDRESS) as *mut c_void;
        RESULT.next = core::ptr::null_mut();
        *out = (&raw mut RESULT) as *mut c_void;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn freeaddrinfo(_info: *mut c_void) {}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn gethostname(name: *mut u8, length: i32) -> i32 {
    if name.is_null() || length < 7 {
        return failed(WSAEINVAL);
    }
    let ours = b"muninn\0";
    unsafe { core::ptr::copy_nonoverlapping(ours.as_ptr(), name, ours.len()) };
    0
}

// ---- the rest ----------------------------------------------------------

/// Options are accepted and ignored, which is the right answer for every
/// one a program sets here: they are hints about buffering and timeouts,
/// and refusing them makes libraries give up rather than carry on.
#[unsafe(no_mangle)]
pub extern "win64" fn setsockopt(
    _s: usize, _level: i32, _name: i32, _value: *const c_void, _length: i32,
) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getsockopt(
    _s: usize, _level: i32, _name: i32, value: *mut c_void, length: *mut i32,
) -> i32 {
    if !value.is_null() && !length.is_null() && unsafe { *length } >= 4 {
        unsafe {
            (value as *mut u32).write_unaligned(0);
            *length = 4;
        }
    }
    0
}

/// `select`, answered by saying everything asked about is ready.
///
/// Which is a lie a blocking socket makes true: the next `recv` waits
/// until there is something, so a program that selects and then reads
/// behaves correctly. A program that selects to avoid blocking does not,
/// and that is the honest limit of this - a real `select` needs the
/// kernel to report readiness without consuming, which the sockets below
/// do not do yet.
#[unsafe(no_mangle)]
pub extern "win64" fn select(
    _n: i32, read: *mut u32, _write: *mut u32, _except: *mut u32, _timeout: *const c_void,
) -> i32 {
    if read.is_null() {
        return 0;
    }
    unsafe { (read as *const u32).read_unaligned() as i32 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn __WSAFDIsSet(_s: usize, _set: *const c_void) -> i32 {
    1
}

/// Non-blocking mode is accepted and not honoured, which is said here
/// rather than discovered: every socket blocks.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> i32 {
    const FIONBIO: i32 = 0x8004_667Eu32 as i32;
    const FIONREAD: i32 = 0x4004_667F;
    if argument.is_null() {
        return failed(WSAEINVAL);
    }
    unsafe {
        match command {
            FIONBIO => set_nonblocking(s, argument.read_unaligned() != 0),
            FIONREAD => {
                let state = call(SYS_SOCKREADY, s as u64, 0, 0);
                argument.write_unaligned((state & 0xFFFF_FFFF) as u32);
            }
            _ => {}
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getsockname(
    _s: usize, address: *mut c_void, length: *mut i32,
) -> i32 {
    if address.is_null() || length.is_null() || unsafe { *length } < 16 {
        return failed(WSAEINVAL);
    }
    let ours = unsafe { call(SYS_NETINFO, 0, 0, 0) } as u32;
    unsafe {
        let a = address as *mut SockAddrIn;
        (*a).family = 2;
        (*a).port = 0;
        (*a).address = ours.to_be_bytes();
        (*a).zero = [0; 8];
        *length = 16;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getpeername(
    _s: usize, address: *mut c_void, length: *mut i32,
) -> i32 {
    if address.is_null() || length.is_null() || unsafe { *length } < 16 {
        return failed(WSAEINVAL);
    }
    unsafe { *length = 16 };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAIoctl() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAAddressToStringA() -> i32 {
    failed(WSAEINVAL)
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAEnumNetworkEvents() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn WSAEventSelect() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn gethostbyaddr() -> *mut c_void {
    failed(WSAHOST_NOT_FOUND);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn getservbyname() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn getservbyport() -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

// ---- addresses as text, and the one notification PuTTY lives by --------

const WSAEFAULT: u32 = 10014;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAEOPNOTSUPP: u32 = 10045;

/// Four decimal groups of an IPv4 address, dotted, into a buffer; the
/// length written, no terminator.
fn dotted(addr: [u8; 4], into: &mut [u8]) -> usize {
    let mut n = 0;
    for (k, octet) in addr.iter().enumerate() {
        if k > 0 && n < into.len() {
            into[n] = b'.';
            n += 1;
        }
        let mut digits = [0u8; 3];
        let mut d = 0;
        let mut v = *octet;
        loop {
            digits[d] = b'0' + v % 10;
            v /= 10;
            d += 1;
            if v == 0 { break; }
        }
        while d > 0 && n < into.len() {
            d -= 1;
            into[n] = digits[d];
            n += 1;
        }
    }
    n
}

/// Eight hex groups of an IPv6 address, the full form every parser
/// accepts rather than the shortened one.
fn hex_groups(addr: *const u8, into: &mut [u8]) -> usize {
    let mut n = 0;
    for g in 0..8 {
        if g > 0 {
            into[n] = b':';
            n += 1;
        }
        let v = unsafe { ((addr.add(2 * g).read() as u16) << 8) | addr.add(2 * g + 1).read() as u16 };
        for shift in [12u16, 8, 4, 0] {
            into[n] = b"0123456789abcdef"[((v >> shift) & 0xF) as usize];
            n += 1;
        }
    }
    n
}

static mut NTOA: [u8; 16] = [0; 16];

/// `in_addr` arrives by value, which in this calling convention is the
/// four bytes in a register. The answer is a static buffer, as it has
/// always been, and as a program that keeps the pointer deserves.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn inet_ntoa(addr: u32) -> *const u8 {
    unsafe {
        let mut text = [0u8; 16];
        let n = dotted(addr.to_ne_bytes(), &mut text);
        text[n] = 0;
        core::ptr::copy_nonoverlapping(text.as_ptr(), &raw mut NTOA as *mut u8, 16);
        &raw const NTOA as *const u8
    }
}

/// Numeric form of an address, v4 or v6.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn inet_ntop(family: i32, src: *const u8, dst: *mut u8, size: usize) -> *const u8 {
    unsafe {
        if src.is_null() || dst.is_null() {
            WSASetLastError(WSAEFAULT);
            return core::ptr::null();
        }
        let mut text = [0u8; 48];
        let n = match family {
            2 => dotted([src.read(), src.add(1).read(), src.add(2).read(), src.add(3).read()], &mut text),
            23 => hex_groups(src, &mut text),
            _ => {
                WSASetLastError(WSAEAFNOSUPPORT);
                return core::ptr::null();
            }
        };
        if size <= n {
            WSASetLastError(WSAEFAULT);
            return core::ptr::null();
        }
        core::ptr::copy_nonoverlapping(text.as_ptr(), dst, n);
        dst.add(n).write(0);
        dst
    }
}

/// Numeric host and service for a sockaddr: there is no reverse lookup
/// here, so the numeric answer is the answer whatever the flags say.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getnameinfo(
    addr: *const u8, _len: i32, host: *mut u8, host_len: u32,
    service: *mut u8, service_len: u32, _flags: i32,
) -> i32 {
    unsafe {
        if addr.is_null() {
            return WSAEFAULT as i32;
        }
        let family = (addr as *const u16).read_unaligned();
        let port = u16::from_be_bytes([addr.add(2).read(), addr.add(3).read()]);
        if !host.is_null() && host_len > 0 {
            let mut text = [0u8; 48];
            let n = if family == 2 {
                dotted([addr.add(4).read(), addr.add(5).read(), addr.add(6).read(), addr.add(7).read()], &mut text)
            } else {
                hex_groups(addr.add(8), &mut text)
            };
            if host_len as usize <= n {
                return WSAEFAULT as i32;
            }
            core::ptr::copy_nonoverlapping(text.as_ptr(), host, n);
            host.add(n).write(0);
        }
        if !service.is_null() && service_len > 0 {
            let mut digits = [0u8; 6];
            let mut d = 0;
            let mut v = port;
            loop {
                digits[d] = b'0' + (v % 10) as u8;
                v /= 10;
                d += 1;
                if v == 0 { break; }
            }
            if service_len as usize <= d {
                return WSAEFAULT as i32;
            }
            for k in 0..d {
                service.add(k).write(digits[d - 1 - k]);
            }
            service.add(d).write(0);
        }
        0
    }
}

/// Socket events as window messages, which is how PuTTY's GUI learns a
/// socket is readable. The kernel's sockets do not yet post to a
/// window, so this refuses - with the error that means "not this way",
/// so that PuTTY reports a connection failure rather than calling
/// through a pointer that was never set.
#[unsafe(no_mangle)]
pub extern "win64" fn WSAAsyncSelect(socket: usize, window: *mut c_void, message: u32, events: i32) -> i32 {
    // Asking for events makes the socket non-blocking, as on Windows;
    // the events themselves are delivered by user32's message loop
    // from the table the shim keeps.
    set_nonblocking(socket, true);
    say(&[b"socket ", b" tells window ", b" message ", b" events "],
        &[socket as u64 & 0xFF, window as u64 & 0xFF, message as u64, events as u64]);
    unsafe { muninn_net_watch(socket as u64, window as u64, message, events as u32) };
    0
}

/// The compiler lowers a copy to `memcpy`, and there is no C runtime
/// under this library to provide one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(src.add(i).read_volatile());
            i += 1;
        }
    }
    dst
}

/// Zeroing a buffer is a `memset`, and there is no C runtime under this
/// library to provide one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}
