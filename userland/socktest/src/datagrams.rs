//! UDP by its simple calls: who sent what, where a send goes, and what a
//! connected datagram socket hears.

use crate::api::*;
use core::ptr::{null, null_mut};

pub unsafe fn run() {
    section("datagrams");
    unsafe {
        let a = datagram();
        let b = datagram();
        let c = datagram();
        bind_to(a, 0);
        bind_to(b, 0);
        bind_to(c, 0);
        let (na, nb, nc) = (name(HOME, own(a)), name(HOME, own(b)), name(HOME, own(c)));
        let to = |s: Socket, text: &[u8], n: &[u8; 16]| sendto(s, text.as_ptr(), text.len() as i32, 0, n.as_ptr(), 16);
        let mut buf = [0u8; 8];
        let mut from = [0u8; 16];
        let mut l = 16;

        to(b, b"from b", &na);
        to(c, b"from c", &na);
        let r = recvfrom(a, buf.as_mut_ptr(), 8, 0, from.as_mut_ptr(), &mut l);
        check(r == 6 && &buf[..6] == b"from b" && from == nb && l == 16, "recvfrom says who sent it", port_of(&from) as i64);
        let r = recvfrom(a, buf.as_mut_ptr(), 8, 0, from.as_mut_ptr(), &mut l);
        check(r == 6 && &buf[..6] == b"from c" && from == nc, "  each one", port_of(&from) as i64);
        l = 8;
        to(b, b"x", &na);
        let r = recvfrom(a, buf.as_mut_ptr(), 8, 0, from.as_mut_ptr(), &mut l);
        fails(r == -1, WSAEFAULT, "  eight bytes for the address: WSAEFAULT");
        l = 16;
        let r = recvfrom(a, buf.as_mut_ptr(), 8, 0, from.as_mut_ptr(), &mut l);
        check(r == 1, "  and the datagram is still there", r as i64);
        to(b, b"0123456789", &na);
        let r = recvfrom(a, buf.as_mut_ptr(), 4, 0, from.as_mut_ptr(), &mut l);
        fails(r == -1 && &buf[..4] == b"0123" && from == nb, WSAEMSGSIZE, "ten bytes into four: WSAEMSGSIZE, the four and the sender");

        let n = datagram();
        let r = get(n, &mut buf);
        fails(r == -1, WSAEINVAL, "recv on one with no port: WSAEINVAL");
        let r = put(n, b"x");
        fails(r == -1, WSAENOTCONN, "send on one connected nowhere: WSAENOTCONN");
        let r = sendto(n, b"x".as_ptr(), 1, 0, null(), 0);
        fails(r == -1, WSAENOTCONN, "sendto nowhere: WSAENOTCONN");
        to(n, b"x", &na);
        get(a, &mut buf);
        check(own(n) != 0, "the first sendto gives it a port", own(n) as i64);
        let r = put(n, b"x");
        fails(r == -1, WSAENOTCONN, "  and does not connect it: send is WSAENOTCONN");
        closesocket(n);

        // Connected: to b, and to nobody else.
        check(connect(a, nb.as_ptr(), 16) == 0, "connect to b", WSAGetLastError() as i64);
        let mut peer = [0u8; 16];
        getpeername(a, peer.as_mut_ptr(), &mut l);
        check(peer == nb, "  getpeername: b", port_of(&peer) as i64);
        nonblocking(a, true);
        nonblocking(b, true);
        nonblocking(c, true);
        to(c, b"from c", &na);
        Sleep(20);
        let r = get(a, &mut buf);
        fails(r == -1, WSAEWOULDBLOCK, "  what c sends is not heard: WSAEWOULDBLOCK");
        to(b, b"from b", &na);
        Sleep(20);
        check(get(a, &mut buf) == 6 && &buf[..6] == b"from b", "  what b sends is", 0);
        check(put(a, b"to b") == 4, "  send goes", WSAGetLastError() as i64);
        Sleep(20);
        check(get(b, &mut buf) == 4 && &buf[..4] == b"to b", "  to b", 0);
        let r = to(a, b"to c", &nc);
        Sleep(20);
        check(r == 4 && get(c, &mut buf) == 4 && &buf[..4] == b"to c", "  sendto c goes to c", r as i64);
        put(a, b"b again");
        Sleep(20);
        check(get(b, &mut buf) == 7, "  and the next send still to b", 0);
        check(connect(a, nc.as_ptr(), 16) == 0, "connect to c instead", WSAGetLastError() as i64);
        to(b, b"from b", &na);
        to(c, b"from c", &na);
        Sleep(20);
        check(get(a, &mut buf) == 6 && &buf[..6] == b"from c", "  now c is heard and not b", buf[5] as i64);
        let nowhere = [0u8; 16];
        let r = connect(a, name([0; 4], 0).as_ptr(), 16);
        check(r == 0, "connect to 0.0.0.0, port 0: connected no longer", WSAGetLastError() as i64);
        to(b, b"from b", &na);
        Sleep(20);
        check(get(a, &mut buf) == 6 && &buf[..6] == b"from b", "  and b is heard again", 0);
        let _ = nowhere;

        // Nobody there: the answer comes to the next receive.
        let gone = datagram();
        bind_to(gone, 0);
        let ng = name(HOME, own(gone));
        closesocket(gone);
        // Windows does not always say so: for a minute at a time it may
        // say it to nobody (one run in three, on the machine this was
        // written on), and this is the one check that can fail there.
        let mut r = 0;
        for _ in 0..20 {
            to(a, b"x", &ng);
            Sleep(50);
            r = get(a, &mut buf);
            if WSAGetLastError() == WSAECONNRESET {
                break;
            }
        }
        fails(r == -1, WSAECONNRESET, "sent to a port nobody has: the next recv is WSAECONNRESET");
        let r = get(a, &mut buf);
        fails(r == -1, WSAEWOULDBLOCK, "  once");
        let r = to(a, b"x", &name(HOME, 0));
        check(r == 1, "sendto port 0: it goes, to nobody", WSAGetLastError() as i64);
        Sleep(50);
        get(a, &mut buf);
        let off = 0u32;
        let mut n = 0;
        let r = WSAIoctl(a, 0x9800_000C, &raw const off as *const _, 4, null_mut(), 0, &mut n, null_mut(), 0);
        to(a, b"x", &ng);
        Sleep(50);
        let r2 = get(a, &mut buf);
        fails(r == 0 && r2 == -1, WSAEWOULDBLOCK, "  with SIO_UDP_CONNRESET off: not");

        let r = sendto(b, b"x".as_ptr(), 1, 0, name([255; 4], 9).as_ptr(), 16);
        fails(r == -1, WSAEACCES, "a broadcast without SO_BROADCAST: WSAEACCES");
        let r = shutdown(a, 0);
        check(r == 0 || WSAGetLastError() == WSAENOTCONN, "shutdown of one not connected", r as i64);
        for s in [a, b, c] {
            closesocket(s);
        }

        // One bound to every address, and what it is called.
        let e = datagram();
        bind(e, name([0; 4], 0).as_ptr(), 16);
        let mut me = [0u8; 16];
        getsockname(e, me.as_mut_ptr(), &mut l);
        check(me[4..8] == [0; 4] && port_of(&me) != 0, "bound to every address: getsockname says 0.0.0.0", me[4] as i64);
        connect(e, nb.as_ptr(), 16);
        getsockname(e, me.as_mut_ptr(), &mut l);
        check(me[4..8] == HOME, "  and connected to 127.0.0.1: that", me[4] as i64);
        closesocket(e);
    }
}
