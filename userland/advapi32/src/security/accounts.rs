//! Accounts by name: `LookupAccountNameW`.
//!
//! The names every Windows has, the machine, and the one user. Which
//! name is whose, the domain each is said to be in and what kind of
//! account it is are Windows 11's, asked - down to this: the user is
//! `muninn` and so is the machine, and Windows takes a bare name that is
//! both for the machine. The user is `MUNINN\\muninn`.

use super::*;
use alloc::vec::Vec;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetComputerNameW(name: *mut u16, room: *mut u32) -> i32;
}

const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;

// SID_NAME_USE.
const USER: u32 = 1;
const DOMAIN: u32 = 3;
const ALIAS: u32 = 4;
const WELL_KNOWN_GROUP: u32 = 5;

const NT: &str = "NT AUTHORITY";
const BUILTIN: &str = "BUILTIN";

/// A name, the domain it is in, its SID as SDDL writes it, and its kind.
const KNOWN: &[(&str, &str, &str, u32)] = &[
    ("Everyone", "", "WD", WELL_KNOWN_GROUP), ("CREATOR OWNER", "", "CO", WELL_KNOWN_GROUP),
    ("CREATOR GROUP", "", "CG", WELL_KNOWN_GROUP), ("SYSTEM", NT, "SY", WELL_KNOWN_GROUP),
    ("LOCAL SERVICE", NT, "LS", WELL_KNOWN_GROUP), ("NETWORK SERVICE", NT, "NS", WELL_KNOWN_GROUP),
    ("Authenticated Users", NT, "AU", WELL_KNOWN_GROUP), ("INTERACTIVE", NT, "IU", WELL_KNOWN_GROUP),
    ("Administrators", BUILTIN, "BA", ALIAS), ("Users", BUILTIN, "BU", ALIAS), ("Guests", BUILTIN, "BG", ALIAS),
];

fn widened(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn machine() -> Vec<u16> {
    let (mut name, mut n) = ([0u16; 64], 64);
    if unsafe { GetComputerNameW(name.as_mut_ptr(), &mut n) } == 0 {
        n = 0;
    }
    name[..n as usize].to_vec()
}

fn same(a: &[u16], b: &[u16]) -> bool {
    let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| lower(x) == lower(y))
}

/// Whose a name is: the SID, the domain and the kind.
fn found(name: &[u16]) -> Option<(Vec<u8>, Vec<u16>, u32)> {
    let machine = machine();
    let (place, bare) = match name.iter().position(|&c| c == b'\\' as u16) {
        Some(at) => (Some(&name[..at]), &name[at + 1..]),
        None => (None, name),
    };
    let here = |domain: &[u16]| place.is_none_or(|p| same(p, domain));
    // The built-in domain itself, which no name at all also means; and
    // the machine, as the domain its accounts are in.
    if place.is_none() && (name.is_empty() || is(name, BUILTIN)) {
        return Some((sid::make(5, &[32]), widened(BUILTIN), DOMAIN));
    }
    if place.is_none() && same(name, &machine) {
        let mut whole = sid::user();
        whole.truncate(whole.len() - 4);
        whole[1] -= 1;
        return Some((whole, machine, DOMAIN));
    }
    if (is(bare, "muninn") || is(bare, "CURRENT_USER")) && place.is_some_and(|p| same(p, &machine)) {
        return Some((sid::user(), machine, USER));
    }
    KNOWN.iter().find_map(|(account, domain, letters, kind)| {
        let domain = widened(domain);
        if !is(bare, account) || !here(&domain) {
            return None;
        }
        let sid = sid::parse(&widened(letters)).ok()?;
        Some((sid, domain, *kind))
    })
}

/// The SID a name stands for, the domain it was found in and what kind
/// of account it is. Sizes go in as the room there is, in bytes for the
/// SID and characters for the domain; with too little of either they
/// come back as what is wanted, the domain's with its end. On success
/// the domain's comes back as its length and the SID's is left alone.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LookupAccountNameW(
    system: *const u16, name: *const u16, sid: *mut u8, sid_size: *mut u32, domain: *mut u16, domain_size: *mut u32,
    kind: *mut u32,
) -> i32 {
    if name.is_null() || sid_size.is_null() || domain_size.is_null() || kind.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    // Only this machine can be asked.
    if !system.is_null() && !same(unsafe { wide(system) }, &machine()) && !unsafe { wide(system) }.is_empty() {
        return no(RPC_S_SERVER_UNAVAILABLE);
    }
    let Some((found_sid, found_domain, found_kind)) = found(unsafe { wide(name) }) else {
        return no(ERROR_NONE_MAPPED);
    };
    unsafe {
        let (sid_room, domain_room) = (sid_size.read_unaligned() as usize, domain_size.read_unaligned() as usize);
        if sid.is_null() || sid_room < found_sid.len() || domain.is_null() || domain_room < found_domain.len() + 1 {
            sid_size.write_unaligned(found_sid.len() as u32);
            domain_size.write_unaligned(found_domain.len() as u32 + 1);
            return no(ERROR_INSUFFICIENT_BUFFER);
        }
        core::ptr::copy_nonoverlapping(found_sid.as_ptr(), sid, found_sid.len());
        core::ptr::copy_nonoverlapping(found_domain.as_ptr(), domain, found_domain.len());
        domain.add(found_domain.len()).write_unaligned(0);
        domain_size.write_unaligned(found_domain.len() as u32);
        kind.write_unaligned(found_kind);
    }
    1
}
