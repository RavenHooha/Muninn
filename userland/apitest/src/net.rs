//! What Monsters & Memories' GameAssembly.dll asks of the network:
//! Winsock's `WSAPoll`, `WSASend`, `WSARecv` and
//! `WSAGetOverlappedResult`, and the IP helper's `GetAdaptersAddresses`,
//! `GetIfEntry` and `GetNetworkParams`.
//!
//! None of it may depend on there being a network, because the boot that
//! runs this is in QEMU sometimes and on a laptop with whatever card it
//! has other times, and nothing answers on the far side that every
//! machine can count on. (Datagrams between two sockets on this machine
//! are DLLTEST's.) So the checks are of what is true without a network - readiness of sockets
//! nobody has written to, the refusals, the would-blocks, the sizes and
//! shapes of the IP helper's answers - plus one send that only needs a
//! card: a datagram broadcast to the discard port, whose overlapped
//! completion is checked when the card's link is up and whose refusal is
//! checked when there is none.

use crate::{check, check_val, last_error, say, section, set_last_error, Handle};
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
struct PollFd {
    fd: usize,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WsaBuf {
    length: u32,
    buffer: *mut u8,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

type CompletionRoutine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(wanted: u16, data: *mut u8) -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn bind(s: usize, name: *const u8, length: i32) -> i32;
    fn connect(s: usize, name: *const u8, length: i32) -> i32;
    fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, length: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> i32;
    fn WSAPoll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
    fn WSASend(
        s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32,
        overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
    ) -> i32;
    fn WSARecv(
        s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32,
        overlapped: *mut Overlapped, routine: Option<CompletionRoutine>,
    ) -> i32;
    fn WSAGetOverlappedResult(
        s: usize, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32, flags: *mut u32,
    ) -> i32;
    fn WSACreateEvent() -> Handle;
    fn WSACloseEvent(event: Handle) -> i32;
    fn WSAWaitForMultipleEvents(count: u32, events: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
}

#[link(name = "iphlpapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetAdaptersAddresses(family: u32, flags: u32, reserved: *mut c_void, adapters: *mut u8, size: *mut u32) -> u32;
    fn GetIfEntry(row: *mut u8) -> u32;
    fn GetNetworkParams(info: *mut u8, size: *mut u32) -> u32;
    fn GetIpAddrTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
    fn NotifyAddrChange(handle: *mut Handle, overlapped: *mut Overlapped) -> u32;
    fn CancelIPChangeNotify(overlapped: *mut Overlapped) -> i32;
    fn if_nametoindex(name: *const u8) -> u32;
    fn if_indextoname(index: u32, into: *mut u8) -> *mut u8;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetComputerNameW(into: *mut u16, size: *mut u32) -> i32;
    fn GetTickCount64() -> u64;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetOverlappedResult(h: Handle, o: *mut Overlapped, n: *mut u32, wait: i32) -> i32;
}

const AF_INET: i32 = 2;
const SOL_SOCKET: i32 = 0xFFFF;
const SO_BROADCAST: i32 = 0x20;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const INVALID_SOCKET: usize = usize::MAX;
const SOCKET_ERROR: i32 = -1;
const FIONBIO: i32 = 0x8004_667Eu32 as i32;

const POLLRDNORM: i16 = 0x0100;
const POLLWRNORM: i16 = 0x0010;
const POLLIN: i16 = 0x0300;
const POLLPRI: i16 = 0x0400;
const POLLNVAL: i16 = 0x0004;

const MSG_OOB: u32 = 0x1;
const MSG_PEEK: u32 = 0x2;
const MSG_WAITALL: u32 = 0x8;

const WSAEACCES: u32 = 10013;
const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAENOTSOCK: u32 = 10038;
const WSAEMSGSIZE: u32 = 10040;
const WSAEOPNOTSUPP: u32 = 10045;
const WSAENOTCONN: u32 = 10057;
const WSA_IO_INCOMPLETE: u32 = 996;
const WSA_IO_PENDING: u32 = 997;
const WSA_WAIT_EVENT_0: u32 = 0;
const WAIT_IO_COMPLETION: u32 = 0xC0;

const NO_ERROR: u32 = 0;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_DATA: u32 = 232;
const GAA_FLAG_INCLUDE_PREFIX: u32 = 0x10;
const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x80;

/// A handle that is no socket: not in the kernel's socket range at all.
const NOT_A_SOCKET: usize = 0x1234;

/// The broadcast's two pieces; fourteen bytes together.
const FIRST: &[u8] = b"muninn ";
const SECOND: &[u8] = b"apitest";

static ROUTINE_CALLS: AtomicU32 = AtomicU32::new(0);
static ROUTINE_ERROR: AtomicU32 = AtomicU32::new(u32::MAX);
static ROUTINE_BYTES: AtomicU32 = AtomicU32::new(0);
static ROUTINE_FLAGS: AtomicU32 = AtomicU32::new(u32::MAX);

unsafe extern "system" fn routine(error: u32, bytes: u32, _overlapped: *mut Overlapped, flags: u32) {
    ROUTINE_ERROR.store(error, Ordering::Relaxed);
    ROUTINE_BYTES.store(bytes, Ordering::Relaxed);
    ROUTINE_FLAGS.store(flags, Ordering::Relaxed);
    ROUTINE_CALLS.fetch_add(1, Ordering::Relaxed);
}

// Big enough that on the stack they would need `__chkstk`, which this
// program does not link.
static mut STARTUP: [u8; 512] = [0; 512];
static mut ADAPTERS: [u64; 1024] = [0; 1024];
static mut IFROW: [u8; 860] = [0; 860];
static mut FIXED: [u64; 100] = [0; 100];

/// sockaddr_in for an address and port.
fn sockaddr(address: [u8; 4], port: u16) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = AF_INET as u8;
    a[2..4].copy_from_slice(&port.to_be_bytes());
    a[4..8].copy_from_slice(&address);
    a
}

fn overlapped(event: Handle) -> Overlapped {
    Overlapped { internal: 0x5EED, internal_high: 0x5EED, offset: 0, offset_high: 0, event }
}

fn signalled(event: Handle) -> bool {
    unsafe { WSAWaitForMultipleEvents(1, &event, 0, 0, 0) == WSA_WAIT_EVENT_0 }
}

fn fails_with(result: i32, code: u32) -> bool {
    result == SOCKET_ERROR && last_error() == code
}

unsafe fn read32(at: *const u8) -> u32 {
    unsafe { (at as *const u32).read_unaligned() }
}

unsafe fn read_ptr(at: *const u8) -> *const u8 {
    unsafe { (at as *const usize).read_unaligned() as *const u8 }
}

pub fn run() {
    unsafe {
        WSAStartup(0x0202, &raw mut STARTUP as *mut u8);
        poll();
        scatter();
        adapters();
        changes();
    }
}

unsafe fn poll() {
    section(b"ws2_32: WSAPoll");
    unsafe {
        let u = socket(AF_INET, SOCK_DGRAM, 17);
        let t = socket(AF_INET, SOCK_STREAM, 6);
        check(u != INVALID_SOCKET && t != INVALID_SOCKET, b"a datagram socket and a stream socket");

        let mut fds = [
            PollFd { fd: u, events: POLLRDNORM, revents: -1 },
            PollFd { fd: t, events: POLLIN, revents: -1 },
        ];
        let n = WSAPoll(fds.as_mut_ptr(), 2, 0);
        check_val(n == 0 && fds[0].revents == 0 && fds[1].revents == 0,
                  b"nothing to read on either, timeout 0: 0, and revents cleared", n as u64);

        let mut fds = [PollFd { fd: u, events: POLLWRNORM | POLLRDNORM, revents: 0 }];
        let n = WSAPoll(fds.as_mut_ptr(), 1, 0);
        check_val(n == 1 && fds[0].revents == POLLWRNORM,
                  b"a datagram socket is writable and not readable: 1, POLLWRNORM", fds[0].revents as u64);

        let mut fds = [PollFd { fd: t, events: POLLWRNORM, revents: 0 }];
        let n = WSAPoll(fds.as_mut_ptr(), 1, 0);
        check_val(n == 0 && fds[0].revents == 0,
                  b"a stream socket that never connected is not writable", fds[0].revents as u64);

        let mut fds = [
            PollFd { fd: u, events: POLLRDNORM, revents: -1 },
            PollFd { fd: NOT_A_SOCKET, events: POLLRDNORM, revents: 0 },
        ];
        let n = WSAPoll(fds.as_mut_ptr(), 2, 0);
        check_val(n == 1 && fds[0].revents == 0 && fds[1].revents == POLLNVAL,
                  b"beside a real one, a handle that is no socket: 1, POLLNVAL", fds[1].revents as u64);

        let mut fds = [
            PollFd { fd: INVALID_SOCKET, events: POLLIN, revents: -1 },
            PollFd { fd: u, events: POLLWRNORM, revents: 0 },
        ];
        let n = WSAPoll(fds.as_mut_ptr(), 2, 0);
        check(n == 1 && fds[0].revents == 0 && fds[1].revents == POLLWRNORM,
              b"a negative socket is skipped, its revents cleared");

        set_last_error(0);
        let mut fds = [PollFd { fd: NOT_A_SOCKET, events: POLLIN, revents: 0 }];
        check(fails_with(WSAPoll(fds.as_mut_ptr(), 1, 0), WSAEINVAL),
              b"no valid socket at all: SOCKET_ERROR, WSAEINVAL");
        set_last_error(0);
        let mut fds = [PollFd { fd: u, events: POLLPRI, revents: 0 }];
        check(fails_with(WSAPoll(fds.as_mut_ptr(), 1, 0), WSAEINVAL),
              b"POLLPRI, which Microsoft's provider does not take: WSAEINVAL");
        set_last_error(0);
        check(fails_with(WSAPoll(core::ptr::null_mut(), 1, 0), WSAEINVAL), b"a null array: WSAEINVAL");

        let mut fds = [PollFd { fd: u, events: POLLRDNORM, revents: 0 }];
        let began = GetTickCount64();
        let n = WSAPoll(fds.as_mut_ptr(), 1, 60);
        let took = GetTickCount64() - began;
        check_val(n == 0 && took >= 50, b"a 60 ms timeout with nothing to read: 0, after it has passed", took);

        closesocket(t);
        let mut fds = [
            PollFd { fd: u, events: POLLRDNORM, revents: 0 },
            PollFd { fd: t, events: POLLRDNORM, revents: 0 },
        ];
        let n = WSAPoll(fds.as_mut_ptr(), 2, 0);
        check(n == 1 && fds[1].revents == POLLNVAL, b"a socket after closesocket: POLLNVAL");
        closesocket(u);
    }
}

unsafe fn scatter() {
    section(b"ws2_32: WSASend, WSARecv, WSAGetOverlappedResult");
    unsafe {
        let u = socket(AF_INET, SOCK_DGRAM, 17);
        let t = socket(AF_INET, SOCK_STREAM, 6);
        let here = sockaddr([0; 4], 47_311);
        check(bind(u, here.as_ptr(), 16) == 0, b"a datagram socket bound to port 47311");
        let mut on = 1u32;
        ioctlsocket(u, FIONBIO, &mut on);

        let mut a = [0u8; 8];
        let mut b = [0u8; 8];
        let bufs = [
            WsaBuf { length: 8, buffer: a.as_mut_ptr() },
            WsaBuf { length: 8, buffer: b.as_mut_ptr() },
        ];
        let mut got = 0x5EEDu32;
        let mut flags = 0u32;
        set_last_error(0);
        check(fails_with(WSARecv(u, bufs.as_ptr(), 2, &mut got, &mut flags, core::ptr::null_mut(), None), WSAEWOULDBLOCK),
              b"WSARecv on a non-blocking socket with nothing there: WSAEWOULDBLOCK");

        let event = WSACreateEvent();
        let mut ov = overlapped(event);
        set_last_error(0);
        let r = WSARecv(u, bufs.as_ptr(), 2, core::ptr::null_mut(), &mut flags, &mut ov, None);
        check(fails_with(r, WSA_IO_PENDING) && ov.internal == 0x103 && !signalled(event),
              b"  overlapped: WSA_IO_PENDING, STATUS_PENDING in Internal, the event unset");
        // The broadcast below uses the event, so this one is ended first,
        // by closing its socket, and the rest is done with another.
        closesocket(u);
        check(ov.internal == 0xC000_0120 && signalled(event),
              b"  and closesocket completes it: STATUS_CANCELLED, the event set");
        let u = socket(AF_INET, SOCK_DGRAM, 17);
        check(bind(u, here.as_ptr(), 16) == 0, b"  the port is free again");
        ioctlsocket(u, FIONBIO, &mut on);

        let mut peek = MSG_PEEK;
        set_last_error(0);
        check(fails_with(WSARecv(u, bufs.as_ptr(), 2, &mut got, &mut peek, core::ptr::null_mut(), None), WSAEWOULDBLOCK),
              b"  MSG_PEEK with nothing there: WSAEWOULDBLOCK");
        let mut unused = overlapped(core::ptr::null_mut());
        set_last_error(0);
        check(fails_with(WSARecv(u, bufs.as_ptr(), 2, &mut got, &mut peek, &mut unused, None), WSAEOPNOTSUPP),
              b"  MSG_PEEK, overlapped: WSAEOPNOTSUPP");
        let mut all = MSG_WAITALL;
        set_last_error(0);
        check(fails_with(WSARecv(u, bufs.as_ptr(), 2, &mut got, &mut all, core::ptr::null_mut(), None), WSAEOPNOTSUPP),
              b"  MSG_WAITALL on a non-blocking socket: WSAEOPNOTSUPP");
        set_last_error(0);
        check(fails_with(WSARecv(u, bufs.as_ptr(), 2, &mut got, core::ptr::null_mut(), core::ptr::null_mut(), None), WSAEFAULT),
              b"  no flags pointer: WSAEFAULT");
        let mut flags = 0;
        set_last_error(0);
        check(fails_with(WSARecv(t, bufs.as_ptr(), 2, &mut got, &mut flags, core::ptr::null_mut(), None), WSAENOTCONN),
              b"WSARecv on a stream socket that never connected: WSAENOTCONN");

        set_last_error(0);
        check(fails_with(WSASend(t, bufs.as_ptr(), 2, &mut got, 0, core::ptr::null_mut(), None), WSAENOTCONN),
              b"WSASend on a stream socket that never connected: WSAENOTCONN");
        set_last_error(0);
        check(fails_with(WSASend(NOT_A_SOCKET, bufs.as_ptr(), 2, &mut got, 0, core::ptr::null_mut(), None), WSAENOTSOCK),
              b"WSASend on a handle that is no socket: WSAENOTSOCK");
        set_last_error(0);
        check(fails_with(WSASend(u, bufs.as_ptr(), 2, &mut got, MSG_OOB, core::ptr::null_mut(), None), WSAEOPNOTSUPP),
              b"WSASend with MSG_OOB: WSAEOPNOTSUPP");
        set_last_error(0);
        check(fails_with(too_large(u), WSAEMSGSIZE),
              b"a 65508-byte datagram gathered from 66 buffers: WSAEMSGSIZE");

        let mut pending = overlapped(core::ptr::null_mut());
        pending.internal = 0x103; // STATUS_PENDING
        let mut flags = 0;
        set_last_error(0);
        check(WSAGetOverlappedResult(u, &mut pending, &mut got, 0, &mut flags) == 0 && last_error() == WSA_IO_INCOMPLETE,
              b"WSAGetOverlappedResult on one still pending, not waiting: FALSE, WSA_IO_INCOMPLETE");

        broadcast(event);

        WSACloseEvent(event);
        closesocket(u);
        closesocket(t);
    }
}

/// One byte more than the largest datagram there is, which carries 65507.
#[inline(never)]
unsafe fn too_large(s: usize) -> i32 {
    let mut part = [0u8; 1000];
    let mut bufs = [WsaBuf { length: 1000, buffer: part.as_mut_ptr() }; 66];
    bufs[65].length = 508;
    let mut sent = 0;
    unsafe { WSASend(s, bufs.as_ptr(), 66, &mut sent, 0, core::ptr::null_mut(), None) }
}

/// The one send that needs a card: a datagram to the broadcast address's
/// discard port, gathered from two buffers - sent only under a hypervisor
/// (CPUID leaf 1, ECX bit 31), where the network is the emulator's own.
/// On real hardware the link is somebody's LAN, and a test has no
/// business putting packets on it, so the send is skipped there.
unsafe fn broadcast(event: Handle) {
    let virtualised = unsafe { core::arch::x86_64::__cpuid(1).ecx } & (1 << 31) != 0;
    if !virtualised {
        return;
    }
    unsafe {
        let card_up = {
            let row = &raw mut IFROW as *mut u8;
            (row.add(512) as *mut u32).write_unaligned(1);
            GetIfEntry(row) == NO_ERROR && read32(row.add(544)) == 5
        };
        let g = socket(AF_INET, SOCK_DGRAM, 17);
        let everybody = sockaddr([255; 4], 9);
        set_last_error(0);
        check(fails_with(connect(g, everybody.as_ptr(), 16), WSAEACCES),
              b"a datagram socket pointed at everybody without SO_BROADCAST: WSAEACCES");
        let yes = 1u32;
        setsockopt(g, SOL_SOCKET, SO_BROADCAST, &raw const yes as *const u8, 4);
        check(connect(g, everybody.as_ptr(), 16) == 0, b"a datagram socket pointed at 255.255.255.255, port 9");
        let bufs = [
            WsaBuf { length: FIRST.len() as u32, buffer: FIRST.as_ptr() as *mut u8 },
            WsaBuf { length: SECOND.len() as u32, buffer: SECOND.as_ptr() as *mut u8 },
        ];
        let total = (FIRST.len() + SECOND.len()) as u32;
        let mut ov = overlapped(event);
        let mut sent = 0u32;
        set_last_error(0);
        let r = WSASend(g, bufs.as_ptr(), 2, &mut sent, 0, &mut ov, None);
        if !card_up {
            // No card, or no link: the send is refused, and a refusal is
            // not a completion.
            check(r == SOCKET_ERROR && ov.internal == 0x5EED && !signalled(event),
                  b"no link: the broadcast is refused, with no completion indicated");
            closesocket(g);
            return;
        }
        check_val(r == 0 && sent == total, b"the link is up: two buffers sent as one 14-byte datagram", sent as u64);
        check(ov.internal == 0 && ov.internal_high == total as usize && signalled(event),
              b"  overlapped, finished at once: Internal 0, InternalHigh 14, the event set");
        let mut got = 0;
        let mut flags = 0x5EED;
        check(WSAGetOverlappedResult(g, &mut ov, &mut got, 0, &mut flags) == 1 && got == total && flags == 0,
              b"  WSAGetOverlappedResult: TRUE, 14 bytes, no flags");

        // With a completion routine the event is not touched, and the
        // routine waits for the thread's next alertable wait.
        let quiet = WSACreateEvent();
        let mut ov = overlapped(quiet);
        let before = ROUTINE_CALLS.load(Ordering::Relaxed);
        let r = WSASend(g, bufs.as_ptr(), 2, core::ptr::null_mut(), 0, &mut ov, Some(routine));
        check(r == 0 && ROUTINE_CALLS.load(Ordering::Relaxed) == before && !signalled(quiet),
              b"  with a completion routine: 0, the routine not yet run, the event untouched");
        let woke = SleepEx(0, 1);
        check_val(woke == WAIT_IO_COMPLETION && ROUTINE_CALLS.load(Ordering::Relaxed) == before + 1
                  && ROUTINE_ERROR.load(Ordering::Relaxed) == 0
                  && ROUTINE_BYTES.load(Ordering::Relaxed) == total
                  && ROUTINE_FLAGS.load(Ordering::Relaxed) == 0,
                  b"  an alertable SleepEx runs it: (0, 14, overlapped, 0), WAIT_IO_COMPLETION", woke as u64);
        WSACloseEvent(quiet);
        closesocket(g);
    }
}

/// Whether a NUL-terminated UTF-16 string equals ASCII, case ignored.
unsafe fn wide_eq_ignoring_case(p: *const u16, s: &[u8]) -> bool {
    unsafe {
        for (i, &c) in s.iter().enumerate() {
            let w = p.add(i).read_unaligned();
            if w > 0x7F || !(w as u8).eq_ignore_ascii_case(&c) {
                return false;
            }
        }
        p.add(s.len()).read_unaligned() == 0
    }
}

/// The address does not change while this runs, so what is tested is the
/// asking and the taking back.
unsafe fn changes() {
    section(b"iphlpapi: NotifyAddrChange, CancelIPChangeNotify, interface names");
    unsafe {
        let event = WSACreateEvent();
        let mut o: Overlapped = core::mem::zeroed();
        o.event = event;
        let (mut handle, mut n) = (core::ptr::null_mut(), 0);
        let r = NotifyAddrChange(&mut handle, &mut o);
        check_val(r == WSA_IO_PENDING && !handle.is_null() && o.internal == 0x103,
                  b"NotifyAddrChange is pending, with a handle", r as u64);
        let r = GetOverlappedResult(handle, &mut o, &mut n, 0);
        check_val(r == 0 && last_error() == WSA_IO_INCOMPLETE && WaitForSingleObject(event, 0) == 258,
                  b"  and stays so while the address does", last_error() as u64);
        check(CancelIPChangeNotify(&mut o) == 1, b"CancelIPChangeNotify takes it back");
        let r = GetOverlappedResult(handle, &mut o, &mut n, 0);
        check_val(r == 0 && last_error() == 995 && WaitForSingleObject(event, 500) == 0,
                  b"  which sets the event, with ERROR_OPERATION_ABORTED", last_error() as u64);
        check(CancelIPChangeNotify(&mut o) == 0, b"  and there is nothing to take back twice");
        WSACloseEvent(event);

        let mut name = [b'z'; 260];
        check(if_indextoname(999, name.as_mut_ptr()).is_null() && name[0] == b'z', b"if_indextoname: no interface 999");
        let first = if_indextoname(1, name.as_mut_ptr());
        if first.is_null() {
            say(b"  no interface 1 here, so no name to look up\n");
        } else {
            check(if_nametoindex(name.as_ptr()) == 1, b"  1 has a name, and the name is 1's");
        }
    }
}

unsafe fn adapters() {
    section(b"iphlpapi: GetAdaptersAddresses, GetIfEntry, GetNetworkParams, GetIpAddrTable");
    unsafe {
        let buffer = &raw mut ADAPTERS as *mut u8;
        let room = 8 * 1024u32;
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_INCLUDE_PREFIX;

        check(GetAdaptersAddresses(0, flags, core::ptr::null_mut(), buffer, core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"GetAdaptersAddresses with no size pointer: ERROR_INVALID_PARAMETER");
        let mut size = room;
        check(GetAdaptersAddresses(99, flags, core::ptr::null_mut(), buffer, &mut size) == ERROR_INVALID_PARAMETER,
              b"  an address family that is none of the three: ERROR_INVALID_PARAMETER");

        let mut size = 0u32;
        let r = GetAdaptersAddresses(0, flags, core::ptr::null_mut(), core::ptr::null_mut(), &mut size);
        check_val(r == ERROR_NO_DATA || (r == ERROR_BUFFER_OVERFLOW && size >= 448 && size <= room),
                  b"  asking the size: ERROR_BUFFER_OVERFLOW and room for at least one adapter, or ERROR_NO_DATA", r as u64);
        let mut first_index = 0;
        let mut first_mac = [0u8; 8];
        let mut first_mac_length = 0;
        let mut first_mtu = 0;
        if r == ERROR_BUFFER_OVERFLOW {
            let needed = size;
            let mut short = needed - 1;
            check(GetAdaptersAddresses(0, flags, core::ptr::null_mut(), buffer, &mut short) == ERROR_BUFFER_OVERFLOW
                  && short == needed,
                  b"  one byte short: ERROR_BUFFER_OVERFLOW, and the same size again");
            let mut size = room;
            let r = GetAdaptersAddresses(0, flags, core::ptr::null_mut(), buffer, &mut size);
            check_val(r == NO_ERROR, b"  with room: NO_ERROR", r as u64);

            // Walk the list: every entry inside the buffer, the right
            // length, names present, and the list ends.
            let inside = |p: *const u8| p >= buffer as *const u8 && p < buffer.add(needed as usize) as *const u8;
            let mut at = buffer as *const u8;
            let mut count = 0;
            let mut well_formed = true;
            while !at.is_null() && count < 8 {
                well_formed &= inside(at) && read32(at) == 448
                    && !read_ptr(at.add(16)).is_null() && !read_ptr(at.add(72)).is_null()
                    && read32(at.add(88)) <= 8;
                let unicast = read_ptr(at.add(24));
                if !unicast.is_null() {
                    let address = read_ptr(unicast.add(16));
                    well_formed &= inside(unicast) && read32(unicast) == 64 && inside(address)
                        && read32(unicast.add(24)) == 16 && (address as *const u16).read_unaligned() == 2;
                }
                if count == 0 {
                    first_index = read32(at.add(4));
                    for k in 0..8 {
                        first_mac[k] = *at.add(80 + k);
                    }
                    first_mac_length = read32(at.add(88));
                    first_mtu = read32(at.add(96));
                }
                count += 1;
                at = read_ptr(at.add(8));
            }
            check(well_formed && at.is_null() && count >= 1,
                  b"  a well-formed list: each entry 448 bytes, named, its addresses AF_INET, and it ends");
        }
        let mut size = room;
        check(GetAdaptersAddresses(23, flags, core::ptr::null_mut(), buffer, &mut size) == ERROR_NO_DATA,
              b"  AF_INET6: ERROR_NO_DATA - the stack has no IPv6");

        let row = &raw mut IFROW as *mut u8;
        (row.add(512) as *mut u32).write_unaligned(0);
        check(GetIfEntry(row) == ERROR_INVALID_DATA, b"GetIfEntry for index 0: ERROR_INVALID_DATA");
        (row.add(512) as *mut u32).write_unaligned(0xFFFF);
        check(GetIfEntry(row) == ERROR_INVALID_DATA, b"  for an index no interface has: ERROR_INVALID_DATA");
        check(GetIfEntry(core::ptr::null_mut()) == ERROR_INVALID_PARAMETER, b"  for no row: ERROR_INVALID_PARAMETER");
        if first_index != 0 {
            (row.add(512) as *mut u32).write_unaligned(first_index);
            let r = GetIfEntry(row);
            let mut same_mac = read32(row.add(528)) == first_mac_length;
            for k in 0..first_mac_length.min(8) as usize {
                same_mac &= *row.add(532 + k) == first_mac[k];
            }
            check_val(r == NO_ERROR && read32(row.add(512)) == first_index && same_mac
                      && read32(row.add(520)) == first_mtu && read32(row.add(516)) == 6,
                      b"  for the adapter's index: its row - the same hardware address and MTU, Ethernet", r as u64);
        }

        // GetIpAddrTable: a count and 24-byte rows. At most the one
        // card's address, on the interface GetAdaptersAddresses named.
        check(GetIpAddrTable(buffer, core::ptr::null_mut(), 0) == ERROR_INVALID_PARAMETER,
              b"GetIpAddrTable with no size pointer: ERROR_INVALID_PARAMETER");
        let mut size = 0u32;
        let r = GetIpAddrTable(core::ptr::null_mut(), &mut size, 1);
        check_val(r == ERROR_INSUFFICIENT_BUFFER && (size == 4 || size == 28),
                  b"  asking the size: ERROR_INSUFFICIENT_BUFFER and room for a count and none or one row", size as u64);
        let needed = size;
        let mut short = needed - 1;
        check(GetIpAddrTable(buffer, &mut short, 1) == ERROR_INSUFFICIENT_BUFFER && short == needed,
              b"  one byte short: ERROR_INSUFFICIENT_BUFFER, and the same size again");
        let mut size = room;
        let r = GetIpAddrTable(buffer, &mut size, 1);
        let rows = read32(buffer);
        check_val(r == NO_ERROR && rows == (needed - 4) / 24, b"  with room: NO_ERROR and as many rows as it asked room for", r as u64);
        if r == NO_ERROR && rows == 1 {
            let row = buffer.add(4);
            let kind = (row.add(22) as *const u16).read_unaligned();
            check(read32(row) != 0 && (first_index == 0 || read32(row.add(4)) == first_index)
                  && read32(row.add(12)) == 1 && read32(row.add(16)) == 65535 && (kind == 1 || kind == 8),
                  b"  the row: an address, the adapter's index, broadcast 1, reassembly 65535, primary or disconnected");
        }

        let fixed = &raw mut FIXED as *mut u8;
        check(GetNetworkParams(fixed, core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"GetNetworkParams with no size pointer: ERROR_INVALID_PARAMETER");
        let mut size = 0u32;
        let r = GetNetworkParams(core::ptr::null_mut(), &mut size);
        check_val(r == ERROR_BUFFER_OVERFLOW && size >= 584 && size <= 800,
                  b"  asking the size: ERROR_BUFFER_OVERFLOW and the size of a FIXED_INFO", size as u64);
        let r = GetNetworkParams(fixed, &mut size);
        let mut name = [0u16; 32];
        let mut length = 32u32;
        let named = GetComputerNameW(name.as_mut_ptr(), &mut length) != 0;
        let mut host = [0u8; 32];
        let mut n = 0;
        while n < 31 && *fixed.add(n) != 0 {
            host[n] = *fixed.add(n);
            n += 1;
        }
        // The DNS host name in FIXED_INFO and the NetBIOS name
        // GetComputerName gives are one name, the second in capitals.
        check(r == NO_ERROR && named && n > 0 && wide_eq_ignoring_case(name.as_ptr(), &host[..n]),
              b"  with room: NO_ERROR, and HostName is GetComputerNameW's name");
        check(*fixed.add(132) == 0, b"  no domain name");
    }
}
