//! `urlmon.dll`: the security manager, which says what zone an address
//! is in.
//!
//! Windows sorts addresses into zones - this machine, the local network,
//! trusted sites, the internet, restricted sites - and keeps a table of
//! what each may do. Browsers ask it for the first: whether a download
//! came from outside. That is answered here from the address alone. A
//! file on a drive there is, is this machine's; `localhost` is the local
//! network, as Windows 11 has it; and everything else is the internet.
//! Nobody has told Muninn of an intranet or of trusted sites, so it does
//! not guess at them: a host without a dot, or a share on a server, is the
//! internet too, where Windows may say otherwise.
//!
//! The second is refused. There is no table of what a zone may do, so
//! `ProcessUrlAction` gives what Windows gives for an action it has no
//! setting for: E_FAIL, with URLPOLICY_DISALLOW. Nothing is remembered,
//! so a zone mapping, a site to consult first or a custom policy cannot be
//! set, and an address has no security id.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;

use core::ffi::c_void;

use com::*;

const IID_IINTERNETSECURITYMANAGER: Guid =
    guid(0x79EA_C9EE, 0xBAF9, 0x11CE, [0x8C, 0x82, 0, 0xAA, 0, 0x4B, 0xA9, 0x0B]);

const E_FAIL: i32 = 0x8000_4005u32 as i32;
const ELEMENT_NOT_FOUND: i32 = 0x8007_0490u32 as i32;

const URLZONE_LOCAL_MACHINE: u32 = 0;
const URLZONE_INTRANET: u32 = 1;
const URLZONE_INTERNET: u32 = 3;
const URLZONE_INVALID: u32 = u32::MAX;
const URLPOLICY_DISALLOW: u32 = 3;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLogicalDrives() -> u32;
}

/// The manager keeps nothing, so there is one of it and it is counted
/// only by what it says.
#[repr(C)]
struct Manager {
    table: *const Table,
}

unsafe impl Sync for Manager {}

type This = *mut c_void;

#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(This, *const Guid, *mut This) -> i32,
    add_ref: extern "system" fn(This) -> u32,
    release: extern "system" fn(This) -> u32,
    set_security_site: extern "system" fn(This, *mut c_void) -> i32,
    get_security_site: unsafe extern "system" fn(This, *mut *mut c_void) -> i32,
    map_url_to_zone: unsafe extern "system" fn(This, *const u16, *mut u32, u32) -> i32,
    get_security_id: extern "system" fn(This, *const u16, *mut u8, *mut u32, usize) -> i32,
    process_url_action:
        unsafe extern "system" fn(This, *const u16, u32, *mut u8, u32, *const u8, u32, u32, u32) -> i32,
    query_custom_policy: unsafe extern "system" fn(
        This, *const u16, *const Guid, *mut *mut u8, *mut u32, *const u8, u32, u32,
    ) -> i32,
    set_zone_mapping: extern "system" fn(This, u32, *const u16, u32) -> i32,
    get_zone_mappings: unsafe extern "system" fn(This, u32, *mut *mut c_void, u32) -> i32,
}

static TABLE: Table = Table {
    query: query_interface,
    add_ref,
    release,
    set_security_site,
    get_security_site,
    map_url_to_zone,
    get_security_id,
    process_url_action,
    query_custom_policy,
    set_zone_mapping,
    get_zone_mappings,
};

static MANAGER: Manager = Manager { table: &TABLE };

unsafe extern "system" fn query_interface(this: This, iid: *const Guid, out: *mut This) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(core::ptr::null_mut());
        if iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_IINTERNETSECURITYMANAGER && iid != IID_IAGILEOBJECT {
            return E_NOINTERFACE;
        }
        out.write_unaligned(this);
        S_OK
    }
}

extern "system" fn add_ref(_: This) -> u32 {
    2
}

extern "system" fn release(_: This) -> u32 {
    1
}

extern "system" fn set_security_site(_: This, site: *mut c_void) -> i32 {
    if site.is_null() { S_OK } else { E_NOTIMPL }
}

unsafe extern "system" fn get_security_site(_: This, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    S_OK
}

unsafe extern "system" fn map_url_to_zone(_: This, url: *const u16, out: *mut u32, _flags: u32) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let zone = if url.is_null() { None } else { zone(text(url)) };
        out.write_unaligned(zone.unwrap_or(URLZONE_INVALID));
        if zone.is_some() { S_OK } else { E_INVALIDARG }
    }
}

extern "system" fn get_security_id(_: This, _: *const u16, _: *mut u8, _: *mut u32, _: usize) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn process_url_action(
    _: This, _url: *const u16, _action: u32, policy: *mut u8, size: u32, _: *const u8, _: u32, _: u32, _: u32,
) -> i32 {
    if !policy.is_null() && size >= 4 {
        unsafe { (policy as *mut u32).write_unaligned(URLPOLICY_DISALLOW) };
    }
    E_FAIL
}

unsafe extern "system" fn query_custom_policy(
    _: This, _url: *const u16, _key: *const Guid, policy: *mut *mut u8, size: *mut u32, _: *const u8, _: u32,
    _: u32,
) -> i32 {
    unsafe {
        if !policy.is_null() {
            policy.write_unaligned(core::ptr::null_mut());
        }
        if !size.is_null() {
            size.write_unaligned(0);
        }
    }
    ELEMENT_NOT_FOUND
}

extern "system" fn set_zone_mapping(_: This, _zone: u32, _pattern: *const u16, _flags: u32) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn get_zone_mappings(_: This, _zone: u32, out: *mut *mut c_void, _flags: u32) -> i32 {
    if !out.is_null() {
        unsafe { out.write_unaligned(core::ptr::null_mut()) };
    }
    E_NOTIMPL
}

/// The characters up to the NUL. Volatile, so that the loop is not made
/// into a call to `wcslen`.
unsafe fn text<'a>(at: *const u16) -> &'a [u16] {
    let mut n = 0;
    unsafe {
        while at.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(at, n)
    }
}

fn letter(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphabetic()
}

fn slash(c: &u16) -> bool {
    *c == b'/' as u16 || *c == b'\\' as u16
}

fn is(text: &[u16], word: &[u8]) -> bool {
    text.len() == word.len() && text.iter().zip(word).all(|(&a, &b)| a < 128 && (a as u8).eq_ignore_ascii_case(&b))
}

/// Which zone, or nothing for what is no address.
fn zone(url: &[u16]) -> Option<u32> {
    let url = &url[url.iter().position(|&c| c > b' ' as u16)?..];
    // `\\server\share`; but `\\?\` and `\\.\` are not addresses.
    if url.starts_with(&[b'\\' as u16; 2]) {
        let server = *url.get(2)?;
        return if server == b'?' as u16 || server == b'.' as u16 || slash(&server) { None } else { Some(URLZONE_INTERNET) };
    }
    let colon = url.iter().position(|&c| c == b':' as u16)?;
    let (scheme, rest) = (&url[..colon], &url[colon + 1..]);
    let allowed = |&c: &u16| letter(c) || c < 128 && (c as u8).is_ascii_digit() || matches!(c, 0x2B | 0x2D | 0x2E);
    if !scheme.first().is_some_and(|&c| letter(c)) || !scheme.iter().all(allowed) {
        return None;
    }
    if scheme.len() == 1 {
        return Some(drive(scheme[0]));
    }
    let file = is(scheme, b"file");
    if !file && !is(scheme, b"http") && !is(scheme, b"https") && !is(scheme, b"ftp") {
        return Some(URLZONE_INTERNET);
    }
    // These have a host, up to the next slash, `?` or `#`.
    if rest.len() < 2 || !slash(&rest[0]) || !slash(&rest[1]) {
        return None;
    }
    let rest = &rest[2..];
    let end = rest.iter().position(|c| slash(c) || *c == b'?' as u16 || *c == b'#' as u16).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    if file {
        let here = host.is_empty() || is(host, b"localhost");
        return Some(match path {
            [_, name, colon, ..] if here && letter(*name) && *colon == b':' as u16 => drive(*name),
            _ => URLZONE_INTERNET,
        });
    }
    let host = &host[host.iter().rposition(|&c| c == b'@' as u16).map_or(0, |at| at + 1)..];
    let host = &host[..host.iter().position(|&c| c == b':' as u16).unwrap_or(host.len())];
    Some(if is(host, b"localhost") { URLZONE_INTRANET } else { URLZONE_INTERNET })
}

/// A drive there is, is this machine's. Muninn has no network drives.
fn drive(name: u16) -> u32 {
    let bit = (name as u8).to_ascii_uppercase() - b'A';
    if unsafe { GetLogicalDrives() } & 1 << bit != 0 { URLZONE_LOCAL_MACHINE } else { URLZONE_INTERNET }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CoInternetCreateSecurityManager(
    _provider: *mut c_void, out: *mut *mut c_void, _reserved: u32,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write_unaligned(&raw const MANAGER as *mut c_void) };
    S_OK
}
