//! select and WSAPoll.

use crate::api::*;
use core::ptr::{null, null_mut};

const POLLRDNORM: i16 = 0x100;
const POLLWRNORM: i16 = 0x10;
const POLLERR: i16 = 1;
const POLLHUP: i16 = 2;

pub unsafe fn run() {
    unsafe {
        selecting();
        polling();
    }
}

fn poll(s: Socket, ms: i32) -> i16 {
    let mut p = PollFd { s, asked: POLLRDNORM | POLLWRNORM, got: 0 };
    unsafe { WSAPoll(&mut p, 1, ms) };
    p.got
}

#[inline(never)]
unsafe fn selecting() {
    section("select");
    unsafe {
        let r = select(0, null_mut(), null_mut(), null_mut(), &[0, 0]);
        fails(r == -1, WSAEINVAL, "no sets: WSAEINVAL");
        let mut none = Set::of(&[]);
        let r = select(0, &mut none, null_mut(), null_mut(), &[0, 0]);
        fails(r == -1, WSAEINVAL, "an empty one: WSAEINVAL");
        let mut bad = Set::of(&[0x7F7F_0000]);
        let r = select(0, &mut bad, null_mut(), null_mut(), &[0, 0]);
        fails(r == -1, WSAENOTSOCK, "something that is no socket: WSAENOTSOCK");

        let (a, b) = pair();
        let (c, d) = pair();
        let mut rd = Set::of(&[a, b, c, d]);
        let began = GetTickCount64();
        let r = select(0, &mut rd, null_mut(), null_mut(), &[0, 100_000]);
        let took = GetTickCount64() - began;
        check(r == 0 && rd.is(&[]) && took >= 80, "nothing to read for 100 ms: 0, and the set emptied", took as i64);
        put(a, b"x");
        put(c, b"y");
        Sleep(20);
        let mut rd = Set::of(&[a, b, c, d]);
        let mut wr = Set::of(&[a, c]);
        let mut ex = Set::of(&[a, b, c, d]);
        let r = select(0, &mut rd, &mut wr, &mut ex, null());
        check(r == 4 && rd.is(&[b, d]) && wr.is(&[a, c]) && ex.is(&[]), "two to read and two to write: 4, each set with its own", r as i64);
        check(__WSAFDIsSet(b, &rd) != 0 && __WSAFDIsSet(a, &rd) == 0, "__WSAFDIsSet", 0);
        closesocket(a);
        Sleep(20);
        let mut buf = [0u8; 4];
        get(b, &mut buf);
        let mut rd = Set::of(&[b]);
        let r = select(0, &mut rd, null_mut(), null_mut(), &[1, 0]);
        check(r == 1 && get(b, &mut buf) == 0, "the end of the stream is readable", r as i64);
        let (l, port) = listener();
        let mut rd = Set::of(&[l]);
        check(select(0, &mut rd, null_mut(), null_mut(), &[0, 0]) == 0, "a listener with nobody there", 0);
        let e = stream();
        connect(e, name(HOME, port).as_ptr(), 16);
        let mut rd = Set::of(&[l]);
        check(select(0, &mut rd, null_mut(), null_mut(), &[1, 0]) == 1, "  and with somebody: readable", 0);
        for s in [b, c, d, e, l] {
            closesocket(s);
        }
    }
}

#[inline(never)]
unsafe fn polling() {
    section("WSAPoll");
    unsafe {
        let (a, b) = pair();
        check(poll(a, 1000) == POLLWRNORM, "connected: POLLWRNORM", poll(a, 0) as i64);
        put(b, b"x");
        Sleep(20);
        check(poll(a, 0) == POLLWRNORM | POLLRDNORM, "a byte: POLLRDNORM as well", poll(a, 0) as i64);
        let mut buf = [0u8; 4];
        get(a, &mut buf);
        shutdown(b, 1);
        Sleep(20);
        let p = poll(a, 0);
        check(p & POLLHUP != 0 && p & POLLWRNORM != 0, "the other end finished sending: POLLHUP, and still writable", p as i64);
        closesocket(a);
        closesocket(b);
        let (a, b) = pair();
        abortive(b);
        closesocket(b);
        Sleep(20);
        let p = poll(a, 0);
        check(p & (POLLHUP | POLLERR) == POLLHUP | POLLERR, "a reset: POLLERR and POLLHUP", p as i64);
        closesocket(a);

        let u = datagram();
        bind_to(u, 0);
        check(poll(u, 0) == POLLWRNORM, "a datagram socket: POLLWRNORM", poll(u, 0) as i64);
        let v = datagram();
        sendto(v, null(), 0, 0, name(HOME, own(u)).as_ptr(), 16);
        Sleep(20);
        check(poll(u, 0) == POLLWRNORM | POLLRDNORM, "  with an empty datagram: POLLRDNORM", poll(u, 0) as i64);
        let mut n = 77;
        ioctlsocket(u, FIONREAD, &mut n);
        check(n == 1, "  FIONREAD: 1, so that it is not taken for none", n as i64);
        sendto(v, b"12345".as_ptr(), 5, 0, name(HOME, own(u)).as_ptr(), 16);
        sendto(v, b"123".as_ptr(), 3, 0, name(HOME, own(u)).as_ptr(), 16);
        Sleep(20);
        ioctlsocket(u, FIONREAD, &mut n);
        check(n == 8, "  and with five bytes and three behind it: 8", n as i64);
        closesocket(u);
        closesocket(v);

        let held = stream();
        bind_to(held, 0);
        let s = stream();
        nonblocking(s, true);
        check(poll(s, 0) == 0, "a stream not connected: nothing", poll(s, 0) as i64);
        connect(s, name(HOME, own(held)).as_ptr(), 16);
        let mut p = PollFd { s, asked: POLLWRNORM, got: 0 };
        let r = WSAPoll(&mut p, 1, 10_000);
        check(r == 1 && p.got & POLLERR != 0 && p.got & POLLHUP != 0, "a connect refused: POLLERR and POLLHUP", p.got as i64);
        closesocket(s);
        closesocket(held);
    }
}
