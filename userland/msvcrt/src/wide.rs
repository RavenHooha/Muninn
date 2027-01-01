//! The wide-character halves: the string functions on `wchar_t`, the
//! numbers read from wide text, and the formatted output that takes a
//! wide format.
//!
//! What each answers at its edges - a character that is not there, a
//! count that cuts a copy short, a number too large for a long - is what
//! this machine's Windows answered when its msvcrt.dll was asked, and
//! `crttest` holds those answers.

use super::*;

const ERANGE: i32 = 34;

// ---- strings -----------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscat(dst: *mut u16, src: *const u16) -> *mut u16 {
    unsafe {
        wcscpy(dst.add(wcslen(dst)), src);
        dst
    }
}

/// The first of a character in a string, the terminator included: asking
/// for zero finds the end.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcschr(s: *const u16, c: u16) -> *mut u16 {
    unsafe {
        let mut p = s;
        loop {
            if *p == c {
                return p as *mut u16;
            }
            if *p == 0 {
                return core::ptr::null_mut();
            }
            p = p.add(1);
        }
    }
}

/// The last of one, the terminator included.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsrchr(s: *const u16, c: u16) -> *mut u16 {
    unsafe {
        let mut found = core::ptr::null_mut();
        let mut p = s;
        loop {
            if *p == c {
                found = p as *mut u16;
            }
            if *p == 0 {
                return found;
            }
            p = p.add(1);
        }
    }
}

/// Where one string first appears in another. An empty one appears at the
/// start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsstr(s: *const u16, find: *const u16) -> *mut u16 {
    unsafe {
        let n = wcslen(find);
        if n == 0 {
            return s as *mut u16;
        }
        let mut p = s;
        while *p != 0 {
            if *p == *find && wcsncmp(p, find, n) == 0 {
                return p as *mut u16;
            }
            p = p.add(1);
        }
        core::ptr::null_mut()
    }
}

/// Exactly `n` units written: the source, and zeros after it if it is
/// shorter - and no terminator if it is not.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsncpy(dst: *mut u16, src: *const u16, n: usize) -> *mut u16 {
    unsafe {
        let mut i = 0;
        while i < n && *src.add(i) != 0 {
            *dst.add(i) = *src.add(i);
            i += 1;
        }
        while i < n {
            *dst.add(i) = 0;
            i += 1;
        }
        dst
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsdup(s: *const u16) -> *mut u16 {
    unsafe {
        if s.is_null() {
            return core::ptr::null_mut();
        }
        let bytes = (wcslen(s) + 1) * 2;
        let copy = malloc(bytes) as *mut u16;
        if !copy.is_null() {
            memcpy(copy as *mut u8, s as *const u8, bytes);
        }
        copy
    }
}

/// `wcscpy` told how much room there is. What does not fit is an error,
/// ERANGE, and leaves the destination empty; a missing pointer is EINVAL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscpy_s(dst: *mut u16, room: usize, src: *const u16) -> i32 {
    unsafe {
        if dst.is_null() || room == 0 {
            return failed(EINVAL, EINVAL);
        }
        if src.is_null() {
            *dst = 0;
            return failed(EINVAL, EINVAL);
        }
        let n = wcslen(src);
        if n >= room {
            *dst = 0;
            return failed(ERANGE, ERANGE);
        }
        memcpy(dst as *mut u8, src as *const u8, (n + 1) * 2);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscat_s(dst: *mut u16, room: usize, src: *const u16) -> i32 {
    unsafe {
        if dst.is_null() || room == 0 {
            return failed(EINVAL, EINVAL);
        }
        let have = ucrt::wcsnlen(dst, room);
        if src.is_null() || have == room {
            // No terminator within the room it was said to have.
            *dst = 0;
            return failed(EINVAL, EINVAL);
        }
        match wcscpy_s(dst.add(have), room - have, src) {
            0 => 0,
            e => {
                *dst = 0;
                e
            }
        }
    }
}

// ---- numbers -----------------------------------------------------------

/// A whole number read from wide text: spaces, a sign, a base's prefix,
/// digits. What came back: whether there was a minus, the magnitude (all
/// ones past sixty-four bits), how many units were read - none if there
/// were no digits - and whether the base was one there is.
unsafe fn read_wide(s: *const u16, base: i32) -> (bool, u64, usize, bool) {
    unsafe {
        if base == 1 || !(0..=36).contains(&base) {
            return (false, 0, 0, false);
        }
        let at = |i: usize| *s.add(i);
        let mut i = 0;
        while matches!(at(i), 0x20 | 0x09..=0x0D) {
            i += 1;
        }
        let negative = at(i) == b'-' as u16;
        if negative || at(i) == b'+' as u16 {
            i += 1;
        }
        let digit = |c: u16| match c {
            0x30..=0x39 => Some((c - 0x30) as u64),
            0x41..=0x5A => Some((c - 0x41 + 10) as u64),
            0x61..=0x7A => Some((c - 0x61 + 10) as u64),
            _ => None,
        };
        let mut base = base as u64;
        let hex_prefix = at(i) == b'0' as u16 && (at(i + 1) | 0x20) == b'x' as u16;
        if base == 0 {
            base = if hex_prefix { 16 } else if at(i) == b'0' as u16 { 8 } else { 10 };
        }
        // The prefix is the number's only if a digit follows it: "0x"
        // alone is not a number at all, as Windows has it.
        if base == 16 && hex_prefix {
            if !digit(at(i + 2)).is_some_and(|d| d < 16) {
                return (false, 0, 0, true);
            }
            i += 2;
        }
        let first = i;
        let (mut value, mut over) = (0u64, false);
        while let Some(d) = digit(at(i)).filter(|d| *d < base) {
            match value.checked_mul(base).and_then(|v| v.checked_add(d)) {
                Some(v) => value = v,
                None => over = true,
            }
            i += 1;
        }
        if i == first {
            return (false, 0, 0, true);
        }
        (negative, if over { u64::MAX } else { value }, i, true)
    }
}

/// `wcstol`: a long is thirty-two bits on Windows, and a number past
/// either end of it is that end and ERANGE.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstol(s: *const u16, end: *mut *mut u16, base: i32) -> i32 {
    unsafe {
        let (negative, value, read, known) = read_wide(s, base);
        if !end.is_null() {
            *end = s.add(read) as *mut u16;
        }
        if !known {
            return failed(EINVAL, 0);
        }
        let most = if negative { 1u64 << 31 } else { (1u64 << 31) - 1 };
        if value > most {
            return failed(ERANGE, if negative { i32::MIN } else { i32::MAX });
        }
        if negative { (value as i64).wrapping_neg() as i32 } else { value as i32 }
    }
}

/// `wcstoul`: past the largest unsigned long is that and ERANGE; and a
/// minus sign negates what was read, whichever of the two it was.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstoul(s: *const u16, end: *mut *mut u16, base: i32) -> u32 {
    unsafe {
        let (negative, value, read, known) = read_wide(s, base);
        if !end.is_null() {
            *end = s.add(read) as *mut u16;
        }
        if !known {
            return failed(EINVAL, 0);
        }
        let over = value > u32::MAX as u64;
        let magnitude = if over { u32::MAX } else { value as u32 };
        let answer = if negative { magnitude.wrapping_neg() } else { magnitude };
        if over { failed(ERANGE, answer) } else { answer }
    }
}

// ---- formatted output --------------------------------------------------

/// The bit of the formatter's options that gives `%s` and `%c` in a wide
/// format their Microsoft meaning: wide arguments.
const LEGACY_WIDE_SPECIFIERS: u64 = 4;

/// `fwprintf`, through the one formatter: the format and the text are
/// wide, and what reaches the stream is UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fwprintf(f: *mut FileHandle, fmt: *const u16, rest: ...) -> i32 {
    unsafe {
        let args = &rest as *const _ as *const *const u64;
        ucrt::__stdio_common_vfwprintf(LEGACY_WIDE_SPECIFIERS, f, fmt, core::ptr::null_mut(), *args)
    }
}

/// `_snwprintf`: at most `count` units, terminated only if there is room
/// after them - filling the buffer exactly is a success with no
/// terminator - and -1 when the text is longer than the buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _snwprintf(into: *mut u16, count: usize, fmt: *const u16, rest: ...) -> i32 {
    unsafe {
        let args = &rest as *const _ as *const *const u64;
        // The formatter's legacy mode is this function's contract, but it
        // reports a text that exactly fills the buffer as too long.
        let n = ucrt::__stdio_common_vswprintf(
            LEGACY_WIDE_SPECIFIERS | 1, core::ptr::null_mut(), 0, fmt, core::ptr::null_mut(), *args,
        );
        if n < 0 || into.is_null() {
            return -1;
        }
        let n = n as usize;
        let whole = malloc((n + 1) * 2) as *mut u16;
        if whole.is_null() {
            return failed(ENOMEM, -1);
        }
        ucrt::__stdio_common_vswprintf(LEGACY_WIDE_SPECIFIERS | 1, whole, n + 1, fmt, core::ptr::null_mut(), *args);
        memcpy(into as *mut u8, whole as *const u8, n.min(count) * 2);
        free(whole as *mut c_void);
        if n < count {
            *into.add(n) = 0;
        }
        if n <= count { n as i32 } else { -1 }
    }
}

/// A wide string to a stream, as UTF-8, without a line's end added.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputws(s: *const u16, f: *mut FileHandle) -> i32 {
    unsafe {
        if s.is_null() || f.is_null() {
            return failed(EINVAL, -1);
        }
        ucrt::_lock_file(f);
        let mut p = s;
        while *p != 0 {
            if ucrt::fputwc(*p, f) == 0xFFFF {
                ucrt::_unlock_file(f);
                return -1;
            }
            p = p.add(1);
        }
        ucrt::_unlock_file(f);
        0
    }
}
