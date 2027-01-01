//! The exports Windows' wsock32.dll passes on to ws2_32.dll, under the
//! numbers it gives them: read off its export table on Windows 11 (build
//! 26300), and kept to the ones ws2_32 here has. The four that are
//! wsock32's own are in src/lib.rs.

/// A name and its ordinal in wsock32.
const FORWARDED: &[(&str, u16)] = &[
    ("accept", 1), ("bind", 2), ("closesocket", 3), ("connect", 4), ("getpeername", 5), ("getsockname", 6),
    ("htonl", 8), ("htons", 9), ("inet_addr", 10), ("inet_ntoa", 11), ("ioctlsocket", 12), ("listen", 13),
    ("ntohl", 14), ("ntohs", 15), ("select", 18), ("send", 19), ("sendto", 20), ("shutdown", 22),
    ("socket", 23), ("gethostbyaddr", 51), ("gethostbyname", 52), ("getprotobyname", 53),
    ("getprotobynumber", 54), ("getservbyname", 55), ("getservbyport", 56), ("gethostname", 57),
    ("WSAAsyncSelect", 101), ("WSAAsyncGetHostByName", 103), ("WSAAsyncGetProtoByNumber", 104),
    ("WSAAsyncGetProtoByName", 105), ("WSACancelAsyncRequest", 108), ("WSAGetLastError", 111),
    ("WSASetLastError", 112), ("WSAStartup", 115), ("WSACleanup", 116), ("__WSAFDIsSet", 151),
];

/// The four that are its own, which keep their numbers too.
const OWN: &[(&str, u16)] = &[("getsockopt", 7), ("recv", 16), ("recvfrom", 17), ("setsockopt", 21)];

fn main() {
    for (name, ordinal) in FORWARDED {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=ws2_32.{name},@{ordinal}");
    }
    for (name, ordinal) in OWN {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
