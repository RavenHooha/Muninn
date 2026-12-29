//! ws2_32's classic ordinals, its protocol database, and the database
//! calls' asynchronous forms. Unity's player imports getprotobyname
//! (#53), WSAAsyncGetHostByName (#103) and WSACancelAsyncRequest (#108)
//! by number, so each number is looked up the way the loader looks it
//! up and compared with the function of that name.

use crate::{check, check_val, last_error, section, set_last_error, Handle};
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
}

#[repr(C)]
struct ProtoEnt {
    name: *const u8,
    aliases: *const *const u8,
    proto: i16,
}

#[repr(C)]
struct HostEnt {
    name: *const u8,
    aliases: *const *const u8,
    family: i16,
    length: i16,
    list: *const *const u8,
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn inet_addr(text: *const u8) -> u32;
    fn getprotobyname(name: *const u8) -> *const ProtoEnt;
    fn getprotobynumber(number: i32) -> *const ProtoEnt;
    fn WSAAsyncGetHostByName(window: Handle, message: u32, name: *const u8, buffer: *mut u8, length: i32) -> usize;
    fn WSAAsyncGetProtoByName(window: Handle, message: u32, name: *const u8, buffer: *mut u8, length: i32) -> usize;
    fn WSACancelAsyncRequest(task: usize) -> i32;
}

#[repr(C)]
struct Msg {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn PeekMessageW(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                       parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
}

const WSAEINVAL: u32 = 10022;
const WSAENOBUFS: u32 = 10055;
const WSANO_DATA: u32 = 11004;
const WM_USER: u32 = 0x400;
/// `HWND_MESSAGE`, the parent of a window that is only for messages.
const HWND_MESSAGE: isize = -3;

unsafe fn c_eq(p: *const u8, s: &[u8]) -> bool {
    unsafe { !p.is_null() && core::slice::from_raw_parts(p, s.len()) == s && p.add(s.len()).read() == 0 }
}

/// Pumps the queue until the reply for `task` comes, noting whether a
/// reply for `never` came first. Returns its lParam.
unsafe fn reply_for(window: Handle, task: usize, message: u32, never: usize, saw_never: &mut bool) -> Option<isize> {
    unsafe {
        let mut m: Msg = core::mem::zeroed();
        for _ in 0..500 {
            if PeekMessageW(&mut m, core::ptr::null_mut(), 0, 0, 1) == 0 {
                continue;
            }
            if m.message == message && m.window == window {
                if m.wparam == never {
                    *saw_never = true;
                }
                if m.wparam == task {
                    return Some(m.lparam);
                }
            }
        }
        None
    }
}

pub fn run() {
    section(b"ws2_32: the classic ordinals, by number");
    unsafe {
        let ws = GetModuleHandleA(b"ws2_32.dll\0".as_ptr());
        let pairs: [(u16, &[u8]); 9] = [
            (23, b"socket\0"),
            (53, b"getprotobyname\0"),
            (54, b"getprotobynumber\0"),
            (101, b"WSAAsyncSelect\0"),
            (103, b"WSAAsyncGetHostByName\0"),
            (104, b"WSAAsyncGetProtoByNumber\0"),
            (105, b"WSAAsyncGetProtoByName\0"),
            (108, b"WSACancelAsyncRequest\0"),
            (115, b"WSAStartup\0"),
        ];
        for (ordinal, name) in pairs {
            let by_number = GetProcAddress(ws, ordinal as usize as *const u8);
            let by_name = GetProcAddress(ws, name.as_ptr());
            let mut what = [0u8; 64];
            let mut n = 0;
            for &b in b"#".iter().chain(digits(ordinal).iter().filter(|&&d| d != 0)).chain(b" is ") {
                what[n] = b;
                n += 1;
            }
            for &b in &name[..name.len() - 1] {
                what[n] = b;
                n += 1;
            }
            check(!ws.is_null() && !by_number.is_null() && by_number == by_name, &what[..n]);
        }

        // inet_addr's answer goes straight into a sockaddr_in, so its
        // bytes in memory must be the address's octets in order.
        check(inet_addr(b"127.0.0.1\0".as_ptr()).to_ne_bytes() == [127, 0, 0, 1],
              b"inet_addr(\"127.0.0.1\") is in network order: 7F 00 00 01 in memory");

        section(b"ws2_32: the protocol database");
        let p = getprotobyname(b"TCP\0".as_ptr());
        check(!p.is_null() && c_eq((*p).name, b"tcp") && (*p).proto == 6
              && c_eq(*(*p).aliases, b"TCP") && (*(*p).aliases.add(1)).is_null(),
              b"getprotobyname(\"TCP\"): \"tcp\", 6, alias \"TCP\" - case ignored");
        let p = getprotobynumber(58);
        check(!p.is_null() && c_eq((*p).name, b"ipv6-icmp") && (*p).proto == 58, b"getprotobynumber(58): \"ipv6-icmp\"");
        set_last_error(0);
        check(getprotobyname(b"tcpx\0".as_ptr()).is_null() && last_error() == WSANO_DATA,
              b"getprotobyname(\"tcpx\"): null and WSANO_DATA");
        set_last_error(0);
        check(getprotobynumber(99).is_null() && last_error() == WSANO_DATA, b"getprotobynumber(99): WSANO_DATA");

        section(b"ws2_32: asynchronous lookups, answered by window message");
        let message = WM_USER + 7;
        let mut buffer = [0u64; 128];
        let base = buffer.as_mut_ptr() as *mut u8;
        // The replies are messages, so they need a window to go to.
        let window = CreateWindowExW(0, crate::w!("STATIC").as_ptr(), core::ptr::null(), 0, 0, 0, 0, 0,
                                     HWND_MESSAGE as Handle, core::ptr::null_mut(), core::ptr::null_mut(),
                                     core::ptr::null_mut());
        check(!window.is_null(), b"a window for the answers, for messages only");
        let first = WSAAsyncGetHostByName(window, message, b"127.0.0.1\0".as_ptr(), base, 1024);
        check(first != 0, b"WSAAsyncGetHostByName(\"127.0.0.1\") gives a task handle");
        let mut ignored = false;
        let reply = reply_for(window, first, message, 0, &mut ignored);
        // The HOSTENT (32 bytes), its alias list (8), its address list
        // (16), the address (4) and the name with its NUL (10): 70.
        check_val(reply == Some(70), b"  the message comes, lParam: 70 bytes needed, no error",
                  reply.unwrap_or(-1) as u64);
        let host = &*(base as *const HostEnt);
        check(c_eq(host.name, b"127.0.0.1") && host.family == 2 && host.length == 4
              && (*host.aliases).is_null()
              && core::slice::from_raw_parts(*host.list, 4) == [127, 0, 0, 1] && (*host.list.add(1)).is_null(),
              b"  the HOSTENT in the buffer: the name, AF_INET, 127.0.0.1, no aliases");

        let short = WSAAsyncGetHostByName(window, message, b"10.0.2.15\0".as_ptr(), base, 16);
        let reply = reply_for(window, short, message, 0, &mut ignored);
        check_val(reply == Some(70 | ((WSAENOBUFS as isize) << 16)),
                  b"  a 16-byte buffer: WSAENOBUFS, and the 70 it needed", reply.unwrap_or(-1) as u64);

        let unknown = WSAAsyncGetHostByName(window, message, b"\0".as_ptr(), base, 1024);
        let reply = reply_for(window, unknown, message, 0, &mut ignored);
        check_val(reply == Some((11001isize) << 16), b"  no name: WSAHOST_NOT_FOUND in the message",
                  reply.unwrap_or(-1) as u64);

        let cancelled = WSAAsyncGetHostByName(window, message, b"127.0.0.1\0".as_ptr(), base, 1024);
        check(cancelled != 0 && WSACancelAsyncRequest(cancelled) == 0,
              b"WSACancelAsyncRequest before the message is posted: 0");
        set_last_error(0);
        check(WSACancelAsyncRequest(cancelled) == -1 && last_error() == WSAEINVAL,
              b"  cancelling it again: WSAEINVAL");
        set_last_error(0);
        check(WSACancelAsyncRequest(first) == -1 && last_error() == WSAEINVAL,
              b"  cancelling one whose message came: WSAEINVAL, as on Windows");
        let after = WSAAsyncGetProtoByName(window, message, b"udp\0".as_ptr(), base, 1024);
        let mut saw_cancelled = false;
        let reply = reply_for(window, after, message, cancelled, &mut saw_cancelled);
        check(!saw_cancelled, b"  and the cancelled task's message never comes");
        // PROTOENT (24), alias list (16), "udp" and "UDP" with NULs: 48.
        let proto = &*(base as *const ProtoEnt);
        check(reply == Some(48) && c_eq(proto.name, b"udp") && proto.proto == 17 && c_eq(*proto.aliases, b"UDP"),
              b"WSAAsyncGetProtoByName(\"udp\"): a PROTOENT in the buffer, 48 bytes");
        check(DestroyWindow(window) != 0, b"the answers' window is put away");
    }
}

/// An ordinal's decimal digits, unused places zero.
fn digits(v: u16) -> [u8; 5] {
    let mut out = [0u8; 5];
    let mut tmp = [0u8; 5];
    let mut k = 0;
    let mut v = v;
    loop {
        tmp[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..k {
        out[i] = tmp[k - 1 - i];
    }
    out
}
