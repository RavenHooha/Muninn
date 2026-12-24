//! Pins the classic Winsock calls to the ordinals Windows gives them.
//!
//! A program linked against Microsoft's `ws2_32.lib` imports these by
//! number, not by name - Unity, IL2CPP's runtime and Wwise all import
//! `#115` for `WSAStartup` and `#23` for `socket`. Left to itself the
//! linker numbers exports alphabetically, which made `#23` this
//! library's `getnameinfo`.
//!
//! The numbers are the ones the Windows Sockets 1.1 specification fixed
//! in its `WINSOCK.DEF` (1-23 for the socket calls, 51-57 for the
//! database calls, 101-116 for the WSA calls, 151 for `__WSAFDIsSet`),
//! which Windows' `ws2_32.dll` has kept ever since. Checked against the
//! export table of `C:\Windows\System32\ws2_32.dll` on Windows 11
//! (build 26300): every number below is the one it carries.
//!
//! UnityPlayer.dll also imports #53 (getprotobyname), #103
//! (WSAAsyncGetHostByName) and #108 (WSACancelAsyncRequest), read off
//! that same export table on 2026-12-23: 102-108 are the WSAAsyncGet*
//! calls in their 1.1 order (102 ByAddr, 103 ByName, 104 ProtoByNumber,
//! 105 ProtoByName, 106 ServByPort, 107 ServByName) and 108 cancels one.
//!
//! Only those. Windows numbers the rest of its exports alphabetically,
//! so they move between releases and nothing imports them by number;
//! pinning them to one release's values would be a promise this file
//! cannot keep.

const CLASSIC: &[(&str, u16)] = &[
    ("accept", 1),
    ("bind", 2),
    ("closesocket", 3),
    ("connect", 4),
    ("getpeername", 5),
    ("getsockname", 6),
    ("getsockopt", 7),
    ("htonl", 8),
    ("htons", 9),
    ("ioctlsocket", 10),
    ("inet_addr", 11),
    ("inet_ntoa", 12),
    ("listen", 13),
    ("ntohl", 14),
    ("ntohs", 15),
    ("recv", 16),
    ("recvfrom", 17),
    ("select", 18),
    ("send", 19),
    ("sendto", 20),
    ("setsockopt", 21),
    ("shutdown", 22),
    ("socket", 23),
    ("gethostbyaddr", 51),
    ("gethostbyname", 52),
    ("getprotobyname", 53),
    ("getprotobynumber", 54),
    ("getservbyname", 55),
    ("getservbyport", 56),
    ("gethostname", 57),
    ("WSAAsyncSelect", 101),
    ("WSAAsyncGetHostByName", 103),
    ("WSAAsyncGetProtoByNumber", 104),
    ("WSAAsyncGetProtoByName", 105),
    ("WSACancelAsyncRequest", 108),
    ("WSAGetLastError", 111),
    ("WSASetLastError", 112),
    ("WSAStartup", 115),
    ("WSACleanup", 116),
    ("__WSAFDIsSet", 151),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for (name, ordinal) in CLASSIC {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
}
