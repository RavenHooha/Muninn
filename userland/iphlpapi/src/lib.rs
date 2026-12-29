//! `iphlpapi.dll`: the IP helper - ICMP echo, interface names, and what
//! this machine's network looks like.
//!
//! Unity imports four functions from here (read off UnityPlayer.dll's
//! import table): `IcmpCreateFile`, `IcmpSendEcho` and `IcmpCloseHandle`
//! behind its `Ping` class, and `if_nametoindex` for IPv6 scope ids.
//! Monsters & Memories' GameAssembly.dll adds three that describe the
//! network: `GetAdaptersAddresses`, `GetIfEntry` and `GetNetworkParams`.
//! A development build of the Unity player also calls `GetIpAddrTable`,
//! listing the machine's addresses for the profiler to find it by.
//!
//! - Muninn's kernel answers pings and can send one itself (the shell's
//!   `ping`), but gives programs no way to: no system call sends an echo
//!   request and its sockets are TCP and UDP only. So `IcmpCreateFile`
//!   returns INVALID_HANDLE_VALUE with ERROR_NOT_SUPPORTED, and Unity's
//!   `Ping` reports failure instead of a made-up round trip time.
//! - `IcmpSendEcho` and `IcmpCloseHandle` are then only ever given a
//!   handle this library did not make: 0 replies / FALSE, with
//!   ERROR_INVALID_HANDLE.
//! - `if_nametoindex` and `if_indextoname` know the one card by the name
//!   Windows gives a first one, "ethernet_32768".
//! - `NotifyAddrChange` and `CancelIPChangeNotify` are in notice.rs.
//! - The four that describe the network answer from the kernel's own
//!   stack, through SYS_NETINFO: whether there is a card and its link is
//!   up, its hardware address and MTU, and the address, mask, gateway
//!   and resolver DHCP gave. There is one card or none. There is no
//!   loopback interface - the kernel's stack has none, and a connection
//!   to 127.0.0.1 goes nowhere - so none is listed, and with no card the
//!   list is empty: ERROR_NO_DATA. What the kernel does not know is
//!   reported as absent - zero, an empty string, a null list - rather
//!   than as a plausible value: link speed, traffic counters, IPv6.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

mod notice;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_DATA: u32 = 232;
const NO_ERROR: u32 = 0;
const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpCreateFile() -> Handle {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    INVALID_HANDLE_VALUE
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpCloseHandle(_handle: Handle) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn IcmpSendEcho(
    _handle: Handle, _destination: u32, _data: *const c_void, _size: u16,
    _options: *const c_void, _replies: *mut c_void, _replies_size: u32, _timeout: u32,
) -> u32 {
    unsafe { SetLastError(ERROR_INVALID_HANDLE) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn if_nametoindex(name: *const u8) -> u32 {
    let is = !name.is_null()
        && NDIS_NAME.iter().enumerate().all(|(i, &b)| unsafe { name.add(i).read() } == b)
        && network().is_some();
    if is { INDEX } else { 0 }
}

/// The name goes into the caller's IF_NAMESIZE (257) bytes, and is the
/// answer; no interface of that number is a null one.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn if_indextoname(index: u32, into: *mut u8) -> *mut u8 {
    if index != INDEX || into.is_null() || network().is_none() {
        return core::ptr::null_mut();
    }
    unsafe { put_bytes(into, NDIS_NAME) };
    into
}

// ---- what the kernel knows ------------------------------------------------

/// `netinfo(which)`: one fact about the network as one word (see the
/// kernel's `net::info`).
const SYS_NETINFO: u64 = 48;

fn netinfo(which: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") SYS_NETINFO => out,
            in("rdi") which,
            in("rsi") 0u64,
            in("rdx") 0u64,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

/// The card and what DHCP said, read once per call so one answer is not
/// made of two moments.
struct Network {
    link_up: bool,
    mtu: u32,
    mac: [u8; 6],
    ours: [u8; 4],
    mask: [u8; 4],
    gateway: [u8; 4],
    resolver: [u8; 4],
}

/// None when there is no card.
fn network() -> Option<Network> {
    let card = netinfo(5);
    if card & 1 == 0 {
        return None;
    }
    let four = |which| (netinfo(which) as u32).to_be_bytes();
    let mac = netinfo(4).to_be_bytes();
    Some(Network {
        link_up: card & 2 != 0,
        mtu: (card >> 16 & 0xFFFF) as u32,
        mac: [mac[2], mac[3], mac[4], mac[5], mac[6], mac[7]],
        ours: four(0),
        gateway: four(1),
        mask: four(2),
        resolver: four(3),
    })
}

/// The card's interface index. Windows numbers interfaces as it finds
/// them; there is one here, so it is the first.
const INDEX: u32 = 1;

/// IF_TYPE_ETHERNET_CSMACD, which is also MIB_IF_TYPE_ETHERNET.
const ETHERNET: u32 = 6;

/// The host name, which is `gethostname`'s - Windows' FIXED_INFO carries
/// the DNS host name, the one `gethostname` gives, and GetComputerName's
/// NetBIOS name is the same name in capitals.
const HOST_NAME: &[u8] = b"muninn";

/// What `if_indextoname` calls the card, with its terminator.
const NDIS_NAME: &[u8] = b"ethernet_32768\0";

const DESCRIPTION: &[u8] = b"Ethernet adapter";
const FRIENDLY_NAME: &[u8] = b"Ethernet";

/// The adapter's name, 38 characters and a terminator. Windows names an
/// adapter by the GUID it gave it when it was installed, and programs
/// read the name as one. Muninn installs nothing, so this is GUID-shaped
/// and made from the only identity the card has - its hardware address,
/// in the last group.
unsafe fn put_adapter_name(at: *mut u8, mac: [u8; 6]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    unsafe {
        put_bytes(at, b"{00000000-0000-0000-0000-");
        for (k, &b) in mac.iter().enumerate() {
            put8(at.add(25 + 2 * k), HEX[(b >> 4) as usize]);
            put8(at.add(26 + 2 * k), HEX[(b & 15) as usize]);
        }
        put8(at.add(37), b'}');
        put8(at.add(38), 0);
    }
}

const ADAPTER_NAME: usize = 39;

fn prefix_length(mask: [u8; 4]) -> u32 {
    u32::from_be_bytes(mask).leading_ones()
}

// ---- writing structures ----------------------------------------------------
//
// The structures are written field by field at the offsets the Windows
// SDK gives them on x64, into memory the caller owns, so nothing here
// depends on Rust laying out a struct the way MSVC does. Byte by byte
// with volatile writes, because there is no C runtime here to provide
// the `memset` and `memcpy` a plain loop would become.

unsafe fn put8(at: *mut u8, v: u8) {
    unsafe { at.write_volatile(v) }
}

unsafe fn put32(at: *mut u8, v: u32) {
    unsafe { (at as *mut u32).write_unaligned(v) }
}

unsafe fn put64(at: *mut u8, v: u64) {
    unsafe { (at as *mut u64).write_unaligned(v) }
}

unsafe fn put_ptr(at: *mut u8, v: *const u8) {
    unsafe { (at as *mut usize).write_unaligned(v as usize) }
}

unsafe fn clear(at: *mut u8, n: usize) {
    for i in 0..n {
        unsafe { put8(at.add(i), 0) };
    }
}

unsafe fn put_bytes(at: *mut u8, bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        unsafe { put8(at.add(i), b) };
    }
}

/// ASCII as NUL-terminated UTF-16.
unsafe fn put_wide(at: *mut u8, text: &[u8]) {
    for (i, &c) in text.iter().enumerate() {
        unsafe { (at.add(2 * i) as *mut u16).write_unaligned(c as u16) };
    }
    unsafe { (at.add(2 * text.len()) as *mut u16).write_unaligned(0) };
}

const SOCKADDR: usize = 16;

/// sockaddr_in: AF_INET, no port, the address.
unsafe fn put_sockaddr(at: *mut u8, address: [u8; 4]) {
    unsafe {
        clear(at, SOCKADDR);
        (at as *mut u16).write_unaligned(2);
        put_bytes(at.add(4), &address);
    }
}

/// SOCKET_ADDRESS: a pointer to a sockaddr and its length.
unsafe fn put_socket_address(at: *mut u8, sockaddr: *mut u8) {
    unsafe {
        put_ptr(at, sockaddr);
        put32(at.add(8), SOCKADDR as u32);
    }
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// IP_ADAPTER_ADDRESSES_LH and the entries hanging off it, x64 sizes:
/// the unicast entry, the gateway and DNS server entries, the prefix.
const ADAPTER: usize = 448;
const UNICAST: usize = 64;
const GATEWAY: usize = 32;
const DNS_SERVER: usize = 32;
const PREFIX: usize = 40;

const GAA_FLAG_SKIP_UNICAST: u32 = 0x0001;
const GAA_FLAG_SKIP_DNS_SERVER: u32 = 0x0008;
const GAA_FLAG_INCLUDE_PREFIX: u32 = 0x0010;
const GAA_FLAG_SKIP_FRIENDLY_NAME: u32 = 0x0020;
const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x0080;

/// Where everything goes in the caller's buffer: the adapter, then each
/// list's entry followed by its address, then the strings. `length` is
/// the size a caller is told to allocate.
struct Layout {
    unicast: Option<usize>,
    gateway: Option<usize>,
    dns: Option<usize>,
    prefix: Option<usize>,
    adapter_name: usize,
    dns_suffix: usize,
    description: usize,
    friendly_name: usize,
    length: usize,
}

fn layout(net: &Network, flags: u32) -> Layout {
    let addressed = net.ours != [0; 4];
    let mut at = ADAPTER;
    let mut place = |wanted: bool, size: usize| {
        if !wanted {
            return None;
        }
        let here = at;
        at = align8(at + size + SOCKADDR);
        Some(here)
    };
    let unicast = place(flags & GAA_FLAG_SKIP_UNICAST == 0 && addressed, UNICAST);
    let gateway = place(flags & GAA_FLAG_INCLUDE_GATEWAYS != 0 && net.gateway != [0; 4], GATEWAY);
    let dns = place(flags & GAA_FLAG_SKIP_DNS_SERVER == 0 && net.resolver != [0; 4], DNS_SERVER);
    let prefix = place(flags & GAA_FLAG_INCLUDE_PREFIX != 0 && addressed && net.mask != [0; 4], PREFIX);
    let adapter_name = at;
    let dns_suffix = align8(adapter_name + ADAPTER_NAME);
    let description = dns_suffix + 2;
    let friendly_name = description + 2 * (DESCRIPTION.len() + 1);
    let friendly = if flags & GAA_FLAG_SKIP_FRIENDLY_NAME != 0 { 0 } else { FRIENDLY_NAME.len() };
    let length = align8(friendly_name + 2 * (friendly + 1));
    Layout { unicast, gateway, dns, prefix, adapter_name, dns_suffix, description, friendly_name, length }
}

/// `GetAdaptersAddresses`: the machine's adapters, as a linked list of
/// IP_ADAPTER_ADDRESSES in one buffer the caller provides.
///
/// The card, when there is one, with its hardware address, MTU, type
/// and whether its link is up; with an IPv4 unicast address and on-link
/// prefix length once DHCP has given one; the gateway when
/// GAA_FLAG_INCLUDE_GATEWAYS asks and there is one; the resolver as its
/// DNS server; and the network's prefix when GAA_FLAG_INCLUDE_PREFIX
/// asks. Every address came from DHCP - the stack has no other way to
/// get one - and is held for good, since the kernel neither renews nor
/// expires its lease. No anycast, multicast or WINS addresses: the stack
/// joins no groups and speaks no NetBIOS. Link speeds are zero, because
/// the kernel does not know them.
///
/// A card whose link is down is still listed, with OperStatus down, as
/// Windows lists an unplugged adapter. AF_UNSPEC and AF_INET list the
/// card; AF_INET6 lists nothing, because the stack has no IPv6 -
/// ERROR_NO_DATA, as with no card at all.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetAdaptersAddresses(
    family: u32, flags: u32, reserved: *mut c_void, adapters: *mut u8, size: *mut u32,
) -> u32 {
    const AF_UNSPEC: u32 = 0;
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    if size.is_null() || !reserved.is_null() || !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(net) = network() else { return ERROR_NO_DATA };
    if family == AF_INET6 {
        return ERROR_NO_DATA;
    }
    let place = layout(&net, flags);
    unsafe {
        if adapters.is_null() || (*size as usize) < place.length {
            *size = place.length as u32;
            return ERROR_BUFFER_OVERFLOW;
        }
        let base = adapters;
        clear(base, place.length);
        let a = base;

        put32(a, ADAPTER as u32);
        put32(a.add(4), INDEX);
        put_adapter_name(base.add(place.adapter_name), net.mac);
        put_ptr(a.add(16), base.add(place.adapter_name));

        if let Some(at) = place.unicast {
            let u = base.add(at);
            let sockaddr = u.add(UNICAST);
            put_sockaddr(sockaddr, net.ours);
            put32(u, UNICAST as u32);
            put_socket_address(u.add(16), sockaddr);
            put32(u.add(32), 3); // PrefixOrigin: IpPrefixOriginDhcp
            put32(u.add(36), 3); // SuffixOrigin: IpSuffixOriginDhcp
            put32(u.add(40), 4); // DadState: IpDadStatePreferred
            // Valid, preferred and lease lifetimes: held indefinitely.
            put32(u.add(44), u32::MAX);
            put32(u.add(48), u32::MAX);
            put32(u.add(52), u32::MAX);
            put8(u.add(56), prefix_length(net.mask) as u8);
            put_ptr(a.add(24), u);
        }
        if let Some(at) = place.dns {
            let d = base.add(at);
            let sockaddr = d.add(DNS_SERVER);
            put_sockaddr(sockaddr, net.resolver);
            put32(d, DNS_SERVER as u32);
            put_socket_address(d.add(16), sockaddr);
            put_ptr(a.add(48), d);
        }

        put_wide(base.add(place.dns_suffix), b"");
        put_ptr(a.add(56), base.add(place.dns_suffix));
        put_wide(base.add(place.description), DESCRIPTION);
        put_ptr(a.add(64), base.add(place.description));
        // Skipping the friendly name leaves it empty, not missing, so a
        // program that prints it unconditionally prints nothing.
        let friendly: &[u8] = if flags & GAA_FLAG_SKIP_FRIENDLY_NAME != 0 { b"" } else { FRIENDLY_NAME };
        put_wide(base.add(place.friendly_name), friendly);
        put_ptr(a.add(72), base.add(place.friendly_name));

        put_bytes(a.add(80), &net.mac);
        put32(a.add(88), 6);
        // IP_ADAPTER_DHCP_ENABLED | IP_ADAPTER_IPV4_ENABLED.
        put32(a.add(92), 0x04 | 0x80);
        put32(a.add(96), net.mtu);
        put32(a.add(100), ETHERNET);
        // IfOperStatusUp or IfOperStatusDown, which is whether the link is.
        put32(a.add(104), if net.link_up { 1 } else { 2 });

        if let Some(at) = place.prefix {
            let p = base.add(at);
            let sockaddr = p.add(PREFIX);
            let network = u32::from_be_bytes(net.ours) & u32::from_be_bytes(net.mask);
            put_sockaddr(sockaddr, network.to_be_bytes());
            put32(p, PREFIX as u32);
            put_socket_address(p.add(16), sockaddr);
            put32(p.add(32), prefix_length(net.mask));
            put_ptr(a.add(176), p);
        }
        if let Some(at) = place.gateway {
            let g = base.add(at);
            let sockaddr = g.add(GATEWAY);
            put_sockaddr(sockaddr, net.gateway);
            put32(g, GATEWAY as u32);
            put_socket_address(g.add(16), sockaddr);
            put_ptr(a.add(208), g);
        }

        // The LUID: the interface's type and index, the way Windows
        // builds one (NetLuidIndex in bits 24-47, IfType in 48-63).
        put64(a.add(224), (ETHERNET as u64) << 48 | (INDEX as u64) << 24);
        put32(a.add(248), 1); // CompartmentId: the default compartment
        put32(a.add(268), 1); // ConnectionType: NET_IF_CONNECTION_DEDICATED
    }
    NO_ERROR
}

/// MIB_IFROW, x64: a 256-character name, then the numbers, then a
/// 256-byte description.
const IFROW: usize = 860;

/// `GetIfEntry`: one interface's row, by the index the caller put in
/// `dwIndex`.
///
/// The card's row has its name (Windows' "\DEVICE\TCPIP_" and the
/// adapter's name), type, MTU, hardware address and status. Its speed,
/// last-change time and every traffic counter are zero: the kernel keeps
/// none of them. Any other index - and with no card, every index - is
/// not a valid interface index on this computer, which the documentation
/// answers with ERROR_INVALID_DATA.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetIfEntry(row: *mut u8) -> u32 {
    if row.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let index = unsafe { (row.add(512) as *const u32).read_unaligned() };
    let net = match network() {
        Some(net) if index == INDEX => net,
        _ => return ERROR_INVALID_DATA,
    };
    unsafe {
        clear(row, IFROW);
        // The name is wide: the prefix, then the adapter's name widened
        // after it.
        const PREFIX_NAME: &[u8] = b"\\DEVICE\\TCPIP_";
        let mut name = [0u8; ADAPTER_NAME];
        put_adapter_name(name.as_mut_ptr(), net.mac);
        put_wide(row, PREFIX_NAME);
        put_wide(row.add(2 * PREFIX_NAME.len()), &name[..ADAPTER_NAME - 1]);
        put32(row.add(512), INDEX);
        put32(row.add(516), ETHERNET);
        put32(row.add(520), net.mtu);
        put32(row.add(528), 6);
        put_bytes(row.add(532), &net.mac);
        put32(row.add(540), 1); // dwAdminStatus: up - nothing turns it off
        // IF_OPER_STATUS_OPERATIONAL or IF_OPER_STATUS_DISCONNECTED.
        put32(row.add(544), if net.link_up { 5 } else { 2 });
        put32(row.add(600), DESCRIPTION.len() as u32 + 1);
        put_bytes(row.add(604), DESCRIPTION);
    }
    NO_ERROR
}

/// FIXED_INFO, x64: the host and domain names, a reserved pointer, the
/// first DNS server inline (an IP_ADDR_STRING), and the NetBIOS
/// settings.
const FIXED_INFO: usize = 600;

/// `GetNetworkParams`: the host name, the domain, and the DNS servers.
///
/// The host name is `gethostname`'s. There is no domain. The DNS server
/// list is the resolver DHCP gave, when it gave one, and an empty entry
/// when it did not - FIXED_INFO always holds its first entry inline, so
/// "none" is an empty address string, not a missing list. The node type
/// is broadcast, which is what Windows reports for a machine with no
/// WINS server; routing, the ARP proxy and DNS for NetBIOS names are all
/// off, which here is simply true.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetNetworkParams(info: *mut u8, size: *mut u32) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        if info.is_null() || (*size as usize) < FIXED_INFO {
            *size = FIXED_INFO as u32;
            return ERROR_BUFFER_OVERFLOW;
        }
        clear(info, FIXED_INFO);
        put_bytes(info, HOST_NAME);
        let resolver = network().map_or([0; 4], |n| n.resolver);
        if resolver != [0; 4] {
            put_dotted(info.add(280), resolver);
        }
        put32(info.add(320), 1); // NodeType: BROADCAST_NODETYPE
    }
    NO_ERROR
}

/// MIB_IPADDRROW: address, interface index, mask, broadcast, largest
/// reassembled datagram, a reserved half-word and the address's type.
const IPADDRROW: usize = 24;

/// `GetIpAddrTable`: the machine's IPv4 addresses, as a MIB_IPADDRTABLE
/// - a count, then one row per address.
///
/// The card's address is the only one, and only once DHCP has given it
/// one; there is no loopback interface (see the top of this file), so
/// with no card or no address the table is empty, which is a table and
/// not an error. The row's broadcast member is 1: Windows documents that
/// the proper value is not returned there and puts the low bit of the
/// broadcast address, which is 1 for every ordinary subnet. The largest
/// reassembled datagram is 65535, the most IPv4 can carry. A card whose
/// link is down marks its address MIB_IPADDR_DISCONNECTED, as Windows
/// does, and otherwise MIB_IPADDR_PRIMARY. With one row there is nothing
/// for `order` to sort.
///
/// Too small a buffer - or none - gets ERROR_INSUFFICIENT_BUFFER and the
/// size needed, which is this function's answer where the newer
/// functions here give ERROR_BUFFER_OVERFLOW.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetIpAddrTable(table: *mut u8, size: *mut u32, _order: i32) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let net = network().filter(|n| n.ours != [0; 4]);
    let rows = net.is_some() as usize;
    let needed = 4 + rows * IPADDRROW;
    unsafe {
        if table.is_null() || (*size as usize) < needed {
            *size = needed as u32;
            return ERROR_INSUFFICIENT_BUFFER;
        }
        clear(table, needed);
        put32(table, rows as u32);
        if let Some(net) = net {
            let row = table.add(4);
            put_bytes(row, &net.ours);
            put32(row.add(4), INDEX);
            put_bytes(row.add(8), &net.mask);
            put32(row.add(12), 1);
            put32(row.add(16), 65535);
            // MIB_IPADDR_PRIMARY, or MIB_IPADDR_DISCONNECTED.
            let kind: u16 = if net.link_up { 0x0001 } else { 0x0008 };
            (row.add(22) as *mut u16).write_unaligned(kind);
        }
    }
    NO_ERROR
}

/// An IPv4 address as it is written down, NUL-terminated; at most
/// sixteen bytes, which is what IP_ADDRESS_STRING holds.
unsafe fn put_dotted(at: *mut u8, address: [u8; 4]) {
    let mut n = 0;
    for (k, &octet) in address.iter().enumerate() {
        if k > 0 {
            unsafe { put8(at.add(n), b'.') };
            n += 1;
        }
        let digits = [octet / 100, octet / 10 % 10, octet % 10];
        let first = if octet >= 100 { 0 } else if octet >= 10 { 1 } else { 2 };
        for &d in &digits[first..] {
            unsafe { put8(at.add(n), b'0' + d) };
            n += 1;
        }
    }
    unsafe { put8(at.add(n), 0) };
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
