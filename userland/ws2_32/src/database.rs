//! Winsock's protocol database, and the database calls' asynchronous
//! forms.
//!
//! `getprotobyname` and `getprotobynumber` read Windows' `protocol`
//! file (`System32\drivers\etc\protocol`). There is no such file here,
//! so its contents are this table - the nineteen entries Windows 11
//! ships, each with its upper-case alias, matched without regard to
//! case as Windows matches them. An unknown protocol is WSANO_DATA.
//!
//! The asynchronous calls (`WSAAsyncGetHostByName` and the protocol
//! ones) answer with a window message rather than a return value: the
//! call hands back a task handle, and later the window gets the message
//! with that handle in wParam and, in lParam, the length the answer
//! needed in the low word and the error, if any, in the high word
//! (WSAMAKEASYNCREPLY). The answer itself - a HOSTENT or PROTOENT and
//! everything it points at - goes into the caller's buffer.
//!
//! Here the work is done before the call returns (the kernel's resolver
//! answers or gives up within its own timeout), and the message is left
//! in the shim's reply table for user32's message loop to post. That is
//! within what Winsock promises - the message comes after the call,
//! never instead of it - and it means a task can be cancelled exactly
//! until its message has been posted, which is when Windows says it has
//! finished. Unity's player imports WSAAsyncGetHostByName (#103) and
//! WSACancelAsyncRequest (#108) by ordinal, along with getprotobyname
//! (#53).

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::kernel::{call, REFUSED, SYS_RESOLVE, WSAEINVAL};
use crate::{failed, inet_addr, SetLastError, WSAHOST_NOT_FOUND};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_net_reply(window: u64, message: u32, handle: u64, lparam: u64) -> u64;
    fn muninn_net_cancel(handle: u64) -> u64;
}

const WSANO_DATA: u32 = 11004;
const WSAENOBUFS: u32 = 10055;
const WSAEWOULDBLOCK: u32 = 10035;

// ---- the protocol file --------------------------------------------------

/// Name, alias, number - Windows' `protocol` file, in its order.
const PROTOCOLS: [(&[u8], &[u8], i16); 19] = [
    (b"ip\0", b"IP\0", 0),
    (b"icmp\0", b"ICMP\0", 1),
    (b"ggp\0", b"GGP\0", 3),
    (b"tcp\0", b"TCP\0", 6),
    (b"egp\0", b"EGP\0", 8),
    (b"pup\0", b"PUP\0", 12),
    (b"udp\0", b"UDP\0", 17),
    (b"hmp\0", b"HMP\0", 20),
    (b"xns-idp\0", b"XNS-IDP\0", 22),
    (b"rdp\0", b"RDP\0", 27),
    (b"ipv6\0", b"IPv6\0", 41),
    (b"ipv6-route\0", b"IPv6-Route\0", 43),
    (b"ipv6-frag\0", b"IPv6-Frag\0", 44),
    (b"esp\0", b"ESP\0", 50),
    (b"ah\0", b"AH\0", 51),
    (b"ipv6-icmp\0", b"IPv6-ICMP\0", 58),
    (b"ipv6-nonxt\0", b"IPv6-NoNxt\0", 59),
    (b"ipv6-opts\0", b"IPv6-Opts\0", 60),
    (b"rvd\0", b"RVD\0", 66),
];

/// PROTOENT on x64: the name, the alias list, the number (and padding).
#[repr(C)]
struct ProtoEnt {
    name: *const u8,
    aliases: *const *const u8,
    proto: i16,
}

/// The answer the synchronous calls hand back, which the caller reads
/// and does not free - one per process here, as one per thread on
/// Windows, and overwritten by the next call either way.
static mut PROTO: ProtoEnt = ProtoEnt { name: core::ptr::null(), aliases: core::ptr::null(), proto: 0 };
static mut PROTO_ALIASES: [*const u8; 2] = [core::ptr::null(); 2];

/// Which entry a name means, case ignored, or which entry a number is.
unsafe fn protocol_named(name: *const u8) -> Option<usize> {
    let mut n = 0;
    while n < 64 && unsafe { name.add(n).read() } != 0 {
        n += 1;
    }
    let asked = unsafe { core::slice::from_raw_parts(name, n) };
    PROTOCOLS.iter().position(|(p, _, _)| p[..p.len() - 1].eq_ignore_ascii_case(asked))
}

fn protocol_numbered(number: i32) -> Option<usize> {
    PROTOCOLS.iter().position(|&(_, _, p)| p as i32 == number)
}

unsafe fn proto_answer(which: Option<usize>) -> *mut c_void {
    let Some(i) = which else {
        unsafe { SetLastError(WSANO_DATA) };
        return core::ptr::null_mut();
    };
    let (name, alias, number) = PROTOCOLS[i];
    unsafe {
        PROTO_ALIASES[0] = alias.as_ptr();
        PROTO_ALIASES[1] = core::ptr::null();
        PROTO.name = name.as_ptr();
        PROTO.aliases = (&raw const PROTO_ALIASES).cast();
        PROTO.proto = number;
        (&raw mut PROTO).cast()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getprotobyname(name: *const u8) -> *mut c_void {
    if name.is_null() {
        unsafe { SetLastError(WSAEINVAL) };
        return core::ptr::null_mut();
    }
    unsafe { proto_answer(protocol_named(name)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn getprotobynumber(number: i32) -> *mut c_void {
    unsafe { proto_answer(protocol_numbered(number)) }
}

// ---- answers laid out in a caller's buffer ---------------------------

/// Lays out structures and the strings they point at, from the front of
/// a caller's buffer, counting what it would need even past its end so
/// that a short buffer can be told the length that would have done.
struct Layout {
    base: *mut u8,
    room: usize,
    used: usize,
}

impl Layout {
    /// Room for `size` bytes at eight-byte alignment: where they are,
    /// or None when past the buffer (still counted).
    fn take(&mut self, size: usize) -> Option<*mut u8> {
        let at = self.used.next_multiple_of(8);
        self.used = at + size;
        (self.used <= self.room).then(|| unsafe { self.base.add(at) })
    }

    fn string(&mut self, s: &[u8]) -> Option<*mut u8> {
        let at = self.used;
        self.used = at + s.len() + 1;
        if self.used > self.room {
            return None;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), self.base.add(at), s.len());
            self.base.add(at + s.len()).write(0);
            Some(self.base.add(at))
        }
    }

    fn fits(&self) -> bool {
        self.used <= self.room
    }
}

/// A HOSTENT with one IPv4 address and no aliases, in the buffer.
unsafe fn lay_out_host(l: &mut Layout, name: &[u8], address: [u8; 4]) {
    unsafe {
        let host = l.take(32);
        let aliases = l.take(8);
        let list = l.take(16);
        let addr = l.take(4);
        let name_at = l.string(name);
        if !l.fits() {
            return;
        }
        let (host, aliases, list, addr, name_at) =
            (host.unwrap(), aliases.unwrap(), list.unwrap(), addr.unwrap(), name_at.unwrap());
        (aliases as *mut u64).write_unaligned(0);
        core::ptr::copy_nonoverlapping(address.as_ptr(), addr, 4);
        (list as *mut u64).write_unaligned(addr as u64);
        (list.add(8) as *mut u64).write_unaligned(0);
        (host as *mut u64).write_unaligned(name_at as u64);
        (host.add(8) as *mut u64).write_unaligned(aliases as u64);
        (host.add(16) as *mut i16).write_unaligned(2); // AF_INET
        (host.add(18) as *mut i16).write_unaligned(4);
        (host.add(20) as *mut u32).write_unaligned(0);
        (host.add(24) as *mut u64).write_unaligned(list as u64);
    }
}

/// A PROTOENT, its alias list and both strings, in the buffer.
unsafe fn lay_out_proto(l: &mut Layout, which: usize) {
    unsafe {
        let (name, alias, number) = PROTOCOLS[which];
        let proto = l.take(24);
        let aliases = l.take(16);
        let name_at = l.string(&name[..name.len() - 1]);
        let alias_at = l.string(&alias[..alias.len() - 1]);
        if !l.fits() {
            return;
        }
        let (proto, aliases, name_at, alias_at) =
            (proto.unwrap(), aliases.unwrap(), name_at.unwrap(), alias_at.unwrap());
        (aliases as *mut u64).write_unaligned(alias_at as u64);
        (aliases.add(8) as *mut u64).write_unaligned(0);
        (proto as *mut u64).write_unaligned(name_at as u64);
        (proto.add(8) as *mut u64).write_unaligned(aliases as u64);
        (proto.add(16) as *mut u64).write_unaligned(number as u16 as u64);
    }
}

// ---- tasks ------------------------------------------------------------

/// Task handles: small numbers counting up from 1, as Windows' are.
static NEXT_TASK: AtomicU64 = AtomicU64::new(1);

/// Finishes a task: its message left to be posted, its handle returned.
/// Zero, with WSAEWOULDBLOCK, when the reply table has no room.
fn finish(window: *mut c_void, message: u32, needed: usize, error: u32) -> usize {
    let handle = NEXT_TASK.fetch_add(1, Ordering::Relaxed);
    let lparam = (needed.min(0xFFFF) as u64) | ((error as u64 & 0xFFFF) << 16);
    if unsafe { muninn_net_reply(window as u64, message, handle, lparam) } == 0 {
        unsafe { SetLastError(WSAEWOULDBLOCK) };
        return 0;
    }
    handle as usize
}

/// A layout's outcome as a reply: the length needed, and WSAENOBUFS if
/// the buffer was short of it.
fn finish_layout(window: *mut c_void, message: u32, l: &Layout) -> usize {
    finish(window, message, l.used, if l.fits() { 0 } else { WSAENOBUFS })
}

/// `WSAAsyncGetHostByName`: a dotted IPv4 address stands for itself,
/// as for `gethostbyname`; any other name goes to the kernel's
/// resolver.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAAsyncGetHostByName(
    window: *mut c_void, message: u32, name: *const u8, buffer: *mut u8, length: i32,
) -> usize {
    unsafe {
        if name.is_null() || (buffer.is_null() && length > 0) || length < 0 {
            SetLastError(WSAEINVAL);
            return 0;
        }
        let mut n = 0;
        while n < 255 && name.add(n).read() != 0 {
            n += 1;
        }
        let text = core::slice::from_raw_parts(name, n);
        let numeric = inet_addr(name);
        let address = if numeric != u32::MAX {
            Some(numeric.to_ne_bytes())
        } else if n == 0 {
            None
        } else {
            let mut found = [0u8; 4];
            let answered = call(SYS_RESOLVE, name as u64, n as u64, &raw mut found as u64);
            (answered != REFUSED).then_some(found)
        };
        let Some(address) = address else {
            return finish(window, message, 0, WSAHOST_NOT_FOUND);
        };
        let mut l = Layout { base: buffer, room: length as usize, used: 0 };
        lay_out_host(&mut l, text, address);
        finish_layout(window, message, &l)
    }
}

unsafe fn async_proto(
    window: *mut c_void, message: u32, which: Option<usize>, buffer: *mut u8, length: i32,
) -> usize {
    unsafe {
        if (buffer.is_null() && length > 0) || length < 0 {
            SetLastError(WSAEINVAL);
            return 0;
        }
        let Some(which) = which else {
            return finish(window, message, 0, WSANO_DATA);
        };
        let mut l = Layout { base: buffer, room: length as usize, used: 0 };
        lay_out_proto(&mut l, which);
        finish_layout(window, message, &l)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAAsyncGetProtoByName(
    window: *mut c_void, message: u32, name: *const u8, buffer: *mut u8, length: i32,
) -> usize {
    unsafe {
        if name.is_null() {
            SetLastError(WSAEINVAL);
            return 0;
        }
        async_proto(window, message, protocol_named(name), buffer, length)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSAAsyncGetProtoByNumber(
    window: *mut c_void, message: u32, number: i32, buffer: *mut u8, length: i32,
) -> usize {
    unsafe { async_proto(window, message, protocol_numbered(number), buffer, length) }
}

/// Cancels a task whose message has not been posted yet. A task that
/// has already told its window, or a handle that was never a task, is
/// WSAEINVAL - which is what Windows 11 answers for both, rather than
/// the WSAEALREADY the documentation also allows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WSACancelAsyncRequest(task: usize) -> i32 {
    if task != 0 && unsafe { muninn_net_cancel(task as u64) } != 0 {
        return 0;
    }
    failed(WSAEINVAL)
}
