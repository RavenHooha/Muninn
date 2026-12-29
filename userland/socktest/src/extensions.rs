//! WSAIoctl and the functions it hands out, and sends that wait.

use crate::api::*;
use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::{null, null_mut};

pub unsafe fn run() {
    unsafe {
        ioctls();
        connectex();
        acceptex();
        disconnectex();
        transmitfile();
        messages();
        sends_that_wait();
    }
}

#[inline(never)]
unsafe fn ioctls() {
    section("WSAIoctl");
    unsafe {
        let s = stream();
        let (mut out, mut n) = ([0u64; 4], 0u32);
        let into = out.as_mut_ptr() as *mut c_void;
        let r = WSAIoctl(s, 0xC800_7777, null(), 0, into, 32, &mut n, null_mut(), 0);
        fails(r == -1, WSAEOPNOTSUPP, "a code there is not: WSAEOPNOTSUPP");
        let nobody = Guid(1, 2, 3, [4; 8]);
        let r = WSAIoctl(s, GET_EXTENSION, &nobody as *const Guid as *const c_void, 16, into, 8, &mut n, null_mut(), 0);
        fails(r == -1 && out[0] == 0, WSAEINVAL, "a function there is not: WSAEINVAL");
        let r = WSAIoctl(s, GET_EXTENSION, &CONNECTEX as *const Guid as *const c_void, 16, into, 4, &mut n, null_mut(), 0);
        fails(r == -1, WSAEFAULT, "four bytes for a pointer: WSAEFAULT");
        let on = 1u32;
        let r = WSAIoctl(s, FIONBIO as u32, &raw const on as *const c_void, 4, null_mut(), 0, &mut n, null_mut(), 0);
        let mut b = [0u8; 1];
        let q = get(s, &mut b);
        check(r == 0 && q == -1, "FIONBIO", r as i64);
        out[0] = 0;
        let r = WSAIoctl(s, 0x4800_0022, null(), 0, into, 8, &mut n, null_mut(), 0);
        check(r == 0 && n == 8 && out[0] != 0, "SIO_BASE_HANDLE: a socket", out[0] as i64);
        let r = WSAIoctl(0x7F7F_0000, FIONBIO as u32, &raw const on as *const c_void, 4, null_mut(), 0, &mut n, null_mut(), 0);
        fails(r == -1, WSAENOTSOCK, "no socket: WSAENOTSOCK");
        let (a, c) = pair();
        put(a, b"12345");
        Sleep(20);
        let r = WSAIoctl(c, FIONREAD as u32, null(), 0, into, 4, &mut n, null_mut(), 0);
        check(r == 0 && n == 4 && out[0] as u32 == 5, "FIONREAD: 5", out[0] as u32 as i64);
        let keep = [1u32, 10_000, 1000];
        let r = WSAIoctl(a, 0x9800_0004, keep.as_ptr() as *const c_void, 12, null_mut(), 0, &mut n, null_mut(), 0);
        check(r == 0, "SIO_KEEPALIVE_VALS", WSAGetLastError() as i64);
        for s in [s, a, c] {
            closesocket(s);
        }
    }
}

#[inline(never)]
unsafe fn connectex() {
    section("ConnectEx");
    unsafe {
        let (l, port) = listener();
        let s = stream();
        let f = extension(s, &CONNECTEX);
        check(!f.is_null(), "there is one", WSAGetLastError() as i64);
        if f.is_null() {
            return;
        }
        let f: ConnectEx = transmute(f);
        let to = name(HOME, port);
        let mut ov = Overlapped::with(event());
        let mut sent = 0;
        let r = f(s, to.as_ptr(), 16, null(), 0, &mut sent, &mut ov);
        fails(r == 0, WSAEINVAL, "on a socket that is not bound: WSAEINVAL");
        bind_to(s, 0);
        let r = f(s, to.as_ptr(), 16, b"hello".as_ptr(), 5, &mut sent, &mut ov);
        check(r == 1 || WSAGetLastError() == PENDING, "bound, with five bytes to send: started", WSAGetLastError() as i64);
        let (e, n) = finished(s, &mut ov, 5000);
        check(e == 0 && n == 5, "  finished, five bytes sent", e as i64);
        let c = accept(l, null_mut(), null_mut());
        let mut b = [0u8; 5];
        check(get(c, &mut b) == 5 && &b == b"hello", "  and received", 0);
        let mut n16 = [0u8; 16];
        let mut len = 16;
        let r = getpeername(s, n16.as_mut_ptr(), &mut len);
        fails(r == -1, WSAENOTCONN, "getpeername before SO_UPDATE_CONNECT_CONTEXT: WSAENOTCONN");
        let r = setsockopt(s, SOL_SOCKET, SO_UPDATE_CONNECT_CONTEXT, null(), 0);
        let q = getpeername(s, n16.as_mut_ptr(), &mut len);
        check(r == 0 && q == 0 && n16 == to, "  and after it: the address", r as i64);
        closesocket(s);
        closesocket(c);

        let held = stream();
        bind_to(held, 0);
        let s = stream();
        bind_to(s, 0);
        ResetEvent(ov.event);
        f(s, name(HOME, own(held)).as_ptr(), 16, null(), 0, &mut sent, &mut ov);
        let (e, _) = finished(s, &mut ov, 10_000);
        check(e == WSAECONNREFUSED, "where nobody listens: WSAECONNREFUSED", e as i64);
        for s in [s, held, l] {
            closesocket(s);
        }
        CloseHandle(ov.event);
    }
}

#[inline(never)]
unsafe fn acceptex() {
    section("AcceptEx");
    unsafe {
        let (l, port) = listener();
        let f = extension(l, &ACCEPTEX);
        let g = extension(l, &ACCEPTEXSOCKADDRS);
        check(!f.is_null() && !g.is_null(), "there is one, and GetAcceptExSockaddrs", WSAGetLastError() as i64);
        if f.is_null() || g.is_null() {
            return;
        }
        let f: AcceptEx = transmute(f);
        let g: AcceptAddrs = transmute(g);
        let to = name(HOME, port);
        let iocp = CreateIoCompletionPort(l as Handle, null_mut(), 7, 1);
        let mut out = [0u8; 128];
        let mut n = 0;
        let s = stream();
        let mut ov = Overlapped::with(null_mut());
        let r = f(l, s, out.as_mut_ptr(), 0, 32, 32, &mut n, &mut ov);
        fails(r == 0, PENDING, "nobody there yet: ERROR_IO_PENDING");
        let c = stream();
        connect(c, to.as_ptr(), 16);
        let (mut key, mut which) = (0usize, null_mut());
        let r = GetQueuedCompletionStatus(iocp, &mut n, &mut key, &mut which, 5000);
        check(r == 1 && key == 7 && which == &raw mut ov && n == 0, "  somebody connects: finished, on the completion port", r as i64);
        let (mut mine, mut theirs, mut a, mut b) = (null_mut(), null_mut(), 0, 0);
        g(out.as_ptr(), 0, 32, 32, &mut mine, &mut a, &mut theirs, &mut b);
        let right = !mine.is_null() && a == 16 && b == 16
            && core::slice::from_raw_parts(mine, 16) == &to[..]
            && core::slice::from_raw_parts(theirs, 16) == &name(HOME, own(c))[..];
        check(right, "  GetAcceptExSockaddrs: both addresses", a as i64);
        let r = setsockopt(s, SOL_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, &raw const l as *const u8, 8);
        let mut n16 = [0u8; 16];
        let mut len = 16;
        let q = getpeername(s, n16.as_mut_ptr(), &mut len);
        check(r == 0 && q == 0 && port_of(&n16) == own(c), "  SO_UPDATE_ACCEPT_CONTEXT, and getpeername", r as i64);
        let mut buf = [0u8; 4];
        check(put(c, b"in") == 2 && get(s, &mut buf) == 2 && put(s, b"out") == 3 && get(c, &mut buf) == 3,
              "  the two can talk", 0);
        closesocket(s);
        closesocket(c);

        // With room for data it finishes with the first of it.
        let s = stream();
        let r = f(l, s, out.as_mut_ptr(), 64, 32, 32, &mut n, &mut ov);
        fails(r == 0, PENDING, "with room for 64 bytes: pending");
        let c = stream();
        connect(c, to.as_ptr(), 16);
        let r = GetQueuedCompletionStatus(iocp, &mut n, &mut key, &mut which, 60);
        check(r == 0 && which.is_null(), "  still pending when somebody has connected", r as i64);
        put(c, b"first");
        let r = GetQueuedCompletionStatus(iocp, &mut n, &mut key, &mut which, 5000);
        check(r == 1 && n == 5 && &out[..5] == b"first", "  and finished with what they send", n as i64);
        closesocket(c);
        closesocket(s);

        let s = stream();
        f(l, s, out.as_mut_ptr(), 0, 32, 32, &mut n, &mut ov);
        closesocket(l);
        let r = GetQueuedCompletionStatus(iocp, &mut n, &mut key, &mut which, 5000);
        let e = WSAGetLastError();
        check(r == 0 && which == &raw mut ov && e == ABORTED, "the listener closed: ERROR_OPERATION_ABORTED", e as i64);
        closesocket(s);
        CloseHandle(iocp);
    }
}

#[inline(never)]
unsafe fn disconnectex() {
    section("DisconnectEx");
    unsafe {
        let (a, b) = pair();
        let f = extension(a, &DISCONNECTEX);
        check(!f.is_null(), "there is one", WSAGetLastError() as i64);
        if f.is_null() {
            return;
        }
        let f: DisconnectEx = transmute(f);
        let mut buf = [0u8; 4];
        let r = f(a, null_mut(), 0, 0);
        check(r == 1, "it disconnects", WSAGetLastError() as i64);
        check(get(b, &mut buf) == 0, "  and the other end hears the end", 0);
        let r = put(a, b"x");
        check(r == -1, "  send is refused", WSAGetLastError() as i64);
        closesocket(a);
        closesocket(b);
        let s = stream();
        let r = f(s, null_mut(), 0, 0);
        fails(r == 0, WSAENOTCONN, "one that is not connected: WSAENOTCONN");
        closesocket(s);
    }
}

fn wide(into: &mut [u16], at: usize, text: &[u8]) {
    for (i, c) in text.iter().enumerate() {
        into[at + i] = *c as u16;
    }
    into[at + text.len()] = 0;
}

#[inline(never)]
unsafe fn transmitfile() {
    section("TransmitFile");
    unsafe {
        let (a, b) = pair();
        let f = extension(a, &TRANSMITFILE);
        check(!f.is_null(), "there is one", WSAGetLastError() as i64);
        if f.is_null() {
            return;
        }
        let f: TransmitFile = transmute(f);
        let mut path = [0u16; 300];
        let n = GetTempPathW(260, path.as_mut_ptr()) as usize;
        wide(&mut path, n, b"socktest.tmp");
        // Read and write, made anew, deleted when it is closed.
        let file = CreateFileW(path.as_ptr(), 0xC001_0000, 0, null_mut(), 2, 0x0400_0000, null_mut());
        if file as isize == -1 {
            check(false, "a file to send", WSAGetLastError() as i64);
            return;
        }
        static mut TEXT: [u8; 30_000] = [0; 30_000];
        let text = &mut *(&raw mut TEXT);
        for (i, c) in text.iter_mut().enumerate() {
            *c = (i * 7 / 3) as u8;
        }
        let mut n = 0;
        WriteFile(file, text.as_ptr(), 30_000, &mut n, null_mut());
        // From byte 1000, with a word before it and one after.
        let around = [b"head".as_ptr() as usize, 4, b"tail!".as_ptr() as usize, 5];
        let mut ov = Overlapped::with(event());
        ov.offset = 1000;
        let r = f(a, file, 0, 0, &mut ov, &around, 0);
        check(r == 1 || WSAGetLastError() == PENDING, "from byte 1000, with a head and a tail", WSAGetLastError() as i64);
        static mut CAME: [u8; 40_000] = [0; 40_000];
        let came = &mut *(&raw mut CAME);
        let mut have = 0;
        set_option(b, SO_RCVTIMEO, 5000);
        while have < 29_009 {
            let k = get(b, &mut came[have..]);
            if k <= 0 {
                break;
            }
            have += k as usize;
        }
        check(have == 29_009 && &came[..4] == b"head" && came[4..29_004] == text[1000..] && &came[29_004..29_009] == b"tail!",
              "  29009 bytes, the right ones", have as i64);
        let (e, n) = finished(a, &mut ov, 5000);
        check(e == 0 && n == 29_009, "  and finished, with that count", n as i64);
        CloseHandle(file);
        CloseHandle(ov.event);
        closesocket(a);
        closesocket(b);
    }
}

#[inline(never)]
unsafe fn messages() {
    section("WSASendMsg and WSARecvMsg");
    unsafe {
        let a = datagram();
        let b = datagram();
        bind_to(a, 0);
        bind_to(b, 0);
        let f = extension(a, &RECVMSG);
        let g = extension(a, &SENDMSG);
        check(!f.is_null() && !g.is_null(), "there are both", WSAGetLastError() as i64);
        if f.is_null() || g.is_null() {
            return;
        }
        let f: RecvMsg = transmute(f);
        let g: SendMsg = transmute(g);
        let mut to = name(HOME, own(b));
        let mut parts = [Buf { length: 3, at: b"abc".as_ptr() as *mut u8 }, Buf { length: 2, at: b"de".as_ptr() as *mut u8 }];
        let none = Buf { length: 0, at: null_mut() };
        let out = Message { name: to.as_mut_ptr(), name_length: 16, buffers: parts.as_mut_ptr(), count: 2, control: none, flags: 0 };
        let mut n = 0;
        let r = g(a, &out, 0, &mut n, null_mut(), 0);
        check(r == 0 && n == 5, "WSASendMsg of two buffers", if r == 0 { n as i64 } else { WSAGetLastError() as i64 });
        let mut buf = [0u8; 8];
        let mut from = [0u8; 16];
        let mut into = Buf { length: 8, at: buf.as_mut_ptr() };
        let mut m = Message { name: from.as_mut_ptr(), name_length: 16, buffers: &mut into, count: 1, control: none, flags: 0 };
        let r = f(b, &mut m, &mut n, null_mut(), 0);
        check(r == 0 && n == 5 && &buf[..5] == b"abcde" && port_of(&from) == own(a) && m.flags == 0,
              "WSARecvMsg: the bytes and the sender", if r == 0 { n as i64 } else { WSAGetLastError() as i64 });
        let mut ov = Overlapped::with(event());
        let r = f(b, &mut m, null_mut(), &mut ov, 0);
        fails(r == -1, PENDING, "  overlapped with nothing there: pending");
        g(a, &out, 0, &mut n, null_mut(), 0);
        let (e, n) = finished(b, &mut ov, 5000);
        check(e == 0 && n == 5, "  and finished when it comes", e as i64);
        closesocket(a);
        closesocket(b);
        CloseHandle(ov.event);
    }
}

#[inline(never)]
unsafe fn sends_that_wait() {
    section("overlapped sends");
    unsafe {
        let (a, b) = pair();
        static mut OUT: [u8; 1 << 20] = [0; 1 << 20];
        static mut IN: [u8; 65_536] = [0; 65_536];
        let out = &mut *(&raw mut OUT);
        for (i, c) in out.iter_mut().enumerate() {
            *c = (i >> 8) as u8 ^ i as u8;
        }
        // Four megabytes nobody receives yet cannot all have gone.
        let buf = Buf { length: 1 << 20, at: out.as_mut_ptr() };
        let mut ovs = [const { Overlapped::with(null_mut()) }; 4];
        let mut waiting = 0;
        for o in ovs.iter_mut() {
            o.event = event();
            let mut n = 0;
            if WSASend(a, &buf, 1, &mut n, 0, o, 0) != 0 {
                waiting += (WSAGetLastError() == PENDING) as i64;
            }
        }
        check(waiting > 0, "four of a megabyte and no receiver: WSA_IO_PENDING", waiting);
        check(!is_set(ovs[3].event), "  the last is not finished", 0);
        let into = &mut *(&raw mut IN);
        let (mut have, mut wrong) = (0usize, 0i64);
        set_option(b, SO_RCVTIMEO, 5000);
        while have < 4 << 20 {
            let k = get(b, into);
            if k <= 0 {
                break;
            }
            for (i, c) in into[..k as usize].iter().enumerate() {
                let at = (have + i) & ((1 << 20) - 1);
                wrong += (*c != (at >> 8) as u8 ^ at as u8) as i64;
            }
            have += k as usize;
        }
        check(have == 4 << 20 && wrong == 0, "  received: all four, in order", have as i64);
        let mut done = 0;
        for o in ovs.iter_mut() {
            done += (finished(a, o, 5000) == (0, 1 << 20)) as i64;
        }
        check(done == 4, "  and all four finished, each with its megabyte", done);
        for o in ovs.iter() {
            CloseHandle(o.event);
        }
        closesocket(a);
        closesocket(b);
    }
}
