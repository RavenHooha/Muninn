//! What this Winsock is made of, as Winsock tells it: the protocols
//! (`WSAEnumProtocolsW` and `WSCEnumProtocols`, one list by two names),
//! the library behind each, the name spaces, and the lookup functions
//! that search a name space.
//!
//! Windows builds these lists from what has been installed - network
//! providers, layered filters, name services - and a program reads them
//! to learn what it can open and whose code its traffic passes. Here
//! nothing can be installed. There are two protocols, TCP and UDP over
//! IPv4, and this library is the only code between a program and the
//! kernel for both. There is no IPv6 in the list because there is none
//! in the kernel.
//!
//! The provider identifiers are this project's own numbers: Microsoft's
//! name Microsoft's providers, and a program that knows those by heart
//! would be told a falsehood by them.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::poll::{live, readiness};
use crate::{call, failed, SYS_NETINFO, WSAEFAULT, WSAEINVAL, WSAENOTSOCK};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, into: *mut u16, room: u32) -> u32;
}

const WSA_INVALID_HANDLE: u32 = 6;
const WSA_NOT_ENOUGH_MEMORY: u32 = 8;
const WSAENOBUFS: u32 = 10055;
const WSASERVICE_NOT_FOUND: u32 = 10108;
const WSA_E_NO_MORE: u32 = 10110;

// ---- protocols --------------------------------------------------------

type Guid = [u8; 16];

const TCP_PROVIDER: Guid = *b"Muninn TCP/IPv4\x01";
const UDP_PROVIDER: Guid = *b"Muninn UDP/IPv4\x01";

/// `WSAPROTOCOL_INFOW`, 628 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProtocolInfo {
    service_flags: [u32; 4],
    provider_flags: u32,
    provider: Guid,
    catalog_entry: u32,
    /// WSAPROTOCOLCHAIN: 1 for a protocol that stands on its own, and
    /// then the entries mean nothing.
    chain_length: i32,
    chain: [u32; 7],
    version: i32,
    family: i32,
    largest_address: i32,
    smallest_address: i32,
    socket_type: i32,
    protocol: i32,
    protocol_offset: i32,
    byte_order: i32,
    security: i32,
    message_size: u32,
    reserved: u32,
    name: [u16; 256],
}

const _: () = assert!(size_of::<ProtocolInfo>() == 628);

const XP1_CONNECTIONLESS: u32 = 0x1;
const XP1_GUARANTEED_DELIVERY: u32 = 0x2;
const XP1_GUARANTEED_ORDER: u32 = 0x4;
const XP1_MESSAGE_ORIENTED: u32 = 0x8;
const XP1_GRACEFUL_CLOSE: u32 = 0x20;
const XP1_SUPPORT_BROADCAST: u32 = 0x200;
const PFL_MATCHES_PROTOCOL_ZERO: u32 = 0x8;

const AF_INET: i32 = 2;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_UDP: i32 = 17;

const fn wide(text: &str) -> [u16; 256] {
    let mut out = [0u16; 256];
    let from = text.as_bytes();
    let mut i = 0;
    while i < from.len() {
        out[i] = from[i] as u16;
        i += 1;
    }
    out
}

/// The two. XP1_IFS_HANDLES is not set for either, and matters: it
/// promises that `ReadFile` and `WriteFile` work on the socket handle,
/// which they do not here, and a program that sees it may also ask for
/// completions that finish at once not to reach its completion port.
/// XP1_EXPEDITED_DATA is not set because the kernel's TCP has no urgent
/// data.
const PROTOCOLS: [ProtocolInfo; 2] = [
    ProtocolInfo {
        service_flags: [XP1_GUARANTEED_DELIVERY | XP1_GUARANTEED_ORDER | XP1_GRACEFUL_CLOSE, 0, 0, 0],
        provider_flags: PFL_MATCHES_PROTOCOL_ZERO,
        provider: TCP_PROVIDER,
        catalog_entry: 1001,
        chain_length: 1,
        chain: [0; 7],
        version: 2,
        family: AF_INET,
        largest_address: 16,
        smallest_address: 16,
        socket_type: 1,
        protocol: IPPROTO_TCP,
        protocol_offset: 0,
        byte_order: 0,
        security: 0,
        // 0: a stream has no messages to have a size.
        message_size: 0,
        reserved: 0,
        name: wide("Muninn TCP/IP [TCP/IPv4]"),
    },
    ProtocolInfo {
        service_flags: [XP1_CONNECTIONLESS | XP1_MESSAGE_ORIENTED | XP1_SUPPORT_BROADCAST, 0, 0, 0],
        provider_flags: PFL_MATCHES_PROTOCOL_ZERO,
        provider: UDP_PROVIDER,
        catalog_entry: 1002,
        chain_length: 1,
        chain: [0; 7],
        version: 2,
        family: AF_INET,
        largest_address: 16,
        smallest_address: 16,
        socket_type: 2,
        protocol: IPPROTO_UDP,
        protocol_offset: 0,
        byte_order: 0,
        security: 0,
        // The largest datagram the kernel sends: one Ethernet frame,
        // since it does not fragment.
        message_size: 1472,
        reserved: 0,
        name: wide("Muninn TCP/IP [UDP/IPv4]"),
    },
];

/// The list, or the part of it the zero-terminated array `wanted` names.
/// How many were written, or the error; a buffer too small is
/// WSAENOBUFS, with nothing written but the size it should be.
unsafe fn protocols(wanted: *const i32, into: *mut ProtocolInfo, length: *mut u32) -> Result<i32, u32> {
    if length.is_null() {
        return Err(WSAEFAULT);
    }
    let is_wanted = |p: &ProtocolInfo| {
        if wanted.is_null() {
            return true;
        }
        let mut at = wanted;
        loop {
            match unsafe { at.read_unaligned() } {
                0 => return false,
                n if n == p.protocol => return true,
                _ => at = unsafe { at.add(1) },
            }
        }
    };
    let list = &PROTOCOLS;
    let count = list.iter().filter(|p| is_wanted(p)).count();
    let need = (count * size_of::<ProtocolInfo>()) as u32;
    if unsafe { length.read_unaligned() } < need {
        unsafe { length.write_unaligned(need) };
        return Err(WSAENOBUFS);
    }
    if into.is_null() && count > 0 {
        return Err(WSAEFAULT);
    }
    for (i, p) in list.iter().filter(|p| is_wanted(p)).enumerate() {
        unsafe { into.add(i).write_unaligned(*p) };
    }
    Ok(count as i32)
}

/// `WSAEnumProtocolsW`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAEnumProtocolsW(
    wanted: *const i32, into: *mut ProtocolInfo, length: *mut u32,
) -> i32 {
    match unsafe { protocols(wanted, into, length) } {
        Ok(n) => n,
        Err(e) => failed(e),
    }
}

/// `WSCEnumProtocols`: the same, layered protocols included, of which
/// there are none; and the error comes back through a pointer.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSCEnumProtocols(
    wanted: *const i32, into: *mut ProtocolInfo, length: *mut u32, error: *mut i32,
) -> i32 {
    match unsafe { protocols(wanted, into, length) } {
        Ok(n) => n,
        Err(e) => unsafe { refused(error, e) },
    }
}

/// How the WSC functions fail: SOCKET_ERROR, and the reason where they
/// were told to put it.
unsafe fn refused(error: *mut i32, code: u32) -> i32 {
    if !error.is_null() {
        unsafe { error.write_unaligned(code as i32) };
    }
    -1
}

/// `WSCGetProviderPath`: the library behind a provider, which is this
/// one for both.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSCGetProviderPath(
    provider: *const Guid, path: *mut u16, length: *mut i32, error: *mut i32,
) -> i32 {
    unsafe {
        if provider.is_null() || path.is_null() || length.is_null() {
            return refused(error, WSAEFAULT);
        }
        let id = provider.read_unaligned();
        if !PROTOCOLS.iter().any(|p| p.provider == id) {
            return refused(error, WSAEINVAL);
        }
        let name: [u16; 11] = core::array::from_fn(|i| b"ws2_32.dll\0"[i] as u16);
        let mut whole = [0u16; 260];
        let n = GetModuleFileNameW(GetModuleHandleW(name.as_ptr()), whole.as_mut_ptr(), 260) as usize;
        if n == 0 || n >= whole.len() {
            return refused(error, WSAEINVAL);
        }
        let need = n as i32 + 1;
        if length.read_unaligned() < need {
            length.write_unaligned(need);
            return refused(error, WSAEFAULT);
        }
        core::ptr::copy_nonoverlapping(whole.as_ptr(), path, n + 1);
        length.write_unaligned(need);
    }
    0
}

/// `WSADuplicateSocketW`: a description of a socket that another process
/// can make the same socket from. A socket here belongs to the process
/// that opened it and there is no handing one over, so once the
/// arguments are known to be good this is refused: WSAEINVAL, because no
/// process it could be given names one that can take it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSADuplicateSocketW(s: usize, _process: u32, info: *mut ProtocolInfo) -> i32 {
    if !live(readiness(s)) {
        return failed(WSAENOTSOCK);
    }
    if info.is_null() {
        return failed(WSAEFAULT);
    }
    failed(WSAEINVAL)
}

// ---- name spaces ------------------------------------------------------

const NS_DNS: u32 = 12;
const NS_NLA: u32 = 15;

/// `WSANAMESPACE_INFOW`, 40 bytes.
#[repr(C)]
pub struct NameSpaceInfo {
    provider: Guid,
    name_space: u32,
    active: i32,
    version: u32,
    name: *mut u16,
}

const _: () = assert!(size_of::<NameSpaceInfo>() == 40);

/// The name spaces that answer something: DNS, by `getaddrinfo` and its
/// like, and network location, by `WSALookupServiceBeginW`.
const NAME_SPACES: [(Guid, u32, &str); 2] = [
    (*b"Muninn DNS names", NS_DNS, "Muninn DNS"),
    (*b"Muninn networks\x01", NS_NLA, "Muninn network location"),
];

/// `WSAEnumNameSpaceProvidersW`. The structures come first and the names
/// they point at after them, in the caller's one buffer. No buffer, or
/// one too small, is WSAEFAULT with the size it should be, which is how
/// a program finds the size out.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAEnumNameSpaceProvidersW(length: *mut u32, into: *mut NameSpaceInfo) -> i32 {
    if length.is_null() {
        return failed(WSAEFAULT);
    }
    let structures = NAME_SPACES.len() * size_of::<NameSpaceInfo>();
    let names: usize = NAME_SPACES.iter().map(|n| (n.2.len() + 1) * 2).sum();
    let need = (structures + names) as u32;
    unsafe {
        if into.is_null() || length.read_unaligned() < need {
            length.write_unaligned(need);
            return failed(WSAEFAULT);
        }
        let mut text = (into as *mut u8).add(structures) as *mut u16;
        for (i, (provider, name_space, name)) in NAME_SPACES.iter().enumerate() {
            into.add(i).write_unaligned(NameSpaceInfo {
                provider: *provider,
                name_space: *name_space,
                active: 1,
                version: 1,
                name: text,
            });
            for b in name.bytes().chain([0]) {
                text.write_unaligned(b as u16);
                text = text.add(1);
            }
        }
    }
    NAME_SPACES.len() as i32
}

/// `WSAQUERYSETW`, 120 bytes. Only some of it is ever filled in.
#[repr(C)]
pub struct QuerySet {
    size: u32,
    name: *mut u16,
    class: *mut c_void,
    version: *mut c_void,
    comment: *mut u16,
    name_space: u32,
    provider: *mut Guid,
    context: *mut u16,
    protocol_count: u32,
    protocols: *mut c_void,
    query: *mut u16,
    address_count: u32,
    addresses: *mut c_void,
    output_flags: u32,
    blob: *mut c_void,
}

const _: () = assert!(size_of::<QuerySet>() == 120);

const LUP_RETURN_NAME: u32 = 0x10;
const LUP_FLUSHPREVIOUS: u32 = 0x2000;

/// The lookups open: 0 is a free slot, otherwise 1 with the network
/// still to be given and 2 with nothing left. A handle is the slot's
/// number on top of LOOKUP, so that no small number is one.
static LOOKUPS: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
const LOOKUP: usize = 0x4E4C_0000;

fn lookup(handle: usize) -> Option<&'static AtomicU32> {
    LOOKUPS.get(handle.wrapping_sub(LOOKUP)).filter(|l| l.load(Ordering::Acquire) != 0)
}

/// `WSALookupServiceBeginW`. The one name space that can be searched
/// this way is network location (NS_NLA): which networks this machine
/// is on, which is what a program asks to learn whether it is online.
/// There is one network at most, and it is there when the kernel has an
/// address on it. Anything else is WSASERVICE_NOT_FOUND. Names are
/// looked up with `getaddrinfo`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSALookupServiceBeginW(
    wanted: *const QuerySet, _flags: u32, handle: *mut usize,
) -> i32 {
    if wanted.is_null() || handle.is_null() {
        return failed(WSAEFAULT);
    }
    if unsafe { (*wanted).name_space } != NS_NLA {
        return failed(WSASERVICE_NOT_FOUND);
    }
    let address = unsafe { call(SYS_NETINFO, 0, 0, 0) } as u32;
    let state = if address != 0 && address != u32::MAX { 1 } else { 2 };
    for (i, slot) in LOOKUPS.iter().enumerate() {
        if slot.compare_exchange(0, state, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            unsafe { *handle = LOOKUP + i };
            return 0;
        }
    }
    failed(WSA_NOT_ENOUGH_MEMORY)
}

/// `WSALookupServiceNextW`: the next network, and WSA_E_NO_MORE after
/// the last. One that does not fit is WSAEFAULT with the size it needs,
/// and is given again unless LUP_FLUSHPREVIOUS says to pass over it.
///
/// Its name is only "Network": the wire this machine is on has no name
/// the kernel could know.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSALookupServiceNextW(
    handle: usize, flags: u32, length: *mut u32, into: *mut QuerySet,
) -> i32 {
    let Some(slot) = lookup(handle) else { return failed(WSA_INVALID_HANDLE) };
    if length.is_null() {
        return failed(WSAEFAULT);
    }
    if slot.load(Ordering::Acquire) != 1 {
        return failed(WSA_E_NO_MORE);
    }
    const NAME: &[u8; 8] = b"Network\0";
    let named = flags & LUP_RETURN_NAME != 0;
    let need = (size_of::<QuerySet>() + if named { NAME.len() * 2 } else { 0 }) as u32;
    unsafe {
        if into.is_null() || length.read_unaligned() < need {
            length.write_unaligned(need);
            if flags & LUP_FLUSHPREVIOUS != 0 {
                slot.store(2, Ordering::Release);
            }
            return failed(WSAEFAULT);
        }
        core::ptr::write_bytes(into as *mut u8, 0, size_of::<QuerySet>());
        (*into).size = size_of::<QuerySet>() as u32;
        (*into).name_space = NS_NLA;
        if named {
            let text = into.add(1) as *mut u16;
            for (i, &b) in NAME.iter().enumerate() {
                text.add(i).write_unaligned(b as u16);
            }
            (*into).name = text;
        }
    }
    slot.store(2, Ordering::Release);
    0
}

/// `WSALookupServiceEnd`.
#[unsafe(no_mangle)]
pub extern "win64" fn WSALookupServiceEnd(handle: usize) -> i32 {
    match lookup(handle) {
        Some(slot) => {
            slot.store(0, Ordering::Release);
            0
        }
        None => failed(WSA_INVALID_HANDLE),
    }
}

/// `WSASetServiceW`: makes a service known in a name space, or no
/// longer. Neither name space takes registrations, so there is nowhere
/// to make one known.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSASetServiceW(service: *const QuerySet, _what: i32, _flags: u32) -> i32 {
    failed(if service.is_null() { WSAEINVAL } else { WSASERVICE_NOT_FOUND })
}
