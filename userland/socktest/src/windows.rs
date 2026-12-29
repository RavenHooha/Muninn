//! WSAAsyncSelect: a socket that tells a window.

use crate::api::*;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[repr(C)]
struct Class {
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
struct Msg {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    at: [i32; 2],
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassW(class: *const Class) -> u16;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn CreateWindowExW(
        more: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, width: i32, height: i32,
        parent: Handle, menu: Handle, instance: Handle, parameter: *mut c_void,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PeekMessageW(msg: *mut Msg, window: Handle, first: u32, last: u32, how: u32) -> i32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAAsyncSelect(s: Socket, window: Handle, message: u32, bits: i32) -> i32;
}

const TOLD: u32 = 0x400 + 77;

/// The next of the socket's messages: its event, its error and which
/// socket. Nothing in it when none came in time.
unsafe fn next(ms: u64) -> (i32, i32, Socket) {
    unsafe {
        let began = GetTickCount64();
        loop {
            let mut m = Msg { window: null_mut(), message: 0, wparam: 0, lparam: 0, time: 0, at: [0; 2] };
            while PeekMessageW(&mut m, null_mut(), 0, 0, 1) != 0 {
                if m.message == TOLD {
                    return ((m.lparam & 0xFFFF) as i32, (m.lparam >> 16 & 0xFFFF) as i32, m.wparam);
                }
                DispatchMessageW(&m);
            }
            if GetTickCount64() - began > ms {
                return (0, 0, 0);
            }
            Sleep(1);
        }
    }
}

#[inline(never)]
pub unsafe fn run() {
    section("WSAAsyncSelect");
    unsafe {
        let class = [b's' as u16, b'k' as u16, 0];
        let c = Class {
            style: 0,
            procedure: DefWindowProcW,
            class_extra: 0,
            window_extra: 0,
            instance: null_mut(),
            icon: null_mut(),
            cursor: null_mut(),
            background: null_mut(),
            menu: null(),
            name: class.as_ptr(),
        };
        RegisterClassW(&c);
        let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 50, 50, null_mut(), null_mut(), null_mut(), null_mut());
        check(!w.is_null(), "a window, not shown", WSAGetLastError() as i64);
        let (l, port) = listener();
        let s = stream();
        let r = WSAAsyncSelect(s, w, TOLD, FD_CONNECT | FD_WRITE | FD_READ | FD_CLOSE);
        check(r == 0, "WSAAsyncSelect", WSAGetLastError() as i64);
        let r = connect(s, name(HOME, port).as_ptr(), 16);
        fails(r != 0, WSAEWOULDBLOCK, "  it is non-blocking now: connect is WSAEWOULDBLOCK");
        let a = next(5000);
        let b = next(5000);
        check(a == (FD_CONNECT, 0, s) && b == (FD_WRITE, 0, s), "  FD_CONNECT and then FD_WRITE, each a message", a.0 as i64);
        let c = accept(l, null_mut(), null_mut());
        put(c, b"12345678");
        let a = next(5000);
        check(a == (FD_READ, 0, s), "bytes arrive: FD_READ", a.0 as i64);
        check(next(50).0 == 0, "  once", 0);
        let mut buf = [0u8; 4];
        get(s, &mut buf);
        let a = next(5000);
        check(a == (FD_READ, 0, s), "  recv with some left over: again", a.0 as i64);
        get(s, &mut buf);
        check(next(50).0 == 0, "  and with none left: not", 0);
        closesocket(c);
        let a = next(5000);
        check(a == (FD_CLOSE, 0, s), "the other end closed: FD_CLOSE", a.0 as i64);
        check(next(50).0 == 0, "  once", 0);
        closesocket(s);

        let held = stream();
        bind_to(held, 0);
        let s = stream();
        WSAAsyncSelect(s, w, TOLD, FD_CONNECT | FD_WRITE | FD_CLOSE);
        connect(s, name(HOME, own(held)).as_ptr(), 16);
        let a = next(10_000);
        check(a == (FD_CONNECT, WSAECONNREFUSED, s), "refused: FD_CONNECT with WSAECONNREFUSED above it", a.1 as i64);
        for s in [s, held, l] {
            closesocket(s);
        }
        DestroyWindow(w);
    }
}
