//! WSAEventSelect and WSAEnumNetworkEvents: what is recorded, when, and
//! what has to be called before it is recorded again.

use crate::api::*;
use core::ptr::null_mut;

pub unsafe fn run() {
    unsafe {
        connecting();
        reading();
        writing();
        accepting();
        closing();
        choosing();
        datagrams();
    }
}

#[inline(never)]
unsafe fn connecting() {
    section("events: FD_CONNECT");
    unsafe {
        let (l, port) = listener();
        let s = stream();
        let e = event();
        check(WSAEventSelect(s, e, FD_CONNECT | FD_WRITE | FD_READ | FD_CLOSE) == 0, "WSAEventSelect", 0);
        Sleep(20);
        check(!is_set(e), "  nothing yet on a socket that is not connected", 0);
        let r = connect(s, name(HOME, port).as_ptr(), 16);
        fails(r != 0, WSAEWOULDBLOCK, "  it is non-blocking now: connect is WSAEWOULDBLOCK");
        let ev = gather(s, e, FD_CONNECT | FD_WRITE, 5000);
        check(ev.bits == FD_CONNECT | FD_WRITE && ev.errors[CONNECT_BIT] == 0, "  FD_CONNECT with no error, and FD_WRITE", ev.bits as i64);
        check(!is_set(e), "  WSAEnumNetworkEvents unset the event", 0);
        let ev = news(s, e, 50);
        check(ev.bits == 0, "  once only", ev.bits as i64);
        closesocket(s);

        let held = stream();
        bind_to(held, 0);
        let s = stream();
        WSAEventSelect(s, e, FD_CONNECT | FD_WRITE | FD_CLOSE);
        connect(s, name(HOME, own(held)).as_ptr(), 16);
        let ev = gather(s, e, FD_CONNECT, 10_000);
        check(ev.bits == FD_CONNECT && ev.errors[CONNECT_BIT] == WSAECONNREFUSED,
              "refused: FD_CONNECT alone, with WSAECONNREFUSED", ev.errors[CONNECT_BIT] as i64);
        let r = connect(s, name(HOME, port).as_ptr(), 16);
        fails(r != 0, WSAEWOULDBLOCK, "  connect again, somewhere else: WSAEWOULDBLOCK");
        let ev = gather(s, e, FD_CONNECT, 5000);
        check(ev.bits & FD_CONNECT != 0 && ev.errors[CONNECT_BIT] == 0, "  and FD_CONNECT again, with no error", ev.bits as i64);
        for s in [s, held, l] {
            closesocket(s);
        }
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn reading() {
    section("events: FD_READ");
    unsafe {
        let (a, b) = pair();
        let e = event();
        let mut buf = [0u8; 4];
        WSAEventSelect(b, e, FD_READ);
        check(news(b, e, 50).bits == 0, "nothing there, nothing said", 0);
        put(a, b"12345678");
        let ev = news(b, e, 5000);
        check(ev.bits == FD_READ && ev.errors[0] == 0, "bytes arrive: FD_READ", ev.bits as i64);
        check(news(b, e, 50).bits == 0, "  said once while they lie there", 0);
        put(a, b"9");
        Sleep(50);
        let ev = news(b, e, 0);
        check(ev.bits == FD_READ, "  and again when more arrives", ev.bits as i64);
        get(b, &mut buf);
        check(is_set(e), "recv with some left over: set again at once", 0);
        let ev = news(b, e, 0);
        check(ev.bits == FD_READ, "  FD_READ", ev.bits as i64);
        let mut rest = [0u8; 16];
        check(get(b, &mut rest) == 5, "the rest received", 0);
        check(!is_set(e), "  nothing left, nothing said", 0);
        let r = get(b, &mut rest);
        fails(r == -1, WSAEWOULDBLOCK, "  recv: WSAEWOULDBLOCK");
        put(a, b"x");
        check(news(b, e, 5000).bits == FD_READ, "  and the next byte is said", 0);
        let r = recv(b, rest.as_mut_ptr(), 1, 2);
        check(r == 1 && is_set(e), "MSG_PEEK takes nothing and has it said again", r as i64);
        news(b, e, 0);
        let mut ov = Overlapped::with(event());
        let into = Buf { length: 16, at: rest.as_mut_ptr() };
        let (mut n, mut flags) = (0, 0);
        WSARecv(b, &into, 1, &mut n, &mut flags, &mut ov, 0);
        put(a, b"y");
        check(n == 1 && news(b, e, 5000).bits == FD_READ, "WSARecv lets the next be said, as recv does", n as i64);

        WSAEventSelect(b, e, FD_READ);
        check(!is_set(e), "WSAEventSelect again: what was told is not told again", 0);
        put(a, b"z");
        Sleep(50);
        get(b, &mut rest);
        check(news(b, e, 0).bits == 0, "a byte come and gone before anyone asks: set, and nothing in it", 0);
        WSAEventSelect(b, null_mut(), 0);
        put(a, b"z");
        Sleep(50);
        WSAEventSelect(b, e, FD_READ);
        check(is_set(e), "WSAEventSelect with an untold byte there: set at once", 0);
        let mut ev = Events { bits: 0, errors: [0; 10] };
        WSAEnumNetworkEvents(b, null_mut(), &mut ev);
        check(ev.bits == FD_READ && is_set(e), "WSAEnumNetworkEvents without the event leaves it set", ev.bits as i64);
        WSAEnumNetworkEvents(b, e, &mut ev);
        check(ev.bits == 0 && !is_set(e), "  but takes the record", ev.bits as i64);
        closesocket(a);
        closesocket(b);
        CloseHandle(ov.event);
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn writing() {
    section("events: FD_WRITE");
    unsafe {
        let (a, b) = pair();
        let e = event();
        WSAEventSelect(a, e, FD_WRITE);
        check(news(a, e, 1000).bits == FD_WRITE, "a connected socket with room: FD_WRITE at once", 0);
        put(a, b"1");
        check(news(a, e, 50).bits == 0, "  a send that goes does not say it again", 0);
        static mut BLOCK: [u8; 65_536] = [0; 65_536];
        let block = &mut *(&raw mut BLOCK);
        let mut stuck = false;
        for _ in 0..2000 {
            if put(a, block) == -1 {
                Sleep(20);
                if put(a, block) == -1 {
                    stuck = WSAGetLastError() == WSAEWOULDBLOCK;
                    news(a, e, 0);
                    if put(a, block) == -1 {
                        break;
                    }
                }
            }
        }
        check(stuck && news(a, e, 100).bits == 0, "sent until WSAEWOULDBLOCK: nothing said", 0);
        nonblocking(b, true);
        let mut said = 0;
        for _ in 0..3000 {
            if get(b, block) <= 0 {
                Sleep(1);
                if said != 0 {
                    break;
                }
            }
            said |= news(a, e, 0).bits;
        }
        check(said == FD_WRITE, "  the other end receives: FD_WRITE", said as i64);
        closesocket(a);
        closesocket(b);
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn accepting() {
    section("events: FD_ACCEPT");
    unsafe {
        let (l, port) = listener();
        let e = event();
        WSAEventSelect(l, e, FD_ACCEPT | FD_READ | FD_CLOSE);
        let to = name(HOME, port);
        let a = stream();
        let b = stream();
        connect(a, to.as_ptr(), 16);
        let ev = news(l, e, 5000);
        check(ev.bits == FD_ACCEPT, "somebody arrives: FD_ACCEPT", ev.bits as i64);
        connect(b, to.as_ptr(), 16);
        let ev = news(l, e, 50);
        check(ev.bits == FD_ACCEPT, "  a second, before the first is accepted: again", ev.bits as i64);
        let c = accept(l, null_mut(), null_mut());
        check(c != NONE && is_set(e), "accept with another there: set again at once", 0);
        check(news(l, e, 0).bits == FD_ACCEPT, "  FD_ACCEPT", 0);
        let d = accept(l, null_mut(), null_mut());
        check(d != NONE && !is_set(e), "  and with none there: not", 0);

        // The accepted socket is the listener's child: same event.
        put(a, b"x");
        let mut heard = false;
        for _ in 0..100 {
            let mut ev = Events { bits: 0, errors: [0; 10] };
            WSAEnumNetworkEvents(c, null_mut(), &mut ev);
            heard |= ev.bits & FD_READ != 0;
            if heard {
                break;
            }
            Sleep(10);
        }
        check(heard && is_set(e), "the accepted socket has the listener's events and event", heard as i64);
        for s in [a, b, c, d, l] {
            closesocket(s);
        }
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn closing() {
    section("events: FD_CLOSE");
    unsafe {
        let mut buf = [0u8; 8];
        let (a, b) = pair();
        let e = event();
        WSAEventSelect(b, e, FD_READ | FD_CLOSE);
        shutdown(a, 1);
        let ev = gather(b, e, FD_CLOSE, 5000);
        check(ev.bits == FD_CLOSE && ev.errors[CLOSE_BIT] == 0, "the other end finishes: FD_CLOSE, no error", ev.bits as i64);
        check(get(b, &mut buf) == 0 && news(b, e, 50).bits == 0, "  once", 0);
        closesocket(a);
        closesocket(b);

        let (a, b) = pair();
        WSAEventSelect(b, e, FD_READ | FD_CLOSE);
        put(a, b"bye");
        closesocket(a);
        Sleep(50);
        let first = news(b, e, 1000);
        let second = news(b, e, 100);
        check(first.bits == FD_READ | FD_CLOSE && second.bits == 0, "bytes and then the end: FD_READ and FD_CLOSE at once",
              first.bits as i64);
        check(get(b, &mut buf) == 3 && get(b, &mut buf) == 0, "  the bytes are there all the same, and then 0", 0);
        check(news(b, e, 50).bits == 0, "  FD_CLOSE is not said again", 0);
        put(b, b"x");
        let ev = gather(b, e, FD_CLOSE, 2000);
        check(ev.errors[CLOSE_BIT] == WSAECONNABORTED, "  but a send to what has closed: FD_CLOSE, WSAECONNABORTED",
              ev.errors[CLOSE_BIT] as i64);
        closesocket(b);

        let (a, b) = pair();
        WSAEventSelect(b, e, FD_READ | FD_CLOSE);
        abortive(a);
        closesocket(a);
        let ev = gather(b, e, FD_CLOSE, 5000);
        check(ev.bits & FD_CLOSE != 0 && ev.errors[CLOSE_BIT] == WSAECONNABORTED, "a reset: FD_CLOSE with WSAECONNABORTED",
              ev.errors[CLOSE_BIT] as i64);
        let r = get(b, &mut buf);
        fails(r == -1, WSAECONNRESET, "  recv: WSAECONNRESET");
        let r = get(b, &mut buf);
        fails(r == -1, WSAECONNRESET, "  every time");
        closesocket(b);

        let (a, b) = pair();
        shutdown(a, 1);
        Sleep(50);
        WSAEventSelect(b, e, FD_CLOSE);
        let ev = news(b, e, 1000);
        check(ev.bits == FD_CLOSE, "asked for after the end has come: said", ev.bits as i64);
        closesocket(a);
        closesocket(b);
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn choosing() {
    section("events: asking and ceasing to");
    unsafe {
        let (a, b) = pair();
        let e = event();
        WSAEventSelect(b, e, FD_READ);
        let r = nonblocking(b, false);
        fails(r != 0, WSAEINVAL, "FIONBIO 0 while events are asked for: WSAEINVAL");
        WSAEventSelect(b, e, FD_WRITE);
        news(b, e, 0);
        put(a, b"x");
        Sleep(50);
        check(!is_set(e), "asked for anew without FD_READ: a byte says nothing", 0);
        check(WSAEventSelect(b, null_mut(), 0) == 0, "asking for nothing", WSAGetLastError() as i64);
        check(nonblocking(b, false) == 0, "  and then FIONBIO 0 is taken", WSAGetLastError() as i64);
        let r = WSAEventSelect(b, null_mut(), FD_READ);
        fails(r != 0, WSAEINVAL, "events with no event: WSAEINVAL");
        let r = WSAEventSelect(0x7F7F_0000, e, FD_READ);
        fails(r != 0, WSAENOTSOCK, "no socket: WSAENOTSOCK");
        let mut ev = Events { bits: 0, errors: [0; 10] };
        let r = WSAEnumNetworkEvents(0x7F7F_0000, e, &mut ev);
        fails(r != 0, WSAENOTSOCK, "  WSAEnumNetworkEvents: WSAENOTSOCK");
        let r = WSAEnumNetworkEvents(b, e, null_mut());
        fails(r != 0, WSAEINVAL, "  nowhere to put them: WSAEINVAL");
        closesocket(a);
        closesocket(b);
        CloseHandle(e);
    }
}

#[inline(never)]
unsafe fn datagrams() {
    section("events: datagrams");
    unsafe {
        let a = datagram();
        let b = datagram();
        let e = event();
        bind_to(b, 0);
        WSAEventSelect(b, e, FD_READ | FD_WRITE);
        let ev = news(b, e, 1000);
        check(ev.bits == FD_WRITE, "a datagram socket: FD_WRITE at once", ev.bits as i64);
        let to = name(HOME, own(b));
        sendto(a, b"one".as_ptr(), 3, 0, to.as_ptr(), 16);
        sendto(a, b"two".as_ptr(), 3, 0, to.as_ptr(), 16);
        let ev = news(b, e, 1000);
        check(ev.bits == FD_READ, "two datagrams: FD_READ", ev.bits as i64);
        let mut buf = [0u8; 8];
        get(b, &mut buf);
        check(news(b, e, 1000).bits == FD_READ, "  one received: FD_READ for the other", 0);
        get(b, &mut buf);
        check(!is_set(e), "  both: nothing", 0);
        sendto(a, buf.as_ptr(), 0, 0, to.as_ptr(), 16);
        check(news(b, e, 1000).bits == FD_READ, "an empty datagram: FD_READ", 0);
        check(get(b, &mut buf) == 0, "  received: 0 bytes", 0);
        let r = get(b, &mut buf);
        fails(r == -1, WSAEWOULDBLOCK, "  and then there is none");
        closesocket(a);
        closesocket(b);
        CloseHandle(e);
    }
}
