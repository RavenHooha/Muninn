//! The COM objects over the font code: what a program holds.
//!
//! The interfaces' shapes are the `windows` crate's; what each method
//! does is here, from Microsoft's documentation and, where that is
//! silent, from what DirectWrite on a Windows machine answers
//! (tools/dwritecheck asks both the same questions).

pub mod collection;
pub mod face;
pub mod factory;
pub mod file;
pub mod render;
pub mod strings;
pub mod text;

use alloc::string::String;
use windows_core::{Error, HRESULT, PCWSTR, PWSTR, Result};

pub const E_NOTIMPL: HRESULT = HRESULT(0x8000_4001u32 as i32);
pub const E_FAIL: HRESULT = HRESULT(0x8000_4005u32 as i32);
pub const E_INVALIDARG: HRESULT = HRESULT(0x8007_0057u32 as i32);
/// ERROR_INSUFFICIENT_BUFFER, as an HRESULT.
pub const TOO_SMALL: HRESULT = HRESULT(0x8007_007Au32 as i32);
pub const FILE_FORMAT: HRESULT = HRESULT(0x8898_5000u32 as i32);
pub const FILE_NOT_FOUND: HRESULT = HRESULT(0x8898_5003u32 as i32);
pub const FILE_ACCESS: HRESULT = HRESULT(0x8898_5004u32 as i32);
pub const NOT_IN_COLLECTION: HRESULT = HRESULT(0x8898_5002u32 as i32);
pub const ALREADY_REGISTERED: HRESULT = HRESULT(0x8898_5006u32 as i32);
pub const WRONG_TEXTURE: HRESULT = HRESULT(0x8898_5009u32 as i32);
pub const NO_COLOUR: HRESULT = HRESULT(0x8898_500Cu32 as i32);
/// ERROR_INVALID_STATE, as an HRESULT.
pub const NO_CURRENT: HRESULT = HRESULT(0x8007_139Fu32 as i32);

pub fn refuse<T>(code: HRESULT) -> Result<T> {
    Err(Error::from_hresult(code))
}

/// A caller's string, `None` for a null pointer.
pub fn text(p: &PCWSTR) -> Option<String> {
    if p.is_null() { None } else { Some(String::from_utf16_lossy(unsafe { p.as_wide() })) }
}

/// Copies a string and its zero into a caller's buffer. One that does not
/// fit is cut short, ended all the same, and refused.
pub fn put(s: &str, into: PWSTR, room: u32) -> Result<()> {
    if into.is_null() {
        return refuse(E_INVALIDARG);
    }
    if room == 0 {
        return refuse(TOO_SMALL);
    }
    let mut n = 0;
    for u in s.encode_utf16() {
        if n + 1 == room as usize {
            unsafe { *into.0.add(n) = 0 };
            return refuse(TOO_SMALL);
        }
        unsafe { *into.0.add(n) = u };
        n += 1;
    }
    unsafe { *into.0.add(n) = 0 };
    Ok(())
}

pub fn length(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Whether two names are the same but for capitals.
pub fn same(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// Writes through a caller's pointer that may be null.
pub fn set<T>(to: *mut T, value: T) {
    if !to.is_null() {
        unsafe { to.write(value) };
    }
}

/// A caller's array. Null is an empty one, unless it was said to hold
/// something.
pub fn list<'a, T>(at: *const T, n: u32) -> Result<&'a [T]> {
    match (at.is_null(), n) {
        (_, 0) => Ok(&[]),
        (true, _) => refuse(E_INVALIDARG),
        _ => Ok(unsafe { core::slice::from_raw_parts(at, n as usize) }),
    }
}

pub fn list_mut<'a, T>(at: *mut T, n: u32) -> Result<&'a mut [T]> {
    match (at.is_null(), n) {
        (_, 0) => Ok(&mut []),
        (true, _) => refuse(E_INVALIDARG),
        _ => Ok(unsafe { core::slice::from_raw_parts_mut(at, n as usize) }),
    }
}
