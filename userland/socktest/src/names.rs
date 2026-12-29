//! getsockname, getpeername, bind and the options.

use crate::api::*;
use core::ptr::null_mut;

pub unsafe fn run() {
    unsafe {
        names();
        ports();
        options();
    }
}

#[inline(never)]
unsafe fn names() {
    section("getsockname and getpeername");
    unsafe {
        let s = stream();
        let mut n = [0u8; 16];
        let mut l = 16;
        let r = getsockname(s, n.as_mut_ptr(), &mut l);
        fails(r != 0, WSAEINVAL, "getsockname of a socket with no name: WSAEINVAL");
        let r = getpeername(s, n.as_mut_ptr(), &mut l);
        fails(r != 0, WSAENOTCONN, "getpeername of one that is not connected: WSAENOTCONN");
        check(bind_to(s, 0) == 0, "bind to port 0 of 127.0.0.1", WSAGetLastError() as i64);
        let r = getsockname(s, n.as_mut_ptr(), &mut l);
        check(r == 0 && l == 16 && n[..2] == [2, 0] && n[4..8] == HOME && port_of(&n) >= 1024 && n[8..] == [0; 8],
              "  it has that address and a port", port_of(&n) as i64);
        l = 8;
        let r = getsockname(s, n.as_mut_ptr(), &mut l);
        fails(r != 0, WSAEFAULT, "  eight bytes of room: WSAEFAULT");
        l = 16;
        let r = bind_to(s, 0);
        fails(r != 0, WSAEINVAL, "  bound a second time: WSAEINVAL");
        closesocket(s);
        let r = getsockname(s, n.as_mut_ptr(), &mut l);
        fails(r != 0, WSAENOTSOCK, "  closed: WSAENOTSOCK");

        let (l0, port) = listener();
        let a = stream();
        let r = connect(a, name(HOME, port).as_ptr(), 16);
        check(r == 0, "a blocking connect", WSAGetLastError() as i64);
        let mut from = [0u8; 16];
        let b = accept(l0, from.as_mut_ptr(), &mut l);
        check(b != NONE && l == 16 && from[4..8] == HOME && port_of(&from) == own(a),
              "accept says who it is, by the port the other end has", port_of(&from) as i64);
        getpeername(a, n.as_mut_ptr(), &mut l);
        check(n == name(HOME, port), "getpeername where it connected", port_of(&n) as i64);
        getpeername(b, n.as_mut_ptr(), &mut l);
        check(n == name(HOME, own(a)), "  and where it was accepted", port_of(&n) as i64);
        getsockname(b, n.as_mut_ptr(), &mut l);
        check(n == name(HOME, port), "getsockname of the accepted one is the listener's", port_of(&n) as i64);
        let r = getpeername(l0, n.as_mut_ptr(), &mut l);
        fails(r != 0, WSAENOTCONN, "getpeername of the listener: WSAENOTCONN");
        closesocket(a);
        closesocket(b);
        closesocket(l0);
    }
}

#[inline(never)]
unsafe fn ports() {
    section("bind");
    unsafe {
        let a = datagram();
        let b = datagram();
        check(bind_to(a, 0) == 0 && bind_to(b, 0) == 0 && own(a) != own(b) && own(a) != 0,
              "two datagram sockets bound to port 0: two ports", own(a) as i64);
        let c = datagram();
        let r = bind_to(c, own(a));
        fails(r != 0, WSAEADDRINUSE, "a port in use: WSAEADDRINUSE");
        let r = bind(c, name([203, 0, 113, 9], 0).as_ptr(), 16);
        fails(r != 0, WSAEADDRNOTAVAIL, "an address that is not this machine's: WSAEADDRNOTAVAIL");
        let r = bind(c, name(HOME, 0).as_ptr(), 8);
        fails(r != 0, WSAEFAULT, "a name of eight bytes: WSAEFAULT");
        let r = bind_to(c, 0);
        check(r == 0, "  and after those it still binds", WSAGetLastError() as i64);

        let e = datagram();
        let f = datagram();
        set_option(e, SO_REUSEADDR, 1);
        set_option(f, SO_REUSEADDR, 1);
        bind_to(e, 0);
        check(bind_to(f, own(e)) == 0, "  set on both before: they do", WSAGetLastError() as i64);
        let g = datagram();
        let r = bind_to(g, own(e));
        fails(r != 0, WSAEADDRINUSE, "  a third without it: WSAEADDRINUSE");
        for s in [a, b, c, e, f, g] {
            closesocket(s);
        }
        sharing();
        let s = stream();
        let r = listen(s, 5);
        fails(r != 0, WSAEINVAL, "listen on a socket that is not bound: WSAEINVAL");
        closesocket(s);
        let s = datagram();
        bind_to(s, 0);
        let r = listen(s, 5);
        fails(r != 0, WSAEOPNOTSUPP, "listen on a datagram socket: WSAEOPNOTSUPP");
        let r = accept(s, null_mut(), null_mut()) == NONE;
        fails(r, WSAEOPNOTSUPP, "accept on a datagram socket: WSAEOPNOTSUPP");
        closesocket(s);
        let s = stream();
        bind_to(s, 0);
        let r = accept(s, null_mut(), null_mut()) == NONE;
        fails(r, WSAEINVAL, "accept on one that does not listen: WSAEINVAL");
        closesocket(s);
    }
}

/// Who may bind where somebody has: every pair of no option,
/// SO_REUSEADDR and SO_EXCLUSIVEADDRUSE, on every address and on
/// 127.0.0.1, for both protocols. A row is the first socket, a column
/// the second; the table is what Windows 11 did.
#[inline(never)]
unsafe fn sharing() {
    const OK: i32 = 0;
    const USE: i32 = WSAEADDRINUSE;
    const ACC: i32 = WSAEACCES;
    const TABLE: [[i32; 6]; 6] = [
        [USE, OK, ACC, OK, USE, OK],
        [OK, USE, OK, ACC, USE, USE],
        [USE, OK, OK, OK, USE, OK],
        [OK, USE, OK, OK, USE, USE],
        [USE, ACC, ACC, ACC, USE, ACC],
        [OK, USE, OK, ACC, USE, USE],
    ];
    unsafe fn made(how: usize, kind: i32, port: u16) -> (Socket, i32) {
        unsafe {
            let s = socket(2, kind, 0);
            match how / 2 {
                1 => set_option(s, SO_REUSEADDR, 1),
                2 => set_option(s, SO_EXCLUSIVEADDRUSE, 1),
                _ => 0,
            };
            let ip = if how % 2 == 0 { [0; 4] } else { HOME };
            let r = bind(s, name(ip, port).as_ptr(), 16);
            (s, if r == 0 { 0 } else { WSAGetLastError() })
        }
    }
    for kind in [1, 2] {
        let mut wrong = 0i64;
        for (first, row) in TABLE.iter().enumerate() {
            for (second, &want) in row.iter().enumerate() {
                unsafe {
                    let (a, _) = made(first, kind, 0);
                    let (b, got) = made(second, kind, own(a));
                    if got != want && wrong == 0 {
                        wrong = (first * 10 + second) as i64 * 100_000 + got as i64;
                    }
                    closesocket(a);
                    closesocket(b);
                }
            }
        }
        check(wrong == 0, "36 ways for two to want one port, each as Windows answers it", wrong);
    }
}

#[inline(never)]
unsafe fn options() {
    section("options");
    unsafe {
        let s = stream();
        let d = datagram();
        check(option(s, SO_TYPE) == 1 && option(d, SO_TYPE) == 2, "SO_TYPE: 1 and 2", option(d, SO_TYPE) as i64);
        check(option(s, SO_ERROR) == 0, "SO_ERROR: 0", option(s, SO_ERROR) as i64);
        set_option(s, SO_RCVBUF, 200_000);
        check(option(s, SO_RCVBUF) == 200_000, "SO_RCVBUF is what it was set to", option(s, SO_RCVBUF) as i64);
        set_option(d, SO_SNDBUF, 100_000);
        check(option(d, SO_SNDBUF) == 100_000, "SO_SNDBUF too", option(d, SO_SNDBUF) as i64);
        check(option(d, SO_RCVBUF) >= 8192, "  and has a value to begin with", option(d, SO_RCVBUF) as i64);
        check(option(s, SO_ACCEPTCONN) == 0, "SO_ACCEPTCONN: not listening", 0);
        bind_to(s, 0);
        listen(s, 1);
        check(option(s, SO_ACCEPTCONN) == 1, "  and then listening", option(s, SO_ACCEPTCONN) as i64);
        let r = set_option(s, 0x7777, 1);
        fails(r != 0, WSAENOPROTOOPT, "an option there is not: WSAENOPROTOOPT");
        let mut v = 0i32;
        let mut l = 4;
        let r = getsockopt(s, SOL_SOCKET, 0x7777, &raw mut v as *mut u8, &mut l);
        fails(r != 0, WSAENOPROTOOPT, "  asked for: WSAENOPROTOOPT");
        l = 2;
        let r = getsockopt(d, SOL_SOCKET, SO_TYPE, &raw mut v as *mut u8, &mut l);
        fails(r != 0, WSAEFAULT, "two bytes of room for four: WSAEFAULT");

        let (a, b) = pair();
        l = 4;
        let nodelay = 1i32;
        let r = setsockopt(a, 6, 1, &raw const nodelay as *const u8, 4);
        getsockopt(a, 6, 1, &raw mut v as *mut u8, &mut l);
        check(r == 0 && v & 0xFF == 1, "TCP_NODELAY is kept", v as i64);
        check(option(a, SO_CONNECT_TIME) >= 0 && option(a, SO_CONNECT_TIME) < 60, "SO_CONNECT_TIME: connected just now",
              option(a, SO_CONNECT_TIME) as i64);
        let c = stream();
        check(option(c, SO_CONNECT_TIME) == -1, "  of one that is not: -1", option(c, SO_CONNECT_TIME) as i64);
        set_option(a, SO_RCVTIMEO, 300);
        let mut byte = [0u8; 1];
        let began = GetTickCount64();
        let r = get(a, &mut byte);
        fails(r == -1, WSAETIMEDOUT, "SO_RCVTIMEO of 300 ms, and nothing comes: WSAETIMEDOUT");
        let took = GetTickCount64() - began;
        check((280..3000).contains(&took), "  after that long", took as i64);
        for s in [a, b, c, s, d] {
            closesocket(s);
        }
    }
}
