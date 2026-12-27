//! What a program built against the Universal CRT asks for that an
//! `msvcrt`-era program never did.
//!
//! A MinGW program linked against the UCRT imports from the
//! `api-ms-win-crt-*` pieces, and the loader hands every one of those to
//! this library. Most of what they name is already here under the same
//! name - `strlen` is `strlen` whichever runtime a program was built for.
//! What is not is gathered in this file: the UCRT's own entry points for
//! formatting (`__stdio_common_*`, which every `printf` in a UCRT program
//! is an inline wrapper around), aligned allocation, the wide-character
//! half of `<wchar.h>` and `<wctype.h>`, the locale query, and a few
//! single-precision maths functions a C++ program reaches through
//! `<cmath>`.
//!
//! The locale is "C" and nothing else, throughout. Two encodings are in
//! play and it matters which is which:
//!
//! - The multibyte conversions (`mbrtowc`, `wcrtomb`, `mbstowcs` and the
//!   rest) are the "C" locale's: one byte is one character, its value is
//!   the code unit, and a wide character above 0xFF has no narrow form.
//!   That is what `MB_CUR_MAX` being 1 promises.
//! - Wide text going to or coming from a *stream* - `fputwc`, `fgetwc`,
//!   `vfwprintf` - is UTF-8. ASCII is one byte either way, which is all
//!   this kernel's console can show; above it, UTF-8 is what a log file
//!   read anywhere else will be expected to hold, and it loses nothing.

use super::*;

// ---- aligned allocation ----------------------------------------------
//
// Over-allocate, round up, and keep what is needed to undo it in the
// sixteen bytes in front of the block handed out: the pointer `malloc`
// returned, and the size asked for (which `_aligned_realloc` needs, and
// which the heap cannot report for an interior pointer). DXVK asks for
// 64- and 256-byte alignment for objects it hands the GPU's structures
// to, and alignment it does not get is a fault in a vector move some
// distance from here.

/// What sits immediately before an aligned block.
#[repr(C)]
struct AlignedHeader {
    /// The pointer `malloc` returned, which is what `free` needs.
    raw: *mut c_void,
    /// The size the caller asked for.
    size: usize,
}

const ALIGNED_HEADER: usize = core::mem::size_of::<AlignedHeader>();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _aligned_malloc(size: usize, align: usize) -> *mut c_void {
    unsafe {
        // A power of two, as documented; anything else is the caller's
        // mistake and the documented answer is EINVAL and no block.
        if align == 0 || !align.is_power_of_two() {
            return failed(EINVAL, core::ptr::null_mut());
        }
        let align = align.max(core::mem::align_of::<AlignedHeader>());
        let Some(total) = size.checked_add(align - 1).and_then(|n| n.checked_add(ALIGNED_HEADER))
        else {
            return failed(ENOMEM, core::ptr::null_mut());
        };
        let raw = malloc(total);
        if raw.is_null() {
            return failed(ENOMEM, core::ptr::null_mut());
        }
        let user = (raw as usize + ALIGNED_HEADER + align - 1) & !(align - 1);
        let header = (user - ALIGNED_HEADER) as *mut AlignedHeader;
        (*header).raw = raw;
        (*header).size = size;
        user as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _aligned_free(mem: *mut c_void) {
    unsafe {
        if mem.is_null() {
            return;
        }
        let header = (mem as usize - ALIGNED_HEADER) as *const AlignedHeader;
        free((*header).raw);
    }
}

/// Always a new block and a copy, rather than growing in place: the heap
/// could move the underlying allocation to an address with a different
/// remainder, and then the data would sit at the wrong offset from the
/// new aligned start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _aligned_realloc(mem: *mut c_void, size: usize, align: usize) -> *mut c_void {
    unsafe {
        if mem.is_null() {
            return _aligned_malloc(size, align);
        }
        if size == 0 {
            _aligned_free(mem);
            return core::ptr::null_mut();
        }
        let fresh = _aligned_malloc(size, align);
        if fresh.is_null() {
            // The old block is untouched, as `realloc` promises.
            return core::ptr::null_mut();
        }
        let header = (mem as usize - ALIGNED_HEADER) as *const AlignedHeader;
        memcpy(fresh as *mut u8, mem as *const u8, (*header).size.min(size));
        _aligned_free(mem);
        fresh
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _aligned_msize(mem: *mut c_void, _align: usize, _offset: usize) -> usize {
    unsafe {
        if mem.is_null() {
            return failed(EINVAL, usize::MAX);
        }
        (*((mem as usize - ALIGNED_HEADER) as *const AlignedHeader)).size
    }
}

// ---- the standard streams --------------------------------------------

/// The UCRT's `__iob_func`: one stream at a time, by number. The same
/// three objects `__iob_func` hands out as an array, so `stdout` reached
/// either way is one `FILE`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __acrt_iob_func(index: u32) -> *mut FileHandle {
    unsafe {
        if index > 2 {
            return core::ptr::null_mut();
        }
        standard_streams().add(index as usize)
    }
}

// ---- stream locks ----------------------------------------------------
//
// One recursive lock per slot in the stream table, beside it rather than
// inside the `FILE` because the `FILE` layout belongs to the program's
// headers. The lock is the C++ mutex's, which is recursive and built on
// `WaitOnAddress`, so a stream locked by `_lock_file` and then written
// by a `fprintf` that locks it again does not deadlock against itself.
//
// What it buys: a whole formatted line from one thread arrives together
// instead of interleaved byte by byte with another thread's, which with
// writes a byte at a time is otherwise what happens. DXVK's logger takes
// the lock around each message for exactly this.

const fn unlocked() -> MtxImp {
    MtxImp {
        kind: 0x101, // _Mtx_plain | _Mtx_recursive
        pad: 0,
        unused: 0,
        lock: 0,
        rest: [0; 6],
        owner: FREE,
        count: 0,
    }
}

static mut FILE_LOCKS: [MtxImp; MAX_FILES] = [const { unlocked() }; MAX_FILES];

/// The lock for a stream, or none for a pointer that is not one of the
/// table's - which is no lock rather than a fault, because a program
/// passing a `FILE` from somewhere else is not something to crash over.
unsafe fn lock_for(f: *mut FileHandle) -> *mut MtxImp {
    let base = &raw mut FILES as usize;
    let at = f as usize;
    let size = core::mem::size_of::<FileHandle>();
    if at < base || at >= base + MAX_FILES * size || (at - base) % size != 0 {
        return core::ptr::null_mut();
    }
    unsafe { (&raw mut FILE_LOCKS as *mut MtxImp).add((at - base) / size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lock_file(f: *mut FileHandle) {
    unsafe {
        let m = lock_for(f);
        if !m.is_null() {
            _Mtx_lock(m);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _unlock_file(f: *mut FileHandle) {
    unsafe {
        let m = lock_for(f);
        if !m.is_null() {
            _Mtx_unlock(m);
        }
    }
}

// ---- the UCRT's formatting entry points ------------------------------
//
// In the UCRT, `printf` and its family are inline functions in the
// header, and each is a call to one of these with an options word
// saying which family's rules apply. The bits are the header's:

const LEGACY_VSPRINTF_NULL_TERMINATION: u64 = 1;
const STANDARD_SNPRINTF_BEHAVIOR: u64 = 2;
const LEGACY_WIDE_SPECIFIERS: u64 = 4;
// LEGACY_MSVCRT_COMPATIBILITY (8) and LEGACY_THREE_DIGIT_EXPONENTS (16)
// change how infinities and exponents are spelled. The formatter here
// writes neither form differently, so both are accepted and ignored.

/// How long a format would come out, without putting it anywhere.
unsafe fn measure(fmt: *const u8, args: *const u64, wide_default: bool) -> usize {
    unsafe {
        let mut out = Out { into: core::ptr::null_mut(), limit: None, at: 0, total: 0, file: None };
        format_as(&mut out, fmt, Args(args), wide_default);
        out.total
    }
}

/// A format rendered into a fresh block of exactly its length plus a
/// terminator, for the entry points that have to see the whole result
/// before they know what to do with it. The caller frees it.
unsafe fn render(fmt: *const u8, args: *const u64, wide_default: bool) -> Option<(*mut u8, usize)> {
    unsafe {
        let n = measure(fmt, args, wide_default);
        let into = malloc(n + 1) as *mut u8;
        if into.is_null() {
            return None;
        }
        let mut out = Out { into, limit: Some(n), at: 0, total: 0, file: None };
        format_as(&mut out, fmt, Args(args), wide_default);
        *into.add(n) = 0;
        Some((into, n))
    }
}

/// What a bounded `sprintf` does once the first `min(n, count)` units of
/// an `n`-unit result are in the buffer: terminate or not, and say what.
///
/// Three contracts, chosen by the options word:
///
/// - Standard (`snprintf`, `vsnprintf` - what MinGW's use): at most
///   `count - 1` units and always a terminator when `count` is not
///   zero; the return is the full length, so a caller can tell it was
///   cut short and by how much.
/// - Legacy (`_vsnprintf`): terminated only if there is room. Exactly
///   filling the buffer is success with no terminator; overflowing is
///   -1 with no terminator.
/// - Neither: terminated always, at the cost of the last unit if need
///   be, and -1 for anything that did not fit with its terminator.
///
/// In every mode a result that fits with its terminator is terminated
/// and its length returned.
unsafe fn finish<T: Copy>(options: u64, buf: *mut T, count: usize, n: usize, nul: T) -> i32 {
    unsafe {
        if options & STANDARD_SNPRINTF_BEHAVIOR != 0 {
            if count > 0 {
                *buf.add(n.min(count - 1)) = nul;
            }
            return n as i32;
        }
        if n < count {
            *buf.add(n) = nul;
            return n as i32;
        }
        if options & LEGACY_VSPRINTF_NULL_TERMINATION != 0 {
            return if n == count { n as i32 } else { -1 };
        }
        if count > 0 {
            *buf.add(count - 1) = nul;
        }
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vsprintf(
    options: u64,
    buf: *mut u8,
    count: usize,
    fmt: *const u8,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if fmt.is_null() {
            return failed(EINVAL, -1);
        }
        // The documented way to ask how long the result would be.
        if buf.is_null() {
            return if count == 0 { measure(fmt, args, false) as i32 } else { failed(EINVAL, -1) };
        }
        let mut out = Out { into: buf, limit: Some(count), at: 0, total: 0, file: None };
        format_as(&mut out, fmt, Args(args), false);
        finish(options, buf, count, out.total, 0u8)
    }
}

/// `_vsnprintf_s`: a buffer size *and* a most-to-write, where the
/// buffer size is a promise the call checks rather than a limit it
/// truncates to.
///
/// With `max_count` of `_TRUNCATE` (all ones) or below the buffer size,
/// the result is cut to fit, terminated, and -1 says it was cut. A
/// result that does not fit a buffer the caller said was big enough is
/// an error instead: the buffer is emptied, errno is ERANGE, and -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vsnprintf_s(
    _options: u64,
    buf: *mut u8,
    size: usize,
    max_count: usize,
    fmt: *const u8,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if buf.is_null() || size == 0 {
            return failed(EINVAL, -1);
        }
        if fmt.is_null() {
            *buf = 0;
            return failed(EINVAL, -1);
        }
        let truncating = max_count == usize::MAX || max_count < size;
        let cap = if truncating { max_count.min(size - 1) } else { size - 1 };
        let mut out = Out { into: buf, limit: Some(cap), at: 0, total: 0, file: None };
        format_as(&mut out, fmt, Args(args), false);
        let n = out.total;
        if n <= cap {
            *buf.add(n) = 0;
            return n as i32;
        }
        if truncating {
            *buf.add(cap) = 0;
            return -1;
        }
        *buf = 0;
        failed(34, -1) // ERANGE
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vfprintf(
    _options: u64,
    f: *mut FileHandle,
    fmt: *const u8,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if f.is_null() || fmt.is_null() {
            return failed(EINVAL, -1);
        }
        _lock_file(f);
        let mut out = Out { into: core::ptr::null_mut(), limit: None, at: 0, total: 0, file: Some(f) };
        let n = format_as(&mut out, fmt, Args(args), false);
        _unlock_file(f);
        n
    }
}

/// A wide format as UTF-8, in a fresh block the caller frees.
///
/// The formatter reads narrow formats, and every directive is ASCII, so
/// narrowing the format loses nothing it needs; literal text above ASCII
/// rides through as UTF-8 and comes back out whole.
unsafe fn narrow_format(fmt: *const u16) -> *mut u8 {
    unsafe {
        let n = wcslen(fmt);
        // Three bytes for any one unit, and four for a pair of two.
        let into = malloc(n * 3 + 1) as *mut u8;
        if into.is_null() {
            return into;
        }
        let mut out = Out { into, limit: None, at: 0, total: 0, file: None };
        emit_wide(&mut out, fmt, n);
        *into.add(out.at) = 0;
        into
    }
}

/// UTF-8 back to UTF-16, writing at most `room` units (when `into` is
/// not null) and returning how many the whole input makes.
///
/// A byte that does not start a well-formed sequence stands for itself,
/// as Latin-1: narrow text that was never UTF-8, printed with `%hs` into
/// a wide format, comes out as the characters it was meant to be in the
/// "C" locale rather than as replacement marks.
unsafe fn widen_utf8(s: *const u8, n: usize, into: *mut u16, room: usize) -> usize {
    unsafe {
        let put = |units: &mut usize, u: u16| {
            if !into.is_null() && *units < room {
                *into.add(*units) = u;
            }
            *units += 1;
        };
        let mut units = 0usize;
        let mut i = 0usize;
        while i < n {
            let b = *s.add(i);
            let (need, min, mut cp) = match b {
                0x00..=0x7F => (0, 0, b as u32),
                0xC2..=0xDF => (1, 0x80, (b & 0x1F) as u32),
                0xE0..=0xEF => (2, 0x800, (b & 0x0F) as u32),
                0xF0..=0xF4 => (3, 0x1_0000, (b & 0x07) as u32),
                _ => (usize::MAX, 0, 0),
            };
            let mut ok = need != usize::MAX && i + need < n;
            if ok {
                for k in 1..=need {
                    let c = *s.add(i + k);
                    if c & 0xC0 != 0x80 {
                        ok = false;
                        break;
                    }
                    cp = (cp << 6) | (c & 0x3F) as u32;
                }
                ok = ok && cp >= min && cp <= 0x10_FFFF;
            }
            if !ok {
                put(&mut units, b as u16);
                i += 1;
                continue;
            }
            i += need + 1;
            if cp >= 0x1_0000 {
                let v = cp - 0x1_0000;
                put(&mut units, 0xD800 + (v >> 10) as u16);
                put(&mut units, 0xDC00 + (v & 0x3FF) as u16);
            } else {
                put(&mut units, cp as u16);
            }
        }
        units
    }
}

/// `vswprintf` and its family: a wide format into a wide buffer.
///
/// Formatted as UTF-8 by the one formatter and widened afterwards - see
/// `narrow_format` and `widen_utf8`. `%s` and `%c` in the format mean
/// wide arguments when the options word carries the legacy-wide bit
/// (Microsoft's historical meaning) and narrow ones without it (the C
/// standard's); `%ls` is always wide and `%hs` always narrow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vswprintf(
    options: u64,
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if fmt.is_null() || (buf.is_null() && count != 0) {
            return failed(EINVAL, -1);
        }
        let narrow = narrow_format(fmt);
        if narrow.is_null() {
            return failed(ENOMEM, -1);
        }
        let rendered = render(narrow, args, options & LEGACY_WIDE_SPECIFIERS != 0);
        free(narrow as *mut c_void);
        let Some((text, bytes)) = rendered else {
            return failed(ENOMEM, -1);
        };
        let n = widen_utf8(text, bytes, buf, count);
        free(text as *mut c_void);
        if buf.is_null() {
            return n as i32;
        }
        finish(options, buf, count, n, 0u16)
    }
}

/// `vfwprintf`: a wide format to a stream, which here is UTF-8 bytes.
/// The return is in wide characters, as the standard has it, not in the
/// bytes they became.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vfwprintf(
    options: u64,
    f: *mut FileHandle,
    fmt: *const u16,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if f.is_null() || fmt.is_null() {
            return failed(EINVAL, -1);
        }
        let narrow = narrow_format(fmt);
        if narrow.is_null() {
            return failed(ENOMEM, -1);
        }
        let rendered = render(narrow, args, options & LEGACY_WIDE_SPECIFIERS != 0);
        free(narrow as *mut c_void);
        let Some((text, bytes)) = rendered else {
            return failed(ENOMEM, -1);
        };
        _lock_file(f);
        for i in 0..bytes {
            file_write_byte(f, *text.add(i));
        }
        _unlock_file(f);
        let n = widen_utf8(text, bytes, core::ptr::null_mut(), 0);
        free(text as *mut c_void);
        if (*f).flag & FLAG_ERROR != 0 { -1 } else { n as i32 }
    }
}

/// `vsscanf` under its UCRT name. The buffer count is not used - the
/// scanner stops at the terminator, which a count of "all of it" (what
/// `sscanf` passes) agrees with.
///
/// The secure option (bit 0, `sscanf_s`'s) is refused rather than
/// misread: it puts a buffer size after every `%s`, `%c` and `%[`
/// argument, and the scanner here would take each size for the next
/// argument's pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __stdio_common_vsscanf(
    options: u64,
    input: *const u8,
    _count: usize,
    fmt: *const u8,
    _locale: *mut c_void,
    args: *const u64,
) -> i32 {
    unsafe {
        if options & 1 != 0 {
            return failed(EINVAL, -1);
        }
        vsscanf(input, fmt, args)
    }
}

// ---- the locale --------------------------------------------------------
//
// "C" is the only one. Asking which locale is in force, or asking for
// "C", "POSIX" or the environment's default ("") all succeed and answer
// "C"; asking for anything else fails, which is the documented way to
// say a locale is not available and what a program falls back from.

static C_LOCALE: [u8; 2] = [b'C', 0];
static WIDE_C_LOCALE: [u16; 2] = [b'C' as u16, 0];
const LC_MAX: i32 = 5;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setlocale(category: i32, locale: *const u8) -> *mut u8 {
    unsafe {
        if !(0..=LC_MAX).contains(&category) {
            return core::ptr::null_mut();
        }
        let answer = C_LOCALE.as_ptr() as *mut u8;
        if locale.is_null()
            || *locale == 0
            || strcmp(locale, b"C\0".as_ptr()) == 0
            || strcmp(locale, b"POSIX\0".as_ptr()) == 0
        {
            answer
        } else {
            core::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsetlocale(category: i32, locale: *const u16) -> *mut u16 {
    unsafe {
        if !(0..=LC_MAX).contains(&category) {
            return core::ptr::null_mut();
        }
        let is = |name: &[u8]| {
            for (k, &b) in name.iter().enumerate() {
                if *locale.add(k) != b as u16 {
                    return false;
                }
            }
            *locale.add(name.len()) == 0
        };
        if locale.is_null() || *locale == 0 || is(b"C") || is(b"POSIX") {
            WIDE_C_LOCALE.as_ptr() as *mut u16
        } else {
            core::ptr::null_mut()
        }
    }
}

// ---- more number parsing -----------------------------------------------

/// `strtoll`, with the standard's overflow rule that `strtol` here does
/// not have: an out-of-range value saturates and sets ERANGE.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoll(s: *const u8, end: *mut *mut u8, base: i32) -> i64 {
    unsafe {
        let (negative, value, _, overflowed) = parse_full(s, end, base);
        if negative {
            if overflowed || value > 1u64 << 63 {
                return failed(34, i64::MIN);
            }
            (value as i64).wrapping_neg()
        } else {
            if overflowed || value > i64::MAX as u64 {
                return failed(34, i64::MAX);
            }
            value as i64
        }
    }
}

/// `strtoull`. A leading minus is allowed and negates in unsigned
/// arithmetic, as the standard says - "-1" is the largest value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoull(s: *const u8, end: *mut *mut u8, base: i32) -> u64 {
    unsafe {
        let (negative, value, _, overflowed) = parse_full(s, end, base);
        if overflowed {
            return failed(34, u64::MAX);
        }
        if negative { value.wrapping_neg() } else { value }
    }
}

// ---- strings, narrow and wide ------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strnlen(s: *const u8, most: usize) -> usize {
    unsafe {
        let mut n = 0;
        while n < most && s.add(n).read_volatile() != 0 {
            n += 1;
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsnlen(s: *const u16, most: usize) -> usize {
    unsafe {
        let mut n = 0;
        while n < most && s.add(n).read_volatile() != 0 {
            n += 1;
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscmp(a: *const u16, b: *const u16) -> i32 {
    unsafe { wcsncmp(a, b, usize::MAX) }
}

/// Case folded with `towlower`, so Latin-1 letters compare equal to
/// their capitals as well as ASCII ones.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
    unsafe {
        let mut i = 0;
        loop {
            let x = towlower(*a.add(i));
            let y = towlower(*b.add(i));
            if x != y {
                return x as i32 - y as i32;
            }
            if x == 0 {
                return 0;
            }
            i += 1;
        }
    }
}

// Collation in the "C" locale is code-unit order, so these are `strcmp`
// and a copy. The `xfrm` pair return the length the transformed string
// needs whether or not it fitted, which is how a caller sizes the
// buffer for a second call; when it did not fit the contents are
// unspecified, and here the buffer is left as it was.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcoll(a: *const u8, b: *const u8) -> i32 {
    unsafe { strcmp(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscoll(a: *const u16, b: *const u16) -> i32 {
    unsafe { wcscmp(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strxfrm(into: *mut u8, from: *const u8, size: usize) -> usize {
    unsafe {
        let n = len(from);
        if n < size {
            memcpy(into, from, n + 1);
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsxfrm(into: *mut u16, from: *const u16, size: usize) -> usize {
    unsafe {
        let n = wcslen(from);
        if n < size {
            for i in 0..=n {
                *into.add(i) = *from.add(i);
            }
        }
        n
    }
}

// ---- wide character classes ------------------------------------------
//
// ASCII and Latin-1 (U+0000 to U+00FF), and nothing above: a character
// past U+00FF belongs to no class and has no case. Latin-1 is where the
// table stops because it is where a byte stops; claiming to classify
// Greek or CJK would need tables this library has no reason to carry.
//
// The class bits are Microsoft's, not a choice: `wctype_t` is a
// sixteen-bit mask of them, and a program calls `iswctype(c, _ALPHA)`
// with the header's constant directly, never going through `wctype`.

const C_UPPER: u16 = 0x01;
const C_LOWER: u16 = 0x02;
const C_DIGIT: u16 = 0x04;
const C_SPACE: u16 = 0x08;
const C_PUNCT: u16 = 0x10;
const C_CONTROL: u16 = 0x20;
const C_BLANK: u16 = 0x40;
const C_HEX: u16 = 0x80;
/// A letter that is neither upper nor lower case - and, combined with
/// those two, the `_ALPHA` mask.
const C_LETTER: u16 = 0x100;
const C_ALPHA: u16 = C_LETTER | C_UPPER | C_LOWER;

fn wide_class(c: u16) -> u16 {
    match c {
        0x09 => C_CONTROL | C_SPACE | C_BLANK,
        0x0A..=0x0D => C_CONTROL | C_SPACE,
        0x00..=0x1F | 0x7F..=0x9F => C_CONTROL,
        0x20 | 0xA0 => C_SPACE | C_BLANK,
        0x30..=0x39 => C_DIGIT | C_HEX,
        0x41..=0x46 => C_UPPER | C_LETTER | C_HEX,
        0x61..=0x66 => C_LOWER | C_LETTER | C_HEX,
        0x47..=0x5A | 0xC0..=0xD6 | 0xD8..=0xDE => C_UPPER | C_LETTER,
        0x67..=0x7A | 0xB5 | 0xDF..=0xF6 | 0xF8..=0xFF => C_LOWER | C_LETTER,
        // The feminine and masculine ordinals are letters without case.
        0xAA | 0xBA => C_LETTER,
        0x21..=0x7E | 0xA1..=0xBF | 0xD7 | 0xF7 => C_PUNCT,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn iswctype(c: u16, mask: u16) -> i32 {
    (wide_class(c) & mask) as i32
}

/// The mask for a class name, or zero for a name that is not one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wctype(name: *const u8) -> u16 {
    unsafe {
        if name.is_null() {
            return 0;
        }
        let table: [(&[u8], u16); 12] = [
            (b"alnum\0", C_ALPHA | C_DIGIT),
            (b"alpha\0", C_ALPHA),
            (b"blank\0", C_BLANK),
            (b"cntrl\0", C_CONTROL),
            (b"digit\0", C_DIGIT),
            (b"graph\0", C_PUNCT | C_ALPHA | C_DIGIT),
            (b"lower\0", C_LOWER),
            (b"print\0", C_BLANK | C_PUNCT | C_ALPHA | C_DIGIT),
            (b"punct\0", C_PUNCT),
            (b"space\0", C_SPACE),
            (b"upper\0", C_UPPER),
            (b"xdigit\0", C_HEX),
        ];
        for (n, mask) in table {
            if strcmp(name, n.as_ptr()) == 0 {
                return mask;
            }
        }
        0
    }
}

macro_rules! classify_wide {
    ($name:ident, $mask:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(c: u16) -> i32 {
            iswctype(c, $mask)
        }
    };
}

classify_wide!(iswalnum, C_ALPHA | C_DIGIT);
classify_wide!(iswalpha, C_ALPHA);
classify_wide!(iswblank, C_BLANK);
classify_wide!(iswcntrl, C_CONTROL);
classify_wide!(iswdigit, C_DIGIT);
classify_wide!(iswgraph, C_PUNCT | C_ALPHA | C_DIGIT);
classify_wide!(iswlower, C_LOWER);
classify_wide!(iswprint, C_BLANK | C_PUNCT | C_ALPHA | C_DIGIT);
classify_wide!(iswpunct, C_PUNCT);
classify_wide!(iswspace, C_SPACE);
classify_wide!(iswupper, C_UPPER);
classify_wide!(iswxdigit, C_HEX);

/// ASCII and Latin-1. Two Latin-1 letters have capitals outside it:
/// U+00FF's is U+0178, which is mapped both ways because it is one
/// line, and the micro sign's is the Greek capital mu, which is not, so
/// U+00B5 stays as it is.
#[unsafe(no_mangle)]
pub extern "C" fn towupper(c: u16) -> u16 {
    match c {
        0x61..=0x7A | 0xE0..=0xF6 | 0xF8..=0xFE => c - 0x20,
        0xFF => 0x178,
        _ => c,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn towlower(c: u16) -> u16 {
    match c {
        0x41..=0x5A | 0xC0..=0xD6 | 0xD8..=0xDE => c + 0x20,
        0x178 => 0xFF,
        _ => c,
    }
}

// ---- single-precision maths ---------------------------------------------
//
// There is no maths library under this one, so these are written from
// the bits. `fmin` and `fmax` follow C's rule that a NaN is treated as
// missing data: one NaN argument gives the other argument back.

#[unsafe(no_mangle)]
pub extern "C" fn fminf(x: f32, y: f32) -> f32 {
    if x.is_nan() {
        return y;
    }
    if y.is_nan() {
        return x;
    }
    // Equal includes +0 and -0, where the smaller is the negative one.
    if x == y { f32::from_bits(x.to_bits() | y.to_bits()) } else if x < y { x } else { y }
}

#[unsafe(no_mangle)]
pub extern "C" fn fmaxf(x: f32, y: f32) -> f32 {
    if x.is_nan() {
        return y;
    }
    if y.is_nan() {
        return x;
    }
    if x == y { f32::from_bits(x.to_bits() & y.to_bits()) } else if x > y { x } else { y }
}

#[unsafe(no_mangle)]
pub extern "C" fn fmin(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        return y;
    }
    if y.is_nan() {
        return x;
    }
    if x == y { f64::from_bits(x.to_bits() | y.to_bits()) } else if x < y { x } else { y }
}

#[unsafe(no_mangle)]
pub extern "C" fn fmax(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        return y;
    }
    if y.is_nan() {
        return x;
    }
    if x == y { f64::from_bits(x.to_bits() & y.to_bits()) } else if x > y { x } else { y }
}

/// Nearest integer, halves away from zero.
///
/// Done on the bits rather than as `trunc(x + 0.5)`, which is wrong for
/// the largest float below one half: adding 0.5 to it rounds up to
/// exactly 1.0 in single precision, and the answer comes out 1 instead
/// of 0. Here the half-unit is added to the magnitude's bits and the
/// fraction cleared, which carries into the integer part exactly when
/// the fraction was at least one half.
#[unsafe(no_mangle)]
pub extern "C" fn roundf(x: f32) -> f32 {
    let bits = x.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127;
    if exponent >= 23 {
        // Already an integer, or infinite, or NaN.
        return x;
    }
    let sign = bits & 0x8000_0000;
    if exponent < 0 {
        // Below one: a half or more is one, less is zero, signed.
        return if exponent == -1 { f32::from_bits(sign | 0x3F80_0000) } else { f32::from_bits(sign) };
    }
    let fraction = 0x007F_FFFF >> exponent;
    if bits & fraction == 0 {
        return x;
    }
    f32::from_bits((bits + (0x0040_0000 >> exponent)) & !fraction)
}

#[unsafe(no_mangle)]
pub extern "C" fn round(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7FF) as i64 - 1023;
    if exponent >= 52 {
        return x;
    }
    let sign = bits & (1 << 63);
    if exponent < 0 {
        return if exponent == -1 {
            f64::from_bits(sign | 0x3FF0_0000_0000_0000)
        } else {
            f64::from_bits(sign)
        };
    }
    let fraction = 0x000F_FFFF_FFFF_FFFFu64 >> exponent;
    if bits & fraction == 0 {
        return x;
    }
    f64::from_bits((bits + (0x0008_0000_0000_0000u64 >> exponent)) & !fraction)
}

/// Base-two logarithm of a positive, finite, normal double.
///
/// The exponent comes off the bits; the mantissa is brought into
/// [sqrt(1/2), sqrt(2)) so the series below converges fast, and its natural log is
/// 2 atanh(s) for s = (m-1)/(m+1), whose odd-power series needs a dozen
/// terms for full double precision at |s| <= 0.172.
fn log2_positive(x: f64) -> f64 {
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut term = s;
    let mut sum = 0.0;
    let mut k = 1.0;
    for _ in 0..14 {
        sum += term / k;
        term *= s2;
        k += 2.0;
    }
    e as f64 + 2.0 * sum * core::f64::consts::LOG2_E
}

/// Two to a power, for |t| small enough that the result's exponent fits
/// a double: split into an integer and a part in [-1/2, 1/2], take 2 to the
/// part by its Taylor series in t ln 2, and put the integer straight
/// into the exponent bits.
fn exp2_bounded(t: f64) -> f64 {
    let k = round(t);
    let f = (t - k) * core::f64::consts::LN_2;
    let mut sum = 1.0;
    let mut term = 1.0;
    for n in 1..18 {
        term *= f / n as f64;
        sum += term;
    }
    sum * f64::from_bits(((k as i64 + 1023) as u64) << 52)
}

/// Whether a float is an integer, and if so whether it is odd.
fn integer_kind(y: f32) -> (bool, bool) {
    if !y.is_finite() {
        return (false, false);
    }
    let bits = y.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127;
    if exponent < 0 {
        return (y == 0.0, false);
    }
    if exponent >= 24 {
        return (true, false); // every float this large is even
    }
    let fraction = 0x007F_FFFF >> exponent;
    if bits & fraction != 0 {
        return (false, false);
    }
    // The units bit of the integer part.
    let odd = if exponent == 0 { true } else { bits & (0x0080_0000 >> exponent) != 0 };
    (true, odd)
}

/// `powf`, with every special case C's Annex F lists, and the ordinary
/// case computed in double precision as 2^(y log2|x|).
///
/// Doing the work in double is what makes it accurate enough: the
/// exponent y log2|x| has to be within about 150 of zero for the result
/// to be a finite non-zero float, so its absolute error in double is
/// around 1e-13 and the result's relative error the same - five orders
/// below a float's last bit. The rounding to single precision at the
/// end is then very nearly the correct one.
#[unsafe(no_mangle)]
pub extern "C" fn powf(x: f32, y: f32) -> f32 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return f32::NAN;
    }
    let (y_integer, y_odd) = integer_kind(y);
    let negative_x = x.is_sign_negative();
    let ax = f32::from_bits(x.to_bits() & 0x7FFF_FFFF);

    if y.is_infinite() {
        if ax == 1.0 {
            return 1.0; // (-1)^+-inf
        }
        return if (ax < 1.0) == (y < 0.0) { f32::INFINITY } else { 0.0 };
    }
    if ax == 0.0 || ax.is_infinite() {
        // Zero and infinity are reciprocals here: 0^y is inf^-y.
        let huge = (ax == 0.0) == (y < 0.0);
        let magnitude = if huge { f32::INFINITY } else { 0.0 };
        return if negative_x && y_odd { -magnitude } else { magnitude };
    }
    if negative_x && !y_integer {
        return f32::NAN;
    }
    let t = y as f64 * log2_positive(ax as f64);
    let magnitude = if t > 200.0 {
        f32::INFINITY
    } else if t < -200.0 {
        0.0
    } else {
        exp2_bounded(t) as f32
    };
    if negative_x && y_odd { -magnitude } else { magnitude }
}

// ---- files, wide and otherwise -------------------------------------------

/// The longest path the wide buffer in `open_stream` matches.
const PATH_MOST: usize = 260;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfopen(name: *const u16, mode: *const u16) -> *mut FileHandle {
    unsafe {
        if name.is_null() || mode.is_null() {
            return failed(EINVAL, core::ptr::null_mut());
        }
        // The name goes through wide, as it came; only the mode is
        // narrowed, and every character a mode may hold is ASCII.
        let mut path = [0u16; PATH_MOST];
        let n = wcslen(name).min(PATH_MOST - 1);
        for i in 0..n {
            path[i] = *name.add(i);
        }
        let mut narrow_mode = [0u8; 32];
        let m = wcslen(mode).min(narrow_mode.len() - 1);
        for i in 0..m {
            let c = *mode.add(i);
            narrow_mode[i] = if c < 0x80 { c as u8 } else { b'?' };
        }
        open_stream(path.as_ptr(), narrow_mode.as_ptr())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfopen_s(
    out: *mut *mut FileHandle,
    name: *const u16,
    mode: *const u16,
) -> i32 {
    unsafe {
        if out.is_null() {
            return failed(EINVAL, EINVAL);
        }
        let f = _wfopen(name, mode);
        *out = f;
        if f.is_null() { *_errno() } else { 0 }
    }
}

/// Sixty-four-bit offsets all the way down: `fseeko` and `ftello` take
/// and return them and `SetFilePointerEx` is sixty-four bits, so a file
/// past 2 GiB seeks correctly.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fseeki64(f: *mut FileHandle, offset: i64, from: i32) -> i32 {
    unsafe { fseeko(f, offset, from) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ftelli64(f: *mut FileHandle) -> i64 {
    unsafe { ftello(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetc(f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() {
            return failed(EINVAL, -1);
        }
        let mut b = 0u8;
        if fread(&mut b, 1, 1, f) == 1 { b as i32 } else { -1 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getc(f: *mut FileHandle) -> i32 {
    unsafe { fgetc(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getchar() -> i32 {
    unsafe { fgetc(standard_streams()) }
}

/// `WEOF`: `wint_t` is sixteen bits on Windows, and this is its all-ones.
const WEOF: u16 = 0xFFFF;

/// One UTF-8 character from a stream, as a UTF-16 unit.
///
/// A lead byte whose continuation is missing or malformed is returned as
/// its own value and the byte that broke the sequence is pushed back, so
/// a file that is really Latin-1 still reads as text. A code point above
/// U+FFFF has no single `wchar_t` and reads as U+FFFD.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetwc(f: *mut FileHandle) -> u16 {
    unsafe {
        let first = fgetc(f);
        if first < 0 {
            return WEOF;
        }
        let b = first as u8;
        let (need, min, mut cp) = match b {
            0x00..=0x7F => return b as u16,
            0xC2..=0xDF => (1, 0x80, (b & 0x1F) as u32),
            0xE0..=0xEF => (2, 0x800, (b & 0x0F) as u32),
            0xF0..=0xF4 => (3, 0x1_0000, (b & 0x07) as u32),
            _ => return b as u16,
        };
        for _ in 0..need {
            let c = fgetc(f);
            if c < 0 {
                return b as u16;
            }
            if c & 0xC0 != 0x80 {
                ungetc(c, f);
                return b as u16;
            }
            cp = (cp << 6) | (c as u32 & 0x3F);
        }
        if cp < min || cp > 0xFFFF { 0xFFFD } else { cp as u16 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getwc(f: *mut FileHandle) -> u16 {
    unsafe { fgetwc(f) }
}

/// One wide character to a stream, as UTF-8. A lone surrogate is written
/// as its own three-byte form, there being no partner to combine it
/// with one character at a time.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputwc(c: u16, f: *mut FileHandle) -> u16 {
    unsafe {
        if f.is_null() {
            return failed(EINVAL, WEOF);
        }
        let mut b = [0u8; 4];
        let n = utf8(c as u32, &mut b);
        for &byte in &b[..n] {
            file_write_byte(f, byte);
        }
        if (*f).flag & FLAG_ERROR != 0 { WEOF } else { c }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putwc(c: u16, f: *mut FileHandle) -> u16 {
    unsafe { fputwc(c, f) }
}

/// Pushes back an ASCII character. Anything above is refused with WEOF:
/// it would be several bytes in the stream, and a stream here holds one
/// pushed-back byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetwc(c: u16, f: *mut FileHandle) -> u16 {
    unsafe {
        if c == WEOF || c >= 0x80 {
            return WEOF;
        }
        if ungetc(c as i32, f) < 0 { WEOF } else { c }
    }
}

// ---- multibyte conversion, "C" locale ------------------------------------
//
// One byte, one character, the byte's value as the code unit - see the
// top of the file. The `mbstate_t` arguments carry nothing, because no
// character here is ever half-read.

const EILSEQ: i32 = 42;
const CONVERSION_FAILED: usize = usize::MAX;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbrtowc(into: *mut u16, s: *const u8, n: usize, _state: *mut c_void) -> usize {
    unsafe {
        if s.is_null() {
            return 0;
        }
        if n == 0 {
            return usize::MAX - 1; // (size_t)-2: incomplete
        }
        let b = *s;
        if !into.is_null() {
            *into = b as u16;
        }
        if b == 0 { 0 } else { 1 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbrlen(s: *const u8, n: usize, state: *mut c_void) -> usize {
    unsafe { mbrtowc(core::ptr::null_mut(), s, n, state) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbtowc(into: *mut u16, s: *const u8, n: usize) -> i32 {
    unsafe {
        if s.is_null() {
            return 0; // no shift states
        }
        if n == 0 {
            return -1;
        }
        mbrtowc(into, s, n, core::ptr::null_mut()) as i32
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn btowc(c: i32) -> u16 {
    if (0..=255).contains(&c) { c as u16 } else { WEOF }
}

#[unsafe(no_mangle)]
pub extern "C" fn wctob(c: u16) -> i32 {
    if c <= 0xFF { c as i32 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcrtomb(into: *mut u8, c: u16, _state: *mut c_void) -> usize {
    unsafe {
        if into.is_null() {
            return 1; // as if converting L'\0' into a buffer of our own
        }
        if c > 0xFF {
            return failed(EILSEQ, CONVERSION_FAILED);
        }
        *into = c as u8;
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wctomb(into: *mut u8, c: u16) -> i32 {
    unsafe {
        if into.is_null() {
            return 0; // no shift states
        }
        if c > 0xFF {
            return failed(EILSEQ, -1);
        }
        *into = c as u8;
        1
    }
}

/// A string's worth of `mbrtowc`. `*src` is left after the last
/// character converted when `room` runs out, and set to null when the
/// terminator was reached (and stored, if there was room for it); the
/// return never counts the terminator. A null `into` means "count only"
/// and ignores `room`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbsrtowcs(
    into: *mut u16,
    src: *mut *const u8,
    room: usize,
    _state: *mut c_void,
) -> usize {
    unsafe {
        if src.is_null() || (*src).is_null() {
            return failed(EINVAL, CONVERSION_FAILED);
        }
        let s = *src;
        if into.is_null() {
            return len(s);
        }
        let mut n = 0;
        while n < room {
            let b = *s.add(n);
            *into.add(n) = b as u16;
            if b == 0 {
                *src = core::ptr::null();
                return n;
            }
            n += 1;
        }
        *src = s.add(n);
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsrtombs(
    into: *mut u8,
    src: *mut *const u16,
    room: usize,
    _state: *mut c_void,
) -> usize {
    unsafe {
        if src.is_null() || (*src).is_null() {
            return failed(EINVAL, CONVERSION_FAILED);
        }
        let s = *src;
        let mut n = 0;
        loop {
            if !into.is_null() && n >= room {
                *src = s.add(n);
                return n;
            }
            let c = *s.add(n);
            if c > 0xFF {
                if !into.is_null() {
                    *src = s.add(n);
                }
                return failed(EILSEQ, CONVERSION_FAILED);
            }
            if !into.is_null() {
                *into.add(n) = c as u8;
            }
            if c == 0 {
                if !into.is_null() {
                    *src = core::ptr::null();
                }
                return n;
            }
            n += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbstowcs(into: *mut u16, s: *const u8, room: usize) -> usize {
    unsafe {
        let mut at = s;
        mbsrtowcs(into, &mut at, room, core::ptr::null_mut())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstombs(into: *mut u8, s: *const u16, room: usize) -> usize {
    unsafe {
        let mut at = s;
        wcsrtombs(into, &mut at, room, core::ptr::null_mut())
    }
}

// ---- randomness ------------------------------------------------------------

#[path = "../../common/hwrandom.rs"]
mod hwrandom;

/// `rand_s`: a random `unsigned int` and no seed.
///
/// Documented as the cryptographically secure one - Windows' draws on
/// `RtlGenRandom` - so it draws on the same hardware generator every
/// other secure source here uses (see `common/hwrandom.rs`). Without
/// one it fails with ENOMEM, as the C runtime's does when its generator
/// does, and leaves zero.
///
/// It used to fall back to splitmix64 seeded from the timestamp
/// counter, which is a guessable sequence under a name that promises an
/// unguessable one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rand_s(out: *mut u32) -> i32 {
    unsafe {
        if out.is_null() {
            return failed(EINVAL, EINVAL);
        }
        match hwrandom::word() {
            Some(v) => {
                *out = v as u32;
                0
            }
            None => {
                *out = 0;
                failed(ENOMEM, ENOMEM)
            }
        }
    }
}

// ---- time, wide ------------------------------------------------------------

/// `strftime` with wide strings: the format narrowed to UTF-8, formatted
/// by `strftime`, widened back. Returns 0, with an empty string, when
/// the result and its terminator do not fit `size` wide characters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsftime(
    into: *mut u16,
    size: usize,
    format: *const u16,
    from: *const Tm,
) -> usize {
    unsafe {
        if into.is_null() || size == 0 || format.is_null() || from.is_null() {
            return failed(EINVAL, 0);
        }
        let narrow = narrow_format(format);
        if narrow.is_null() {
            *into = 0;
            return failed(ENOMEM, 0);
        }
        // Every wide unit is at most three UTF-8 bytes, so a narrow
        // result too long for this would be too long for `size` anyway.
        let room = size.saturating_mul(3).saturating_add(1);
        let bytes = malloc(room) as *mut u8;
        if bytes.is_null() {
            free(narrow as *mut c_void);
            *into = 0;
            return failed(ENOMEM, 0);
        }
        let n = strftime(bytes, room, narrow, from);
        let units = widen_utf8(bytes, n, into, size);
        free(narrow as *mut c_void);
        free(bytes as *mut c_void);
        if units >= size {
            *into = 0;
            return 0;
        }
        *into.add(units) = 0;
        units
    }
}

// ---- invalid parameters -----------------------------------------------------

/// The handler `_set_invalid_parameter_handler` installed, as an address;
/// zero for none.
static INVALID_PARAMETER_HANDLER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// An invalid parameter handler: the expression, function and file (wide,
/// and null in a release runtime, which is the only kind there is here),
/// the line, and a reserved word.
type InvalidParameterHandler = unsafe extern "C" fn(*const u16, *const u16, *const u16, u32, usize);

/// Installs the process's invalid parameter handler and returns the one
/// it replaces; null puts back the default, which ends the process.
#[unsafe(no_mangle)]
pub extern "C" fn _set_invalid_parameter_handler(handler: usize) -> usize {
    INVALID_PARAMETER_HANDLER.swap(handler, core::sync::atomic::Ordering::AcqRel)
}

#[unsafe(no_mangle)]
pub extern "C" fn _get_invalid_parameter_handler() -> usize {
    INVALID_PARAMETER_HANDLER.load(core::sync::atomic::Ordering::Acquire)
}

/// What a CRT function given an argument it cannot accept calls before it
/// fails with EINVAL: the installed handler, which may return - and then
/// so does this, and the caller fails - or, with none installed, the
/// default, which ends the process the way the Microsoft runtime does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _invalid_parameter(
    expression: *const u16, function: *const u16, file: *const u16, line: u32, reserved: usize,
) {
    let handler = _get_invalid_parameter_handler();
    if handler == 0 {
        unsafe { _invoke_watson(expression, function, file, line, reserved) }
    }
    let handler: InvalidParameterHandler = unsafe { core::mem::transmute(handler) };
    unsafe { handler(expression, function, file, line, reserved) }
}

/// The same with nothing to say about where, which is how inline code
/// in the C++ library and in binaries built against the UCRT calls it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _invalid_parameter_noinfo() {
    let none = core::ptr::null();
    unsafe { _invalid_parameter(none, none, none, 0, 0) }
}

/// For a caller with no way to fail: the handler runs, and if it returns
/// the process ends anyway.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _invalid_parameter_noinfo_noreturn() -> ! {
    let none = core::ptr::null();
    unsafe {
        _invalid_parameter(none, none, none, 0, 0);
        _invoke_watson(none, none, none, 0, 0)
    }
}

/// The default handler's end: the Microsoft runtime fails fast with
/// FAST_FAIL_INVALID_ARG, and a process that fails fast exits with
/// STATUS_STACK_BUFFER_OVERRUN, so that is the code here too - a parent
/// reading it sees what it would on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _invoke_watson(
    _expression: *const u16, _function: *const u16, _file: *const u16, _line: u32, _reserved: usize,
) -> ! {
    unsafe { ExitProcess(0xC000_0409) }
}

// ---- assertions -----------------------------------------------------------

/// What `assert` calls when its condition is false: the message the
/// Microsoft runtime prints, to standard error, and `abort`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _assert(message: *const u8, file: *const u8, line: u32) -> ! {
    unsafe {
        let err = standard_streams().add(2);
        let or_unknown = |s: *const u8| if s.is_null() { b"?\0".as_ptr() } else { s };
        fputs(b"Assertion failed: \0".as_ptr(), err);
        fputs(or_unknown(message), err);
        fputs(b", file \0".as_ptr(), err);
        fputs(or_unknown(file), err);
        fputs(b", line \0".as_ptr(), err);
        let mut digits_buf = [0u8; 24];
        let n = digits(line as u64, 10, false, &mut digits_buf);
        for &d in &digits_buf[..n] {
            file_write_byte(err, d);
        }
        file_write_byte(err, b'\n');
        abort()
    }
}

/// The wide form, which MinGW's `assert` uses when built for Unicode.
/// The strings are narrowed for printing - ASCII through, anything else
/// as '?', the console having nothing better to show for it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wassert(message: *const u16, file: *const u16, line: u32) -> ! {
    unsafe {
        let mut m = [0u8; 256];
        let mut f = [0u8; 256];
        for (wide, into) in [(message, &mut m), (file, &mut f)] {
            if wide.is_null() {
                into[0] = b'?';
                continue;
            }
            let n = wcslen(wide).min(into.len() - 1);
            for i in 0..n {
                let c = *wide.add(i);
                into[i] = if c < 0x80 { c as u8 } else { b'?' };
            }
        }
        _assert(m.as_ptr(), f.as_ptr(), line)
    }
}

// ---- setjmp, the UCRT's name ----------------------------------------------

/// What MinGW's `setjmp` macro expands to when built against the UCRT:
/// `__intrinsic_setjmp(buffer, frame)`. The frame argument is what the
/// real runtime would unwind to on `longjmp`; this `longjmp` does not
/// unwind, so it is ignored and the call is `_setjmp` exactly - a jump,
/// so the return address `_setjmp` saves is this function's caller's.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn __intrinsic_setjmp(_buffer: *mut c_void, _frame: *mut c_void) -> i32 {
    core::arch::naked_asm!("jmp {}", sym _setjmp)
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn __intrinsic_setjmpex(_buffer: *mut c_void, _frame: *mut c_void) -> i32 {
    core::arch::naked_asm!("jmp {}", sym _setjmp)
}
