//! Security identifiers: `S-1-5-32-544`, and the same thing in bytes.
//!
//! Revision (always 1), how many sub-authorities (0 to 15), the authority
//! in six bytes with the largest first, then the sub-authorities, four
//! bytes each with the smallest first.

use super::*;
use alloc::vec::Vec;
use core::ffi::c_void;

/// SID_MAX_SUB_AUTHORITIES.
const MOST: u8 = 15;

pub const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];

/// The machine's own part of a SID. Windows makes three random numbers up
/// when it is installed; Muninn has one user and nothing to tell apart, and
/// kernel32's registry calls name that user S-1-5-21-0-0-0-1000.
const MACHINE: [u32; 4] = [21, 0, 0, 0];
const USER: u32 = 1000;

pub fn length(subs: u8) -> usize {
    8 + 4 * subs as usize
}

/// Whether these bytes start with a SID. The revision is the low half of
/// its byte, which is how Windows reads it.
pub fn valid(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[0] & 0xF == 1 && bytes[1] <= MOST && bytes.len() >= length(bytes[1])
}

/// The SID at an address, if it is one.
pub unsafe fn at<'a>(sid: *const u8) -> Option<&'a [u8]> {
    if sid.is_null() {
        return None;
    }
    unsafe {
        let (revision, subs) = (sid.read(), sid.add(1).read());
        (revision & 0xF == 1 && subs <= MOST).then(|| core::slice::from_raw_parts(sid, length(subs)))
    }
}

pub fn authority(sid: &[u8]) -> u64 {
    sid[2..8].iter().fold(0, |v, &b| v << 8 | b as u64)
}

pub fn make(authority: u64, subs: &[u32]) -> Vec<u8> {
    let mut sid = Vec::with_capacity(8 + 4 * subs.len());
    sid.push(1);
    sid.push(subs.len() as u8);
    sid.extend_from_slice(&authority.to_be_bytes()[2..]);
    for s in subs {
        sid.extend_from_slice(&s.to_le_bytes());
    }
    sid
}

fn of_machine(relative: u32) -> Vec<u8> {
    let [a, b, c, d] = MACHINE;
    make(5, &[a, b, c, d, relative])
}

/// The one user.
pub fn user() -> Vec<u8> {
    of_machine(USER)
}

// ---- text ------------------------------------------------------------------

/// The two letters SDDL writes for a well-known SID. The ones that name
/// something in a domain (DA, DU, EA...) are not here: no domain is
/// joined, and Windows gives ERROR_INVALID_SID for them then.
const NAMED: &[(&str, u64, &[u32])] = &[
    ("AA", 5, &[32, 579]), ("AC", 15, &[2, 1]), ("AG", 5, &[32, 586]), ("AN", 5, &[7]),
    ("AO", 5, &[32, 548]), ("AS", 18, &[1]), ("AU", 5, &[11]), ("BA", 5, &[32, 544]),
    ("BG", 5, &[32, 546]), ("BO", 5, &[32, 551]), ("BU", 5, &[32, 545]), ("CD", 5, &[32, 574]),
    ("CG", 3, &[1]), ("CO", 3, &[0]), ("CY", 5, &[32, 569]), ("ED", 5, &[9]),
    ("ER", 5, &[32, 573]), ("ES", 5, &[32, 576]), ("HA", 5, &[32, 578]), ("HI", 16, &[12288]),
    ("HO", 5, &[32, 584]), ("IS", 5, &[32, 568]), ("IU", 5, &[4]), ("LS", 5, &[19]),
    ("LU", 5, &[32, 559]), ("LW", 16, &[4096]), ("ME", 16, &[8192]), ("MP", 16, &[8448]),
    ("MS", 5, &[32, 577]), ("MU", 5, &[32, 558]), ("NO", 5, &[32, 556]), ("NS", 5, &[20]),
    ("NU", 5, &[2]), ("OW", 3, &[4]), ("PO", 5, &[32, 550]), ("PS", 5, &[10]),
    ("PU", 5, &[32, 547]), ("RA", 5, &[32, 575]), ("RC", 5, &[12]), ("RD", 5, &[32, 555]),
    ("RE", 5, &[32, 552]), ("RM", 5, &[32, 580]), ("RU", 5, &[32, 554]), ("SH", 5, &[32, 585]),
    ("SI", 16, &[16384]), ("SO", 5, &[32, 549]), ("SS", 18, &[2]), ("SU", 5, &[6]),
    ("SY", 5, &[18]), ("UD", 5, &[84, 0, 0, 0, 0, 0]), ("WD", 1, &[0]), ("WR", 5, &[33]),
    // The machine's own Administrator and Guest.
    ("LA", 5, &[MACHINE[0], MACHINE[1], MACHINE[2], MACHINE[3], 500]),
    ("LG", 5, &[MACHINE[0], MACHINE[1], MACHINE[2], MACHINE[3], 501]),
];

/// The SID two letters name.
pub fn named(letters: &[u16]) -> Option<Vec<u8>> {
    NAMED.iter().find(|(name, ..)| is(letters, name)).map(|&(_, authority, subs)| make(authority, subs))
}

/// One number of a SID's text: decimal, or hexadecimal after `0x`. No
/// sign, no spaces, and at least one digit. Past 64 bits it stays at the
/// largest.
fn number(text: &[u16]) -> Option<u64> {
    let (digits, base) = match text {
        [a, b, rest @ ..] if *a == b'0' as u16 && (*b == b'x' as u16 || *b == b'X' as u16) => (rest, 16),
        _ => (text, 10),
    };
    if digits.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &c in digits {
        let d = char::from_u32(c as u32)?.to_digit(base)?;
        v = v.saturating_mul(base as u64).saturating_add(d as u64);
    }
    Some(v)
}

/// A SID from its text, either spelling. ERROR_INVALID_SID for anything
/// that is not one.
///
/// Windows' own call also makes a SID of `S-2-5-1` and of sixteen
/// sub-authorities and more, which its every other call then refuses with
/// this same error. Here they are refused now.
pub fn parse(text: &[u16]) -> Result<Vec<u8>, u32> {
    if let Some(sid) = named(text) {
        return Ok(sid);
    }
    let mut parts = text.split(|&c| c == b'-' as u16);
    if !parts.next().is_some_and(|s| is(s, "S")) {
        return Err(ERROR_INVALID_SID);
    }
    let mut next = || parts.next().map(|p| number(p).ok_or(ERROR_INVALID_SID));
    let revision = next().ok_or(ERROR_INVALID_SID)??;
    let authority = next().ok_or(ERROR_INVALID_SID)??;
    if revision != 1 || authority >= 1 << 48 {
        return Err(ERROR_INVALID_SID);
    }
    let mut subs = [0u32; MOST as usize];
    let mut count = 0;
    while let Some(sub) = next() {
        // Too large a sub-authority becomes the largest there is.
        *subs.get_mut(count).ok_or(ERROR_INVALID_SID)? = u32::try_from(sub?).unwrap_or(u32::MAX);
        count += 1;
    }
    if count == 0 {
        return Err(ERROR_INVALID_SID);
    }
    Ok(make(authority, &subs[..count]))
}

/// `S-1-...`, terminated. An authority that needs more than 32 bits is
/// written in hexadecimal.
pub fn text(sid: &[u8]) -> Vec<u16> {
    fn put(out: &mut Vec<u16>, mut v: u64, base: u64) {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b"0123456789ABCDEF"[(v % base) as usize];
            v /= base;
            if v == 0 {
                break;
            }
        }
        out.extend(digits[at..].iter().map(|&d| d as u16));
    }
    let mut out: Vec<u16> = "S-1-".encode_utf16().collect();
    let authority = authority(sid);
    if authority >> 32 != 0 {
        out.extend("0x".encode_utf16());
        put(&mut out, authority, 16);
    } else {
        put(&mut out, authority, 10);
    }
    for i in 0..sid[1] as usize {
        out.push(b'-' as u16);
        put(&mut out, u32_at(sid, 8 + 4 * i) as u64, 10);
    }
    out.push(0);
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> i32 {
    if sid.is_null() || out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let Some(sid) = (unsafe { at(sid) }) else {
        return no(ERROR_INVALID_SID);
    };
    let text = text(sid);
    let bytes = unsafe { core::slice::from_raw_parts(text.as_ptr() as *const u8, text.len() * 2) };
    let copy = local_copy(bytes);
    if copy.is_null() {
        return no(ERROR_NOT_ENOUGH_MEMORY);
    }
    unsafe { out.write_unaligned(copy as *mut u16) };
    1
}

/// The same in narrow letters, which are all a SID's text has.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ConvertSidToStringSidA(sid: *const u8, out: *mut *mut u8) -> i32 {
    if sid.is_null() || out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let Some(sid) = (unsafe { at(sid) }) else {
        return no(ERROR_INVALID_SID);
    };
    let narrow: Vec<u8> = text(sid).iter().map(|&c| c as u8).collect();
    let copy = local_copy(&narrow);
    if copy.is_null() {
        return no(ERROR_NOT_ENOUGH_MEMORY);
    }
    unsafe { out.write_unaligned(copy) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ConvertStringSidToSidW(text: *const u16, out: *mut *mut c_void) -> i32 {
    if text.is_null() || out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    match parse(unsafe { wide(text) }) {
        Ok(sid) => {
            let copy = local_copy(&sid);
            if copy.is_null() {
                return no(ERROR_NOT_ENOUGH_MEMORY);
            }
            unsafe { out.write_unaligned(copy as *mut c_void) };
            1
        }
        Err(code) => no(code),
    }
}

// ---- in bytes --------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsValidSid(sid: *const u8) -> i32 {
    if unsafe { at(sid) }.is_some() { 1 } else { no(ERROR_INVALID_SID) }
}

/// Up to eight sub-authorities; `FreeSid` frees it.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AllocateAndInitializeSid(
    authority: *const [u8; 6], count: u8,
    s0: u32, s1: u32, s2: u32, s3: u32, s4: u32, s5: u32, s6: u32, s7: u32,
    out: *mut *mut c_void,
) -> i32 {
    if authority.is_null() || out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if count > 8 {
        return no(ERROR_INVALID_SID);
    }
    let mut sid = make(0, &[s0, s1, s2, s3, s4, s5, s6, s7][..count as usize]);
    let authority = unsafe { authority.read() };
    sid[2..8].copy_from_slice(&authority);
    let copy = local_copy(&sid);
    if copy.is_null() {
        return no(ERROR_NOT_ENOUGH_MEMORY);
    }
    unsafe { out.write_unaligned(copy as *mut c_void) };
    1
}

/// Frees what `AllocateAndInitializeSid` made. Null, always.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FreeSid(sid: *mut c_void) -> *mut c_void {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn LocalFree(at: *mut c_void) -> *mut c_void;
    }
    if !sid.is_null() {
        unsafe { LocalFree(sid) };
    }
    core::ptr::null_mut()
}

/// How long the SID says it is, whether or not it is one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLengthSid(sid: *const u8) -> u32 {
    set_last_error(0);
    if sid.is_null() {
        return 0;
    }
    length(unsafe { sid.add(1).read() }) as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopySid(room: u32, into: *mut u8, sid: *const u8) -> i32 {
    if into.is_null() || sid.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let n = unsafe { length(sid.add(1).read()) };
    if n > room as usize {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy(sid, into, n) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EqualSid(a: *const u8, b: *const u8) -> i32 {
    if a.is_null() || b.is_null() {
        return no(ERROR_INVALID_SID);
    }
    set_last_error(0);
    unsafe {
        let (n, m) = (length(a.add(1).read()), length(b.add(1).read()));
        (n == m && core::slice::from_raw_parts(a, n) == core::slice::from_raw_parts(b, m)) as i32
    }
}

/// Where the count of sub-authorities is: the second byte.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSidSubAuthorityCount(sid: *mut u8) -> *mut u8 {
    if unsafe { at(sid) }.is_none() {
        set_last_error(ERROR_INVALID_SID);
        return core::ptr::null_mut();
    }
    set_last_error(0);
    unsafe { sid.add(1) }
}

/// Where sub-authority `n` is, after the eight-byte header. Windows
/// calls the answer undefined for a SID that is not one or an index past
/// its count; here it is null with ERROR_INVALID_SID, which is at least
/// an answer a program can test rather than an address past the record.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSidSubAuthority(sid: *mut u8, n: u32) -> *mut u32 {
    match unsafe { at(sid) } {
        Some(s) if n < s[1] as u32 => {
            set_last_error(0);
            unsafe { sid.add(8 + 4 * n as usize) as *mut u32 }
        }
        _ => {
            set_last_error(ERROR_INVALID_SID);
            core::ptr::null_mut()
        }
    }
}
