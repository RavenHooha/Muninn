//! The overlapped side of Winsock against real servers: a DNS question
//! asked over UDP with WSASendTo and answered into WSARecvFrom, once on
//! an event and once on a completion port, and a page read over TCP on
//! a completion port. It is how Chromium does all of its networking.

use crate::{number, say};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

type Handle = *mut c_void;

#[repr(C)]
struct WsaBuf {
    length: u32,
    buffer: *mut u8,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u64,
    event: Handle,
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn connect(s: usize, name: *const c_void, length: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn inet_addr(text: *const u8) -> u32;
    fn WSAGetLastError() -> i32;
    fn WSASend(s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, overlapped: *mut Overlapped, routine: usize) -> i32;
    fn WSASendTo(s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, to: *const u8, to_length: i32, overlapped: *mut Overlapped, routine: usize) -> i32;
    fn WSARecv(s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, overlapped: *mut Overlapped, routine: usize) -> i32;
    fn WSARecvFrom(s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, from: *mut u8, from_length: *mut i32, overlapped: *mut Overlapped, routine: usize) -> i32;
    fn WSAGetOverlappedResult(s: usize, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32, flags: *mut u32) -> i32;
}

#[link(name = "iphlpapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetNetworkParams(info: *mut u8, size: *mut u32) -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, overlapped: *mut *mut Overlapped, ms: u32) -> i32;
}

const PENDING: i32 = 997;

/// In FIXED_INFO, where the first DNS server's address is, as text:
/// after two names of 132 bytes, a pointer, and the list's own link.
const DNS_SERVER: usize = 280;

static mut PARAMS: [u8; 4096] = [0; 4096];
static mut ANSWER: [u8; 1024] = [0; 1024];
static mut TEXT: [u8; 4096] = [0; 4096];

/// "example.com, A, IN", with recursion wanted.
static QUESTION: [u8; 29] = *b"\x4D\x4E\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01";

/// Asks the resolver for example.com. Returns 0, or which step failed.
///
/// A datagram can be lost, so the question is sent again, up to four
/// times, while the one receive waits.
unsafe fn ask(server: u32, port: Handle) -> u32 {
    unsafe {
        let s = socket(2, 2, 17);
        if s == usize::MAX {
            return 1;
        }
        let ip = server.to_le_bytes();
        let to: [u8; 16] = [2, 0, 0, 53, ip[0], ip[1], ip[2], ip[3], 0, 0, 0, 0, 0, 0, 0, 0];
        let event = if port.is_null() { CreateEventW(null_mut(), 1, 0, null()) } else { null_mut() };
        if !port.is_null() && CreateIoCompletionPort(s as Handle, port, 53, 0) != port {
            return 2;
        }
        let answer = (&raw mut ANSWER).cast::<u8>();
        // The header in one buffer and the rest in another.
        let q = (&raw const QUESTION).cast::<u8>() as *mut u8;
        let question = [WsaBuf { length: 12, buffer: q }, WsaBuf { length: 17, buffer: q.add(12) }];
        let into = [WsaBuf { length: 12, buffer: answer }, WsaBuf { length: 1000, buffer: answer.add(12) }];
        let mut from = [0u8; 16];
        let mut from_length = 16i32;
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, event };
        let (mut sent, mut got, mut flags) = (0u32, 0u32, 0u32);
        let mut waiting = false;
        let mut arrived = false;
        for _ in 0..4 {
            if WSASendTo(s, question.as_ptr(), 2, &mut sent, 0, to.as_ptr(), 16, null_mut(), 0) != 0 || sent != 29 {
                return 3;
            }
            if !waiting {
                let r = WSARecvFrom(s, into.as_ptr(), 2, null_mut(), &mut flags, from.as_mut_ptr(), &mut from_length, &mut ov, 0);
                if r != 0 && WSAGetLastError() != PENDING {
                    return 4;
                }
                waiting = true;
            }
            arrived = if port.is_null() {
                WaitForSingleObject(event, 2000) == 0
            } else {
                let (mut key, mut which) = (0usize, null_mut());
                GetQueuedCompletionStatus(port, &mut got, &mut key, &mut which, 2000) == 1 && key == 53 && which == &raw mut ov
            };
            if arrived {
                break;
            }
        }
        if !arrived {
            return 5;
        }
        if WSAGetOverlappedResult(s, &mut ov, &mut got, 0, &mut flags) == 0 {
            return 6;
        }
        closesocket(s);
        // From the server, to this question, an answer, no error, and at
        // least one address.
        let a = |i: usize| answer.add(i).read();
        let right = from_length == 16 && from[3] == 53 && from[4] == ip[0] && from[7] == ip[3]
            && got > 29 && a(0) == 0x4D && a(1) == 0x4E && a(2) & 0x80 != 0 && a(3) & 0xF == 0 && a(7) > 0;
        if right { 0 } else { 7 }
    }
}

/// Both ways of asking. Returns 0, or 10 or 20 and the step.
pub unsafe fn names(port: Handle) -> u32 {
    unsafe {
        let mut size = 4096u32;
        if GetNetworkParams((&raw mut PARAMS).cast(), &mut size) != 0 {
            return 1;
        }
        let server = inet_addr((&raw const PARAMS).cast::<u8>().add(DNS_SERVER));
        if server == 0 || server == u32::MAX {
            return 2;
        }
        match ask(server, null_mut()) {
            0 => say("  DNS over UDP: asked with WSASendTo, answered into WSARecvFrom on an event\n"),
            n => return 10 + n,
        }
        match ask(server, port) {
            0 => say("  DNS over UDP: the same on a completion port\n"),
            n => return 20 + n,
        }
        0
    }
}

pub unsafe fn port() -> Handle {
    unsafe { CreateIoCompletionPort(usize::MAX as Handle, null_mut(), 0, 1) }
}

/// The page once more, over TCP on the completion port. Returns 0, or
/// which step failed.
pub unsafe fn page(address: *const c_void, port: Handle, request: &[u8]) -> u32 {
    unsafe {
        let s = socket(2, 1, 6);
        if s == usize::MAX || connect(s, address, 16) != 0 {
            return 1;
        }
        if CreateIoCompletionPort(s as Handle, port, 80, 0) != port {
            return 2;
        }
        let text = (&raw mut TEXT).cast::<u8>();
        let (mut bytes, mut flags, mut key, mut which) = (0u32, 0u32, 0usize, null_mut());
        // The first receive is made before the request, so it has to wait.
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, event: null_mut() };
        let into = WsaBuf { length: 512, buffer: text };
        if WSARecv(s, &into, 1, null_mut(), &mut flags, &mut ov, 0) == 0 || WSAGetLastError() != PENDING {
            return 3;
        }
        let mut sending = Overlapped { internal: 0, internal_high: 0, offset: 0, event: null_mut() };
        let out = WsaBuf { length: request.len() as u32, buffer: request.as_ptr() as *mut u8 };
        if WSASend(s, &out, 1, null_mut(), 0, &mut sending, 0) != 0 {
            return 4;
        }
        if GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut which, 5000) != 1
            || which != &raw mut sending || bytes as usize != request.len() || key != 80
        {
            return 5;
        }
        let mut have = 0u32;
        let mut reads = 0u32;
        loop {
            if GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut which, 15000) != 1 || which != &raw mut ov {
                return 6;
            }
            // Nothing, successfully: the server has finished.
            if bytes == 0 {
                break;
            }
            have += bytes;
            reads += 1;
            if have + 512 > 4096 {
                break;
            }
            let into = WsaBuf { length: 512, buffer: text.add(have as usize) };
            if WSARecv(s, &into, 1, null_mut(), &mut flags, &mut ov, 0) != 0 && WSAGetLastError() != PENDING {
                return 7;
            }
        }
        closesocket(s);
        if have < 200 || core::slice::from_raw_parts(text, 7) != b"HTTP/1." {
            return 8;
        }
        say("  the page again, on a completion port: ");
        number(have);
        say(" bytes in ");
        number(reads);
        say(" receives\n");
        0
    }
}
