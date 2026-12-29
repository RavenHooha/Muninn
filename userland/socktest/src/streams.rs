//! TCP between two sockets of this program: connecting with and without
//! waiting, refusals, what each end hears of the other's closing, and a
//! lot of bytes both ways.

use crate::api::*;
use core::ffi::c_void;
use core::ptr::null_mut;

pub unsafe fn run() {
    unsafe {
        connecting();
        refused();
        closing();
        full();
        both_ways();
        many();
    }
}

#[inline(never)]
unsafe fn connecting() {
    section("connecting without waiting");
    unsafe {
        let (l, port) = listener();
        let to = name(HOME, port);
        let s = stream();
        nonblocking(s, true);
        let r = connect(s, to.as_ptr(), 16);
        fails(r != 0, WSAEWOULDBLOCK, "connect on a non-blocking socket: WSAEWOULDBLOCK");
        let mut w = Set::of(&[s]);
        let mut x = Set::of(&[s]);
        let n = select(0, null_mut(), &mut w, &mut x, &[5, 0]);
        check(n == 1 && w.is(&[s]) && x.is(&[]), "  select says it can be written to: connected", n as i64);
        check(option(s, SO_ERROR) == 0, "  SO_ERROR: 0", option(s, SO_ERROR) as i64);
        let r = connect(s, to.as_ptr(), 16);
        fails(r != 0, WSAEISCONN, "  connect again: WSAEISCONN");
        let mut byte = [0u8; 4];
        let r = get(s, &mut byte);
        fails(r == -1, WSAEWOULDBLOCK, "  nothing to receive: WSAEWOULDBLOCK");
        let b = accept(l, null_mut(), null_mut());
        check(b != NONE && put(b, b"hi") == 2, "the other end sends", 0);
        let mut rd = Set::of(&[s]);
        select(0, &mut rd, null_mut(), null_mut(), &[5, 0]);
        check(rd.is(&[s]) && get(s, &mut byte) == 2 && &byte[..2] == b"hi", "  and it arrives", byte[0] as i64);

        let n = stream();
        let r = put(n, b"x");
        fails(r == -1, WSAENOTCONN, "send on one never connected: WSAENOTCONN");
        let r = get(n, &mut byte);
        fails(r == -1, WSAENOTCONN, "  recv: WSAENOTCONN");
        let r = shutdown(n, 1);
        fails(r == -1, WSAENOTCONN, "  shutdown: WSAENOTCONN");
        let r = connect(n, to.as_ptr(), 8);
        fails(r == -1, WSAEFAULT, "connect with a name of eight bytes: WSAEFAULT");
        let r = connect(n, name(HOME, 0).as_ptr(), 16);
        fails(r == -1, WSAEADDRNOTAVAIL, "  to port 0: WSAEADDRNOTAVAIL");
        let r = connect(l, to.as_ptr(), 16);
        fails(r == -1, WSAEINVAL, "  on the listener: WSAEINVAL");
        nonblocking(l, true);
        let r = accept(l, null_mut(), null_mut()) == NONE;
        fails(r, WSAEWOULDBLOCK, "accept on a non-blocking listener with nobody there: WSAEWOULDBLOCK");
        for s in [s, b, n, l] {
            closesocket(s);
        }
    }
}

/// A port of 127.0.0.1 nobody listens on: held, and not listened to.
unsafe fn deaf() -> (Socket, [u8; 16]) {
    let s = stream();
    bind_to(s, 0);
    (s, name(HOME, own(s)))
}

#[inline(never)]
unsafe fn refused() {
    section("connections refused");
    unsafe {
        let (held, to) = deaf();
        let s = stream();
        let r = connect(s, to.as_ptr(), 16);
        fails(r != 0, WSAECONNREFUSED, "a blocking connect where nobody listens: WSAECONNREFUSED");
        let (l, port) = listener();
        let r = connect(s, name(HOME, port).as_ptr(), 16);
        check(r == 0, "  and the same socket connects elsewhere after", WSAGetLastError() as i64);
        closesocket(s);

        let s = stream();
        nonblocking(s, true);
        let r = connect(s, to.as_ptr(), 16);
        fails(r != 0, WSAEWOULDBLOCK, "without waiting: WSAEWOULDBLOCK");
        let mut w = Set::of(&[s]);
        let mut x = Set::of(&[s]);
        let n = select(0, null_mut(), &mut w, &mut x, &[10, 0]);
        check(n == 1 && w.is(&[]) && x.is(&[s]), "  select has it among the exceptions", n as i64);
        check(option(s, SO_ERROR) == WSAECONNREFUSED, "  SO_ERROR: WSAECONNREFUSED", option(s, SO_ERROR) as i64);
        closesocket(s);
        closesocket(l);
        closesocket(held);
    }
}

#[inline(never)]
unsafe fn closing() {
    section("how a connection ends");
    unsafe {
        let mut b4 = [0u8; 4];
        let (a, b) = pair();
        put(a, b"last");
        check(shutdown(a, 1) == 0, "shutdown for sending", WSAGetLastError() as i64);
        let r = put(a, b"more");
        fails(r == -1, WSAESHUTDOWN, "  send after it: WSAESHUTDOWN");
        check(get(b, &mut b4) == 4 && &b4 == b"last", "  what was sent before it arrives", 0);
        check(get(b, &mut b4) == 0, "  and then the end: 0", 0);
        check(get(b, &mut b4) == 0, "  0 again", 0);
        check(put(b, b"back") == 4 && get(a, &mut b4) == 4 && &b4 == b"back", "  the other direction still goes", 0);
        closesocket(b);
        check(get(a, &mut b4) == 0, "  until that ends too", 0);
        closesocket(a);

        let (a, b) = pair();
        shutdown(a, 0);
        let r = get(a, &mut b4);
        fails(r == -1, WSAESHUTDOWN, "recv after shutdown for receiving: WSAESHUTDOWN");
        closesocket(a);
        closesocket(b);

        // Closed with bytes still on their way: they arrive.
        let (a, b) = pair();
        static mut BIG: [u8; 40_000] = [7; 40_000];
        let big = &*(&raw const BIG);
        let r = put(a, big);
        closesocket(a);
        let mut n = 0;
        let mut into = [0u8; 1000];
        loop {
            let k = get(b, &mut into);
            if k <= 0 {
                break;
            }
            n += k;
        }
        check(r == 40_000 && n == 40_000, "40000 bytes sent and the socket closed at once: all arrive", n as i64);
        closesocket(b);

        let (a, b) = pair();
        abortive(a);
        closesocket(a);
        Sleep(50);
        let r = get(b, &mut b4);
        fails(r == -1, WSAECONNRESET, "closed with SO_LINGER 0: the other end's recv is WSAECONNRESET");
        closesocket(b);
    }
}

#[inline(never)]
unsafe fn full() {
    section("a receiver that does not");
    unsafe {
        let (a, b) = pair();
        nonblocking(a, true);
        static mut BLOCK: [u8; 65_536] = [0; 65_536];
        let block = &mut *(&raw mut BLOCK);
        let mut went = 0u64;
        let mut stuck = false;
        for _ in 0..2000 {
            let r = put(a, block);
            if r == -1 {
                stuck = WSAGetLastError() == WSAEWOULDBLOCK;
                if !stuck {
                    break;
                }
                Sleep(20);
                let again = put(a, block);
                if again == -1 {
                    break;
                }
                went += again as u64;
            } else {
                went += r as u64;
            }
        }
        check(stuck && went > 0, "send until it would not go: WSAEWOULDBLOCK", went as i64);
        let mut w = Set::of(&[a]);
        let n = select(0, null_mut(), &mut w, null_mut(), &[0, 50_000]);
        check(n == 0 && w.is(&[]), "  select: not writable", n as i64);
        let mut came = 0u64;
        nonblocking(b, true);
        loop {
            let r = get(b, block);
            if r <= 0 {
                let mut rd = Set::of(&[b]);
                if select(0, &mut rd, null_mut(), null_mut(), &[0, 300_000]) == 0 {
                    break;
                }
                continue;
            }
            came += r as u64;
        }
        check(came == went, "  all that went is received", came as i64 - went as i64);
        let mut w = Set::of(&[a]);
        let n = select(0, null_mut(), &mut w, null_mut(), &[5, 0]);
        check(n == 1, "  and then it is writable again", n as i64);
        closesocket(a);
        closesocket(b);
    }
}

const TOTAL: usize = 3_000_000;

fn pattern(i: usize) -> u8 {
    (i as u32).wrapping_mul(2_654_435_761).rotate_left(9) as u8
}

/// Sends the pattern, blocking, from a thread of its own.
unsafe extern "system" fn sender(s: *mut c_void) -> u32 {
    let mut chunk = [0u8; 3001];
    let mut at = 0;
    while at < TOTAL {
        let n = chunk.len().min(TOTAL - at);
        for (i, c) in chunk[..n].iter_mut().enumerate() {
            *c = pattern(at + i);
        }
        let mut done = 0;
        while done < n {
            let r = put(s as Socket, &chunk[done..n]);
            if r <= 0 {
                return 1;
            }
            done += r as usize;
        }
        at += n;
    }
    unsafe { shutdown(s as Socket, 1) };
    0
}

unsafe extern "system" fn receiver(s: *mut c_void) -> u32 {
    let mut chunk = [0u8; 2777];
    let mut at = 0;
    loop {
        let r = get(s as Socket, &mut chunk);
        if r < 0 {
            return 2;
        }
        if r == 0 {
            return if at == TOTAL { 0 } else { 3 };
        }
        for (i, c) in chunk[..r as usize].iter().enumerate() {
            if *c != pattern(at + i) {
                return 4;
            }
        }
        at += r as usize;
    }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
}

#[inline(never)]
unsafe fn both_ways() {
    section("three megabytes each way at once");
    unsafe {
        let (a, b) = pair();
        let began = GetTickCount64();
        let t = [(sender as unsafe extern "system" fn(*mut c_void) -> u32, a), (receiver, a), (sender, b), (receiver, b)]
            .map(|(f, s)| CreateThread(null_mut(), 0, f, s as *mut c_void, 0, null_mut()));
        let mut codes = [9u32; 4];
        for i in 0..4 {
            if WaitForSingleObject(t[i], 60_000) == 0 {
                GetExitCodeThread(t[i], &mut codes[i]);
            }
        }
        let code = codes.iter().fold(0i64, |v, &c| v * 10 + c as i64);
        check(codes == [0; 4], "four threads, blocking: every byte, in order, and the end", code);
        say(b"        (");
        number((GetTickCount64() - began) as i64);
        say(b" ms)\n");
        closesocket(a);
        closesocket(b);
    }
}

#[inline(never)]
unsafe fn many() {
    section("many sockets");
    unsafe {
        const N: usize = 300;
        static mut HELD: [Socket; N] = [NONE; N];
        let held = &mut *(&raw mut HELD);
        let mut made = 0;
        for s in held.iter_mut() {
            *s = datagram();
            made += (*s != NONE && bind_to(*s, 0) == 0) as i64;
        }
        check(made == N as i64, "300 datagram sockets, each with a port", made);
        for s in held.iter() {
            closesocket(*s);
        }
        let l = stream();
        bind_to(l, 0);
        listen(l, 200);
        let to = name(HOME, own(l));
        let mut joined = 0;
        for i in 0..N / 2 {
            held[i] = stream();
            let r = connect(held[i], to.as_ptr(), 16);
            held[N / 2 + i] = accept(l, null_mut(), null_mut());
            joined += (r == 0 && held[N / 2 + i] != NONE) as i64;
        }
        check(joined == N as i64 / 2, "150 connections at once", joined);
        let mut right = 0;
        for i in 0..N / 2 {
            let mut b = [0u8; 2];
            let text = [i as u8, 0x55];
            right += (put(held[i], &text) == 2 && get(held[N / 2 + i], &mut b) == 2 && b == text) as i64;
        }
        check(right == N as i64 / 2, "  each with its own bytes", right);
        for s in held.iter() {
            closesocket(*s);
        }
        closesocket(l);
    }
}
