//! The calls that turn text in a code page into UTF-16 and back, that
//! change its case, and that say which code pages there are. What each
//! answers was asked of Windows; the tables are in `nlsdata.rs`.

use super::codepage::{self, Fit, Page, UTF8};
use super::{set_error, winpath, wcslen};
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;

const MB_ERR_INVALID_CHARS: u32 = 0x08;
const MB_FLAGS: u32 = 0x0F;
const WC_ERR_INVALID_CHARS: u32 = 0x80;
const WC_NO_BEST_FIT_CHARS: u32 = 0x400;
/// Everything but `WC_ERR_INVALID_CHARS`, which only UTF-8 takes.
const WC_FLAGS: u32 = 0x670;
/// The symbol page: a byte from 0x20 up is that far into U+F000.
const CP_SYMBOL: u32 = 42;

fn refuse(error: u32) -> i32 {
    set_error(error);
    0
}

fn narrow_length(s: *const u8) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

/// Text in a code page to UTF-16.
///
/// Asked how much room, the answer is the whole length; given too little,
/// what fits is written and the call fails with
/// ERROR_INSUFFICIENT_BUFFER, never a short count that could be taken for
/// the whole.
#[unsafe(no_mangle)]
pub extern "win64" fn MultiByteToWideChar(
    code_page: u32, flags: u32, narrow: *const u8, narrow_len: i32, wide: *mut u16, wide_len: i32,
) -> i32 {
    if narrow.is_null() || narrow_len == 0 || wide_len < 0 || (wide.is_null() && wide_len != 0)
        || narrow as usize == wide as usize
    {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    if flags & !MB_FLAGS != 0 {
        return refuse(ERROR_INVALID_FLAGS);
    }
    let number = codepage::number(code_page);
    let page = codepage::page(number);
    if page.is_none() && number != UTF8 && number != CP_SYMBOL {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let n = if narrow_len < 0 { narrow_length(narrow) + 1 } else { narrow_len as usize };
    let from = unsafe { core::slice::from_raw_parts(narrow, n) };
    let room = wide_len as usize;
    let strict = flags & MB_ERR_INVALID_CHARS != 0;
    let mut count = 0usize;
    let mut put = |u: u16| {
        if count < room {
            unsafe { wide.add(count).write_unaligned(u) };
        }
        count += 1;
    };
    let mut bad = false;
    if let Some(page) = page {
        for &b in from {
            bad |= page.undefined(b);
            put(page.wide(b));
        }
    } else if number == CP_SYMBOL {
        for &b in from {
            put(if b < 0x20 { b as u16 } else { 0xF000 + b as u16 });
        }
    } else {
        let mut i = 0;
        while i < n {
            let (c, len) = winpath::next_char(&from[i..]);
            bad |= c == 0xFFFD && !from[i..].starts_with("\u{FFFD}".as_bytes());
            i += len;
            if c >= 0x10000 {
                let v = c - 0x10000;
                put(0xD800 + (v >> 10) as u16);
                put(0xDC00 + (v & 0x3FF) as u16);
            } else {
                put(c as u16);
            }
        }
    }
    if strict && bad {
        return refuse(ERROR_NO_UNICODE_TRANSLATION);
    }
    if room != 0 && count > room {
        return refuse(ERROR_INSUFFICIENT_BUFFER);
    }
    count as i32
}

/// One character from UTF-16, how many units it was, and whether it was
/// one: half a surrogate pair is U+FFFD.
fn character(from: &[u16]) -> (char, usize, bool) {
    let u = from[0] as u32;
    if let Some(c) = char::from_u32(u) {
        return (c, 1, true);
    }
    if let (0xD800..0xDC00, Some(&low @ 0xDC00..0xE000)) = (u, from.get(1)) {
        let c = 0x10000 + ((u - 0xD800) << 10) + (low as u32 - 0xDC00);
        return (char::from_u32(c).unwrap_or('\u{FFFD}'), 2, true);
    }
    ('\u{FFFD}', 1, false)
}

/// UTF-16 to a code page. What a page has not got becomes the nearest
/// thing it has, unless told not to, and failing that the caller's
/// default or `?`, with `used_default` saying so.
#[unsafe(no_mangle)]
pub extern "win64" fn WideCharToMultiByte(
    code_page: u32, flags: u32, wide: *const u16, wide_len: i32, narrow: *mut u8, narrow_len: i32,
    default: *const u8, used_default: *mut i32,
) -> i32 {
    if wide.is_null() || wide_len == 0 || narrow_len < 0 || (narrow.is_null() && narrow_len != 0)
        || narrow as usize == wide as usize
    {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let number = codepage::number(code_page);
    let page = codepage::page(number);
    if page.is_none() && number != UTF8 {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let taken = if page.is_some() { WC_FLAGS } else { WC_FLAGS | WC_ERR_INVALID_CHARS };
    if flags & !taken != 0 {
        return refuse(ERROR_INVALID_FLAGS);
    }
    let n = if wide_len < 0 { wcslen(wide) + 1 } else { wide_len as usize };
    let from = unsafe { core::slice::from_raw_parts(wide, n) };
    let room = narrow_len as usize;
    let mut count = 0usize;
    let mut put = |bytes: &[u8]| {
        for &b in bytes {
            if count < room {
                unsafe { narrow.add(count).write(b) };
            }
            count += 1;
        }
    };
    let mut lost = false;
    if let Some(page) = page {
        let fallback = if default.is_null() { b'?' } else { unsafe { *default } };
        for &u in from {
            put(&[match page.byte(u) {
                Fit::Exact(b) => b,
                Fit::Best(b) if flags & WC_NO_BEST_FIT_CHARS == 0 => b,
                _ => {
                    lost = true;
                    fallback
                }
            }]);
        }
    } else {
        let mut i = 0;
        while i < n {
            let (c, units, whole) = character(&from[i..]);
            i += units;
            lost |= !whole;
            if !whole && flags & WC_ERR_INVALID_CHARS != 0 {
                if !used_default.is_null() {
                    unsafe { used_default.write_unaligned(1) };
                }
                return refuse(ERROR_NO_UNICODE_TRANSLATION);
            }
            put(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    if !used_default.is_null() {
        unsafe { used_default.write_unaligned(lost as i32) };
    }
    if room != 0 && count > room {
        return refuse(ERROR_INSUFFICIENT_BUFFER);
    }
    count as i32
}

// ---- which pages there are -------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn GetACP() -> u32 { codepage::ANSI }
#[unsafe(no_mangle)]
pub extern "win64" fn GetOEMCP() -> u32 { codepage::OEM }

#[unsafe(no_mangle)]
pub extern "win64" fn IsValidCodePage(number: u32) -> i32 {
    (number == UTF8 || codepage::page(number).is_some()) as i32
}

/// None of the pages here has lead bytes: they are single-byte, and
/// UTF-8's are not counted as such.
#[unsafe(no_mangle)]
pub extern "win64" fn IsDBCSLeadByteEx(_page: u32, _b: u8) -> i32 { 0 }

/// `CPINFO`.
#[repr(C)]
pub struct CpInfo {
    max_char_size: u32,
    default_char: [u8; 2],
    lead_byte: [u8; 12],
}

/// `CPINFOEXW`: the same, and the page's own number and name. Not a
/// `CpInfo` inside it: the next field starts in what would be its padding.
#[repr(C)]
pub struct CpInfoEx {
    max_char_size: u32,
    default_char: [u8; 2],
    lead_byte: [u8; 12],
    default_unit: u16,
    number: u32,
    name: [u16; 260],
}

fn info(named: u32) -> Option<(u32, CpInfo)> {
    let number = codepage::number(named);
    let size = match codepage::page(number) {
        Some(_) => 1,
        None if number == UTF8 => 4,
        None => return None,
    };
    Some((number, CpInfo { max_char_size: size, default_char: [b'?', 0], lead_byte: [0; 12] }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCPInfo(page: u32, into: *mut CpInfo) -> i32 {
    match info(page) {
        Some((_, i)) if !into.is_null() => {
            unsafe { into.write_unaligned(i) };
            1
        }
        _ => refuse(ERROR_INVALID_PARAMETER),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCPInfoExW(page: u32, _flags: u32, into: *mut CpInfoEx) -> i32 {
    let Some((number, info)) = info(page) else { return refuse(ERROR_INVALID_PARAMETER) };
    if into.is_null() {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    // The number, which is how Windows' own names start.
    let mut name = [0u16; 260];
    let (mut n, mut left) = ([0u16; 5], number);
    let mut at = n.len();
    while left != 0 {
        at -= 1;
        n[at] = b'0' as u16 + (left % 10) as u16;
        left /= 10;
    }
    name[..n.len() - at].copy_from_slice(&n[at..]);
    let default_unit = if number == UTF8 { 0xFFFD } else { b'?' as u16 };
    unsafe { into.write_unaligned(CpInfoEx {
        max_char_size: info.max_char_size, default_char: info.default_char, lead_byte: info.lead_byte,
        default_unit, number, name,
    }) };
    1
}

// ---- the console's pages ---------------------------------------------

static CONSOLE_IN: AtomicU32 = AtomicU32::new(codepage::OEM);
static CONSOLE_OUT: AtomicU32 = AtomicU32::new(codepage::OEM);

#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleCP() -> u32 { CONSOLE_IN.load(Ordering::Relaxed) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetConsoleOutputCP() -> u32 { CONSOLE_OUT.load(Ordering::Relaxed) }

fn set_console(which: &AtomicU32, page: u32) -> i32 {
    if IsValidCodePage(page) == 0 {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    which.store(page, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleCP(page: u32) -> i32 { set_console(&CONSOLE_IN, page) }
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleOutputCP(page: u32) -> i32 { set_console(&CONSOLE_OUT, page) }

/// The page the console's output bytes are in when they are not UTF-8.
pub fn console_page() -> Option<&'static Page> {
    codepage::page(CONSOLE_OUT.load(Ordering::Relaxed)).or(codepage::page(codepage::OEM))
}

// ---- letter case, sort keys and comparing -----------------------------

const NORM_IGNORECASE: u32 = 1;
const LINGUISTIC_IGNORECASE: u32 = 0x10;
const LCMAP_LOWERCASE: u32 = 0x100;
const LCMAP_UPPERCASE: u32 = 0x200;
/// Both together: the first letter of each word a capital.
const LCMAP_TITLECASE: u32 = 0x300;
const LCMAP_SORTKEY: u32 = 0x400;

fn folded(c: u16, flags: u32) -> u16 {
    if flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) != 0 { codepage::lower(c) } else { c }
}

/// Case mapping, or a sort key: bytes that compare the way
/// `CompareStringW` orders the strings, which here is by code point. The
/// bytes are UTF-8's, whose order that is and which has no zero to end
/// the key early.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LCMapStringW(
    _locale: u32, flags: u32, src: *const u16, src_len: i32, into: *mut u16, room: i32,
) -> i32 {
    if src.is_null() || src_len == 0 || room < 0 || (into.is_null() && room != 0) {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    // At least one thing to do, or a mapping of width or kana, which
    // leaves everything here as it was.
    if flags & 0x07FF_FF00 == 0 {
        return refuse(ERROR_INVALID_FLAGS);
    }
    let n = if src_len < 0 { wcslen(src) + 1 } else { src_len as usize };
    let room = room as usize;
    let at = |i: usize| unsafe { src.add(i).read_unaligned() };
    if flags & LCMAP_SORTKEY != 0 {
        let out = into as *mut u8;
        let mut count = 0;
        let mut put = |b: u8| {
            if count < room {
                unsafe { out.add(count).write(b) };
            }
            count += 1;
        };
        for i in 0..n {
            match folded(at(i), flags) {
                0 => {}
                c @ 1..=0x7F => put(c as u8),
                c @ 0x80..=0x7FF => {
                    put(0xC0 | (c >> 6) as u8);
                    put(0x80 | (c & 0x3F) as u8);
                }
                c => {
                    put(0xE0 | (c >> 12) as u8);
                    put(0x80 | (c >> 6 & 0x3F) as u8);
                    put(0x80 | (c & 0x3F) as u8);
                }
            }
        }
        put(0);
        return if room != 0 && count > room { refuse(ERROR_INSUFFICIENT_BUFFER) } else { count as i32 };
    }
    if room == 0 {
        return n as i32;
    }
    if room < n {
        return refuse(ERROR_INSUFFICIENT_BUFFER);
    }
    // `into` may be `src`: each unit is read before it is written, and
    // the one before it is remembered as it was.
    let mut inside = false;
    for i in 0..n {
        let c = at(i);
        let to = match flags & LCMAP_TITLECASE {
            LCMAP_LOWERCASE => codepage::lower(c),
            LCMAP_UPPERCASE => codepage::upper(c),
            LCMAP_TITLECASE if inside => codepage::lower(c),
            LCMAP_TITLECASE => codepage::upper(c),
            _ => c,
        };
        inside = char::from_u32(c as u32).is_some_and(|c| c.is_alphanumeric() || c == '\'');
        unsafe { into.add(i).write_unaligned(to) };
    }
    n as i32
}

/// `LCMapStringW` with the locale named: there is one either way.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LCMapStringEx(
    _locale: *const u16, flags: u32, src: *const u16, src_len: i32, into: *mut u16, room: i32,
    _version: *mut c_void, _reserved: *mut c_void, _sort_handle: usize,
) -> i32 {
    unsafe { LCMapStringW(0, flags, src, src_len, into, room) }
}

/// CSTR_LESS_THAN 1, CSTR_EQUAL 2, CSTR_GREATER_THAN 3 - by code
/// point, case folded if asked.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CompareStringW(
    _locale: u32, flags: u32, a: *const u16, a_len: i32, b: *const u16, b_len: i32,
) -> i32 {
    if a.is_null() || b.is_null() {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    let na = if a_len < 0 { wcslen(a) } else { a_len as usize };
    let nb = if b_len < 0 { wcslen(b) } else { b_len as usize };
    for i in 0..na.min(nb) {
        let x = folded(unsafe { a.add(i).read_unaligned() }, flags);
        let y = folded(unsafe { b.add(i).read_unaligned() }, flags);
        if x != y {
            return if x < y { 1 } else { 3 };
        }
    }
    2 + (na > nb) as i32 - (na < nb) as i32
}
