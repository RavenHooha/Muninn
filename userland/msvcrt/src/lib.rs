//! `msvcrt.dll`, as much of it as anything here asks for.
//!
//! A real PE library, loaded by the loader rather than built into the
//! kernel. That is the point of doing it this way: `kernel32` is a flat
//! image the kernel maps itself and resolves by a table it writes, which
//! works and does not scale - every function in it is one more entry in
//! a list the kernel carries. This one is found on a volume, placed,
//! relocated and bound like anything else, which means the next library
//! after it costs nothing new.
//!
//! The split inside is worth knowing before reading it. Most of a C
//! runtime is pure computation with no opinion about the machine - the
//! string functions, the memory functions, the character tests, the
//! conversions, sorting and searching. Those are written here outright
//! and are correct or not on their own terms. The rest is a thin layer
//! over `kernel32`, which is to say over this kernel's system calls, and
//! each of those says what it does and does not do.
//!
//! `no_std`, and it defines its own `memcpy` and friends - a library
//! that imported those from a C runtime in order to *be* the C runtime
//! would be asking the loader to resolve it against itself.

#![no_std]
#![allow(non_snake_case)]
// Variadic functions have to be *defined* here, not only called, and
// `printf` cannot be written any other way. On x86-64 Windows a
// `va_list` is a plain pointer into the argument home area, which is why
// the reader below is eight bytes at a time and works for integers,
// pointers and doubles alike - a variadic double is passed in both the
// vector register and the integer slot.
#![feature(c_variadic)]

use core::ffi::c_void;

// The Universal CRT's additions, in a file of their own - see its top.
mod ucrt;

/// A symbol the Microsoft linker demands as soon as a translation unit
/// mentions a float, and whose value nothing ever reads. It exists so
/// the linker can tell that floating point is in use and pull in the
/// runtime's float support - which here is this file. Without it the
/// link fails with one unresolved symbol and no hint as to why.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

// ---- what the compiler itself needs ---------------------------------
//
// These are also exports: a program asking msvcrt for `memcpy` gets the
// same code the compiler calls. Writing them once is both.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            *dst.add(i) = *src.add(i);
            i += 1;
        }
    }
    dst
}

/// Overlap-safe, which `memcpy` is not required to be and which a
/// program will rely on anyway. Copying backwards when the destination
/// is inside the source is the whole of the difference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        if (dst as usize) < (src as usize) || dst as usize >= src as usize + n {
            return memcpy(dst, src, n);
        }
        let mut i = n;
        while i > 0 {
            i -= 1;
            *dst.add(i) = *src.add(i);
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let b = value as u8;
        let mut i = 0;
        while i < n {
            *dst.add(i) = b;
            i += 1;
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe {
        let mut i = 0;
        while i < n {
            let (x, y) = (*a.add(i), *b.add(i));
            if x != y {
                // The sign is what is specified, not the magnitude, but
                // programs compare against zero and sort on the sign, so
                // the difference is the honest answer.
                return x as i32 - y as i32;
            }
            i += 1;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memchr(at: *const u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let b = value as u8;
        let mut i = 0;
        while i < n {
            if *at.add(i) == b {
                return at.add(i) as *mut u8;
            }
            i += 1;
        }
    }
    core::ptr::null_mut()
}

// ---- strings ---------------------------------------------------------

/// How long a NUL-terminated string is.
///
/// Read with `read_volatile`, and that is not caution - it is the
/// difference between this working and not. An ordinary `*s.add(n)` in a
/// loop with no bound gives the compiler a pointer offset it may assume
/// stays inside one allocation; from that it can conclude the loop is
/// unreachable, and LLVM did: `strlen` compiled to a single `ud2` and the
/// linker's identical-folding then merged it with `strstr`, which had
/// gone the same way. A program calling `strlen` jumped into a function
/// reported as `strstr` and died on an invalid opcode with no connection
/// to either.
///
/// A volatile read is a side effect, so the loop has to happen.
unsafe fn len(s: *const u8) -> usize {
    unsafe {
        let mut n = 0;
        while s.add(n).read_volatile() != 0 {
            n += 1;
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const u8) -> usize {
    unsafe { len(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcpy(dst: *mut u8, src: *const u8) -> *mut u8 {
    unsafe {
        let n = len(src);
        memcpy(dst, src, n + 1);
    }
    dst
}

/// The one everybody gets wrong, so it is worth stating: this does not
/// terminate the destination when the source is longer than `n`, and it
/// pads with zeros when the source is shorter. Both are specified and
/// both surprise people. Behaving as specified is the job.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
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
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcat(dst: *mut u8, src: *const u8) -> *mut u8 {
    unsafe {
        let at = len(dst);
        strcpy(dst.add(at), src);
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    unsafe {
        let mut i = 0;
        loop {
            let (x, y) = (*a.add(i), *b.add(i));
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe {
        let mut i = 0;
        while i < n {
            let (x, y) = (*a.add(i), *b.add(i));
            if x != y {
                return x as i32 - y as i32;
            }
            if x == 0 {
                return 0;
            }
            i += 1;
        }
    }
    0
}

fn lower(c: u8) -> u8 {
    if c.is_ascii_uppercase() { c + 32 } else { c }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
    unsafe {
        let mut i = 0;
        loop {
            let (x, y) = (lower(*a.add(i)), lower(*b.add(i)));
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe {
        let mut i = 0;
        while i < n {
            let (x, y) = (lower(*a.add(i)), lower(*b.add(i)));
            if x != y {
                return x as i32 - y as i32;
            }
            if x == 0 {
                return 0;
            }
            i += 1;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strchr(s: *const u8, c: i32) -> *mut u8 {
    unsafe {
        let want = c as u8;
        let mut i = 0;
        loop {
            let got = *s.add(i);
            if got == want {
                return s.add(i) as *mut u8;
            }
            if got == 0 {
                // Searching for the terminator finds it, which is
                // specified and is how a program finds the end.
                return core::ptr::null_mut();
            }
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strrchr(s: *const u8, c: i32) -> *mut u8 {
    unsafe {
        let want = c as u8;
        let mut found = core::ptr::null_mut();
        let mut i = 0;
        loop {
            let got = *s.add(i);
            if got == want {
                found = s.add(i) as *mut u8;
            }
            if got == 0 {
                return found;
            }
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strstr(haystack: *const u8, needle: *const u8) -> *mut u8 {
    unsafe {
        let n = len(needle);
        if n == 0 {
            return haystack as *mut u8;
        }
        let h = len(haystack);
        if n > h {
            return core::ptr::null_mut();
        }
        for i in 0..=(h - n) {
            if memcmp(haystack.add(i), needle, n) == 0 {
                return haystack.add(i) as *mut u8;
            }
        }
        core::ptr::null_mut()
    }
}

unsafe fn in_set(c: u8, set: *const u8) -> bool {
    unsafe {
        let mut i = 0;
        while *set.add(i) != 0 {
            if *set.add(i) == c {
                return true;
            }
            i += 1;
        }
        false
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strspn(s: *const u8, set: *const u8) -> usize {
    unsafe {
        let mut i = 0;
        while *s.add(i) != 0 && in_set(*s.add(i), set) {
            i += 1;
        }
        i
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcspn(s: *const u8, set: *const u8) -> usize {
    unsafe {
        let mut i = 0;
        while *s.add(i) != 0 && !in_set(*s.add(i), set) {
            i += 1;
        }
        i
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strpbrk(s: *const u8, set: *const u8) -> *mut u8 {
    unsafe {
        let at = strcspn(s, set);
        if *s.add(at) == 0 {
            core::ptr::null_mut()
        } else {
            s.add(at) as *mut u8
        }
    }
}

/// Keeps its place between calls in a static, which is what the
/// interface specifies and why it cannot be used from two threads. Said
/// here rather than discovered later.
static mut STRTOK_AT: *mut u8 = core::ptr::null_mut();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtok(s: *mut u8, set: *const u8) -> *mut u8 {
    unsafe {
        let mut at = if s.is_null() { STRTOK_AT } else { s };
        if at.is_null() {
            return core::ptr::null_mut();
        }
        at = at.add(strspn(at, set));
        if *at == 0 {
            STRTOK_AT = core::ptr::null_mut();
            return core::ptr::null_mut();
        }
        let end = at.add(strcspn(at, set));
        if *end == 0 {
            STRTOK_AT = core::ptr::null_mut();
        } else {
            *end = 0;
            STRTOK_AT = end.add(1);
        }
        at
    }
}

// ---- wide strings, as far as anything asks ---------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcslen(s: *const u16) -> usize {
    unsafe {
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscpy(dst: *mut u16, src: *const u16) -> *mut u16 {
    unsafe {
        let n = wcslen(src);
        for i in 0..=n {
            *dst.add(i) = *src.add(i);
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    unsafe {
        for i in 0..n {
            let (x, y) = (*a.add(i), *b.add(i));
            if x != y {
                return x as i32 - y as i32;
            }
            if x == 0 {
                return 0;
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsnicmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    unsafe {
        for i in 0..n {
            let x = *a.add(i);
            let y = *b.add(i);
            let (x, y) = (
                if x < 128 { lower(x as u8) as u16 } else { x },
                if y < 128 { lower(y as u8) as u16 } else { y },
            );
            if x != y {
                return x as i32 - y as i32;
            }
            if x == 0 {
                return 0;
            }
        }
    }
    0
}

// ---- character tests -------------------------------------------------
//
// ASCII only, deliberately. A locale-aware version would need a locale,
// and this kernel's font has 128 glyphs - claiming to classify anything
// above that would be claiming to know something nothing here knows.

macro_rules! classify {
    ($name:ident, $test:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(c: i32) -> i32 {
            if !(0..=255).contains(&c) {
                return 0;
            }
            let b = c as u8;
            if $test(b) { 1 } else { 0 }
        }
    };
}

classify!(isalnum, |b: u8| b.is_ascii_alphanumeric());
classify!(isalpha, |b: u8| b.is_ascii_alphabetic());
classify!(iscntrl, |b: u8| b.is_ascii_control());
classify!(isdigit, |b: u8| b.is_ascii_digit());
classify!(isgraph, |b: u8| b.is_ascii_graphic());
classify!(islower, |b: u8| b.is_ascii_lowercase());
classify!(isprint, |b: u8| b.is_ascii_graphic() || b == b' ');
classify!(ispunct, |b: u8| b.is_ascii_punctuation());
classify!(isspace, |b: u8| b.is_ascii_whitespace() || b == 0x0b);
classify!(isupper, |b: u8| b.is_ascii_uppercase());
classify!(isxdigit, |b: u8| b.is_ascii_hexdigit());

#[unsafe(no_mangle)]
pub extern "C" fn tolower(c: i32) -> i32 {
    if (65..=90).contains(&c) { c + 32 } else { c }
}

#[unsafe(no_mangle)]
pub extern "C" fn toupper(c: i32) -> i32 {
    if (97..=122).contains(&c) { c - 32 } else { c }
}

// ---- numbers ---------------------------------------------------------

/// Shared by every `strto*`: skips space, takes a sign, works out the
/// base, and accumulates. Written once because four functions differ
/// only in what they do with the result.
unsafe fn parse(s: *const u8, end: *mut *mut u8, base: i32) -> (bool, u64, usize) {
    unsafe {
        let (negative, value, used, _) = parse_full(s, end, base);
        (negative, value, used)
    }
}

/// `parse`, and whether the digits overflowed sixty-four bits. The
/// value is the wrapped one either way; `strtoll` and `strtoull` are
/// the callers that saturate and set `ERANGE`, as the standard has them
/// do, and they need to know.
unsafe fn parse_full(s: *const u8, end: *mut *mut u8, mut base: i32) -> (bool, u64, usize, bool) {
    unsafe {
        let mut overflowed = false;
        let mut i = 0usize;
        while isspace(*s.add(i) as i32) != 0 {
            i += 1;
        }
        let negative = match *s.add(i) {
            b'-' => {
                i += 1;
                true
            }
            b'+' => {
                i += 1;
                false
            }
            _ => false,
        };
        // 0x means sixteen, a leading zero means eight, and base zero
        // means "work it out" - all three are specified and a program
        // parsing a mode string depends on the octal one.
        if (base == 0 || base == 16)
            && *s.add(i) == b'0'
            && (*s.add(i + 1) | 32) == b'x'
            && (*s.add(i + 2) as char).is_ascii_hexdigit()
        {
            i += 2;
            base = 16;
        } else if base == 0 && *s.add(i) == b'0' {
            base = 8;
        } else if base == 0 {
            base = 10;
        }

        let mut value = 0u64;
        let mut any = false;
        loop {
            let c = *s.add(i);
            let digit = match c {
                b'0'..=b'9' => (c - b'0') as i32,
                b'a'..=b'z' => (c - b'a') as i32 + 10,
                b'A'..=b'Z' => (c - b'A') as i32 + 10,
                _ => break,
            };
            if digit >= base {
                break;
            }
            match value.checked_mul(base as u64).and_then(|v| v.checked_add(digit as u64)) {
                Some(v) => value = v,
                None => {
                    overflowed = true;
                    value = value.wrapping_mul(base as u64).wrapping_add(digit as u64);
                }
            }
            any = true;
            i += 1;
        }
        if !end.is_null() {
            // On failure this points at the start, not at where it
            // stopped - which is how a caller tells "no digits" from
            // "the value was zero".
            *end = if any { s.add(i) as *mut u8 } else { s as *mut u8 };
        }
        (negative, value, if any { i } else { 0 }, overflowed)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtol(s: *const u8, end: *mut *mut u8, base: i32) -> i64 {
    unsafe {
        let (negative, value, _) = parse(s, end, base);
        if negative { -(value as i64) } else { value as i64 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoul(s: *const u8, end: *mut *mut u8, base: i32) -> u64 {
    unsafe {
        let (negative, value, _) = parse(s, end, base);
        if negative { (value as i64).wrapping_neg() as u64 } else { value }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strtoi64(s: *const u8, end: *mut *mut u8, base: i32) -> i64 {
    unsafe { strtol(s, end, base) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strtoui64(s: *const u8, end: *mut *mut u8, base: i32) -> u64 {
    unsafe { strtoul(s, end, base) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoi(s: *const u8) -> i32 {
    unsafe { strtol(s, core::ptr::null_mut(), 10) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn atol(s: *const u8) -> i64 {
    unsafe { strtol(s, core::ptr::null_mut(), 10) }
}

/// Enough of a float parser for the one thing that asks: digits, a
/// point, more digits, and an exponent. Not correctly rounded, and said
/// so - a program doing numerical work should know it is getting the
/// nearest double to a decimal computed by multiplication rather than by
/// the careful algorithm.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atof(s: *const u8) -> f64 {
    unsafe { parse_double(s).0 }
}

/// `strtod`: the same parse, plus where it stopped. A caller that needs
/// to know whether anything was there at all compares the end against
/// the start, which `atof` makes impossible and which is the only
/// difference between the two.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtod(s: *const u8, end: *mut *const u8) -> f64 {
    unsafe {
        let (value, consumed) = parse_double(s);
        if !end.is_null() {
            *end = s.add(consumed);
        }
        value
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtof(s: *const u8, end: *mut *const u8) -> f32 {
    unsafe { strtod(s, end) as f32 }
}

/// Returns the value and how many bytes it came from - zero if the text
/// was not a number, which is how `strtod` reports failure.
unsafe fn parse_double(s: *const u8) -> (f64, usize) {
    unsafe {
        let mut i = 0usize;
        while isspace(*s.add(i) as i32) != 0 {
            i += 1;
        }
        let negative = match *s.add(i) {
            b'-' => { i += 1; true }
            b'+' => { i += 1; false }
            _ => false,
        };
        let mut whole = 0f64;
        let mut digits = 0usize;
        while (*s.add(i)).is_ascii_digit() {
            whole = whole * 10.0 + (*s.add(i) - b'0') as f64;
            digits += 1;
            i += 1;
        }
        if *s.add(i) == b'.' {
            i += 1;
            let mut scale = 0.1f64;
            while (*s.add(i)).is_ascii_digit() {
                whole += (*s.add(i) - b'0') as f64 * scale;
                scale *= 0.1;
                digits += 1;
                i += 1;
            }
        }
        if (*s.add(i) | 32) == b'e' {
            i += 1;
            let mut exp_negative = false;
            match *s.add(i) {
                b'-' => { i += 1; exp_negative = true; }
                b'+' => { i += 1; }
                _ => {}
            }
            let mut exp = 0i32;
            while (*s.add(i)).is_ascii_digit() {
                exp = exp * 10 + (*s.add(i) - b'0') as i32;
                i += 1;
            }
            let mut factor = 1f64;
            for _ in 0..exp {
                factor *= 10.0;
            }
            if exp_negative { whole /= factor } else { whole *= factor }
        }
        // Nothing numeric was read if the only bytes consumed were
        // whitespace and a sign. Reported as zero consumed, so a caller
        // can tell "the number was 0" from "there was no number".
        if digits == 0 {
            return (0.0, 0);
        }
        (if negative { -whole } else { whole }, i)
    }
}

/// `ldexp`, by repeated multiplication rather than by assembling an
/// exponent field. Slower and obviously correct; the fast version is a
/// bit-twiddle that is wrong for subnormals in ways that are hard to see.
#[unsafe(no_mangle)]
pub extern "C" fn ldexp(value: f64, exponent: i32) -> f64 {
    let mut out = value;
    if exponent >= 0 {
        for _ in 0..exponent {
            out *= 2.0;
        }
    } else {
        for _ in 0..-exponent {
            out /= 2.0;
        }
    }
    out
}

/// The same generator everybody's C library had: a 32-bit linear
/// congruential one, returning the middle bits. Not good randomness and
/// not claimed to be - a program that needs real entropy should ask the
/// system, and on this one that is `getrandom` saying so.
static mut SEED: u32 = 1;

#[unsafe(no_mangle)]
pub extern "C" fn srand(seed: u32) {
    unsafe { SEED = seed };
}

#[unsafe(no_mangle)]
pub extern "C" fn rand() -> i32 {
    unsafe {
        SEED = SEED.wrapping_mul(214013).wrapping_add(2531011);
        ((SEED >> 16) & 0x7FFF) as i32
    }
}

// ---- sorting and searching -------------------------------------------

type Compare = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;

/// Insertion sort, not quicksort, and the name is a lie this library
/// inherits rather than tells. For the sizes anything here sorts - a
/// directory listing, an argument list - it is faster than the recursion
/// it replaces and it needs no stack. A program sorting a million
/// elements would notice; nothing here does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn qsort(
    base: *mut c_void,
    count: usize,
    size: usize,
    compare: Compare,
) {
    unsafe {
        if count < 2 || size == 0 {
            return;
        }
        let at = base as *mut u8;
        for i in 1..count {
            let mut j = i;
            while j > 0 {
                let a = at.add((j - 1) * size);
                let b = at.add(j * size);
                if compare(a as *const c_void, b as *const c_void) <= 0 {
                    break;
                }
                // Swapped a byte at a time rather than through a
                // temporary buffer, because there is nowhere to put one
                // without knowing the size at compile time.
                for k in 0..size {
                    let x = *a.add(k);
                    *a.add(k) = *b.add(k);
                    *b.add(k) = x;
                }
                j -= 1;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bsearch(
    key: *const c_void,
    base: *const c_void,
    count: usize,
    size: usize,
    compare: Compare,
) -> *mut c_void {
    unsafe {
        let at = base as *const u8;
        let (mut low, mut high) = (0usize, count);
        while low < high {
            let mid = low + (high - low) / 2;
            let item = at.add(mid * size);
            let order = compare(key, item as *const c_void);
            if order == 0 {
                return item as *mut c_void;
            }
            if order < 0 {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        core::ptr::null_mut()
    }
}

// ---- the C++ runtime's share of this library --------------------------
//
// What a C++ program needs beyond the compiler's own code, measured from
// one rather than guessed at: a program using `std::string`,
// `std::vector`, `std::sort` and `std::out_of_range` imports exactly
// `_Xout_of_range` and `_Xlength_error` from MSVCP140, a handful of
// things from VCRUNTIME140, and `operator new` and `operator delete`.
// Most of the standard library is templates and compiles into the
// program; almost nothing is called.
//
// The throwers are the real work. Throwing a `std::out_of_range` means
// building its type tables here, by hand, so that a `catch (const
// std::out_of_range &)` - or a `catch (const std::exception &)` - in the
// program still matches. A catch matches on the mangled type name the
// compiler wrote down, so the names here have to be exactly the ones it
// writes, and the chain of base classes has to be listed or catching an
// `out_of_range` as an `exception` quietly fails.

/// `std::search` for single bytes, which the standard library calls for
/// `string::find` of more than one character.
///
/// The real one in `vcruntime140` is vectorised, which is what the name
/// says and is why it is a call rather than inline code. This one is the
/// plain version: the same answer, and the answer is what matters.
/// Returns where the second range begins inside the first, or the end of
/// the first if it is not there - which is the convention `std::search`
/// has and not the null that `strstr` would give.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_search_1(
    first: *const u8,
    last: *const u8,
    needle: *const u8,
    count: usize,
) -> *const u8 {
    unsafe {
        if count == 0 {
            return first;
        }
        let span = last as usize - first as usize;
        if count > span {
            return last;
        }
        for at in 0..=(span - count) {
            let mut i = 0usize;
            while i < count && *first.add(at + i) == *needle.add(i) {
                i += 1;
            }
            if i == count {
                return first.add(at);
            }
        }
        last
    }
}

/// Where this library was loaded, which its tables are offsets from.
static MODULE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// `std::exception` as this compiler lays it out, read out of
/// `vcruntime_exception.h` rather than remembered: a vftable pointer,
/// then `__std_exception_data`, which is the message and whether it was
/// allocated. Every one of these classes derives from it and adds
/// nothing, so they are all this shape.
#[repr(C)]
struct StdException {
    vftable: u64,
    what: *const u8,
    /// `bool _DoFree`, padded. Always false here: the strings handed to
    /// these functions are literals in the caller's image, so there is
    /// nothing to copy and nothing to free - which also means a throw
    /// does not have to allocate, and cannot fail while failing.
    do_free: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Descriptor {
    vftable: u64,
    spare: u64,
    name: [u8; 40],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Catchable {
    properties: u32,
    disp_type: u32,
    mdisp: i32,
    pdisp: i32,
    vdisp: i32,
    size: u32,
    copy: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Chain {
    count: u32,
    types: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Info {
    attributes: u32,
    unwind: u32,
    forward: u32,
    array: u32,
}

/// The classes that can be thrown from here, each with the class it
/// derives from. Order matters only in that a parent must come before
/// its children, so the chain can be followed by index.
const NAMES: [&[u8]; 11] = [
    b".?AVexception@std@@\0",
    b".?AVbad_alloc@std@@\0",
    b".?AVlogic_error@std@@\0",
    b".?AVout_of_range@std@@\0",
    b".?AVlength_error@std@@\0",
    b".?AVinvalid_argument@std@@\0",
    b".?AVdomain_error@std@@\0",
    b".?AVruntime_error@std@@\0",
    b".?AVoverflow_error@std@@\0",
    b".?AVunderflow_error@std@@\0",
    b".?AVrange_error@std@@\0",
];
const PARENT: [i32; 11] = [-1, 0, 0, 2, 2, 2, 2, 0, 7, 7, 7];

const EXCEPTION: usize = 0;
const BAD_ALLOC: usize = 1;
const OUT_OF_RANGE: usize = 3;
const LENGTH_ERROR: usize = 4;
const INVALID_ARGUMENT: usize = 5;
const RUNTIME_ERROR: usize = 7;
const OVERFLOW_ERROR: usize = 8;

#[repr(C)]
struct Tables {
    ready: bool,
    vftable: [u64; 2],
    desc: [Descriptor; 11],
    catchable: [Catchable; 11],
    chain: [Chain; 11],
    info: [Info; 11],
}

static mut TABLES: Tables = Tables {
    ready: false,
    vftable: [0; 2],
    desc: [Descriptor { vftable: 0, spare: 0, name: [0; 40] }; 11],
    catchable: [Catchable {
        properties: 0, disp_type: 0, mdisp: 0, pdisp: -1, vdisp: 0, size: 24, copy: 0,
    }; 11],
    chain: [Chain { count: 0, types: [0; 4] }; 11],
    info: [Info { attributes: 0, unwind: 0, forward: 0, array: 0 }; 11],
};

/// Fills in the offsets, once.
///
/// They cannot be written at compile time: every field that points at
/// another is an offset from the image base, and where this library gets
/// loaded is not known until it is. Filling them in from the real
/// addresses is the only way to get them right, and it is why none of
/// this is `const`.
unsafe fn tables() -> *mut Tables {
    unsafe {
        let t = &raw mut TABLES;
        if (*t).ready {
            return t;
        }
        let base = match MODULE.load(core::sync::atomic::Ordering::Relaxed) {
            0 => {
                // The address of something certainly in this image. A
                // library cannot rely on its own `DllMain` having run,
                // so this is asked rather than remembered.
                let found = muninn_module(exception_what as usize as u64);
                MODULE.store(found, core::sync::atomic::Ordering::Relaxed);
                found
            }
            known => known,
        };
        if base == 0 {
            return core::ptr::null_mut();
        }
        let rva = |p: u64| (p - base) as u32;

        (*t).vftable[0] = exception_delete as usize as u64;
        (*t).vftable[1] = exception_what as usize as u64;

        for i in 0..NAMES.len() {
            let d = &raw mut (*t).desc[i];
            let n = NAMES[i].len().min(40);
            core::ptr::copy_nonoverlapping(NAMES[i].as_ptr(), (*d).name.as_mut_ptr(), n);
            let c = &raw mut (*t).catchable[i];
            (*c).disp_type = rva(d as u64);
            (*c).size = core::mem::size_of::<StdException>() as u32;
        }
        for i in 0..NAMES.len() {
            let mut count = 0usize;
            let mut at = i as i32;
            // Itself first, then what it derives from, which is the order
            // a catch is matched in and the order the compiler writes.
            while at >= 0 && count < 4 {
                (*t).chain[i].types[count] = rva(&raw const (*t).catchable[at as usize] as u64);
                count += 1;
                at = PARENT[at as usize];
            }
            (*t).chain[i].count = count as u32;
            (*t).info[i].array = rva(&raw const (*t).chain[i] as u64);
        }
        (*t).ready = true;
        t
    }
}

/// `std::exception::what()`, which is what a program calls on what it
/// caught. Virtual, so it reaches this through the vftable above.
unsafe extern "win64" fn exception_what(this: u64) -> *const u8 {
    unsafe {
        let object = this as *const StdException;
        let what = (*object).what;
        if what.is_null() {
            b"Unknown exception\0".as_ptr()
        } else {
            what
        }
    }
}

/// The destructor in the vftable: destroy, and free if asked to.
///
/// `flags & 1` means the caller wants the memory released as well, which
/// is what `delete` sets. The vector form - `flags & 2` - is not handled
/// because nothing arrays these.
unsafe extern "win64" fn exception_delete(this: u64, flags: u32) -> u64 {
    unsafe {
        __std_exception_destroy((this + 8) as *mut ExceptionData);
        if flags & 1 != 0 {
            free(this as *mut c_void);
        }
        this
    }
}

/// Builds one and throws it.
///
/// The object sits in this function's frame, which is above every frame
/// the dispatch and the catch block run in - so it is still there while
/// the catch reads it, which is what a `catch` by reference requires.
unsafe fn throw_std(class: usize, what: *const u8) -> ! {
    unsafe {
        let t = tables();
        if t.is_null() {
            // Nowhere to throw from. Ending is the only honest answer -
            // a throw with tables that do not describe it would be
            // caught as the wrong type or not at all.
            abort();
        }
        let mut object = StdException {
            vftable: &raw const (*t).vftable as *const _ as u64,
            what,
            do_free: 0,
        };
        _CxxThrowException(
            &raw mut object as *mut _ as u64,
            &raw const (*t).info[class] as *const _ as u64,
        );
        abort()
    }
}

#[repr(C)]
struct ExceptionData {
    what: *const u8,
    do_free: bool,
}

/// Copies the message of an exception being copied.
///
/// Both of these are what the inline constructors and destructor in
/// `vcruntime_exception.h` call, so a program that constructs a
/// `std::exception` of its own reaches them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_exception_copy(from: *const ExceptionData, to: *mut ExceptionData) {
    unsafe {
        if from.is_null() || to.is_null() {
            return;
        }
        (*to).what = core::ptr::null();
        (*to).do_free = false;
        let what = (*from).what;
        if what.is_null() {
            return;
        }
        if !(*from).do_free {
            // Not owned, so the copy need not own it either: both point
            // at the same literal.
            (*to).what = what;
            return;
        }
        let n = strlen(what) as usize;
        let room = malloc(n + 1) as *mut u8;
        if room.is_null() {
            return;
        }
        core::ptr::copy_nonoverlapping(what, room, n);
        *room.add(n) = 0;
        (*to).what = room;
        (*to).do_free = true;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_exception_destroy(data: *mut ExceptionData) {
    unsafe {
        if data.is_null() {
            return;
        }
        if (*data).do_free && !(*data).what.is_null() {
            free((*data).what as *mut c_void);
        }
        (*data).what = core::ptr::null();
        (*data).do_free = false;
    }
}

// The deleting destructors a program's own vftable for these classes
// refers to. The classes are inline in the headers, so the program
// compiles its own copy of the vftable and imports these - which means
// they have to exist here even for a program that never throws.
#[unsafe(export_name = "??_Eexception@std@@UEAAPEAXI@Z")]
pub unsafe extern "win64" fn exception_vector_delete(this: u64, flags: u32) -> u64 {
    unsafe { exception_delete(this, flags) }
}

#[unsafe(export_name = "??_Ebad_alloc@std@@UEAAPEAXI@Z")]
pub unsafe extern "win64" fn bad_alloc_vector_delete(this: u64, flags: u32) -> u64 {
    unsafe { exception_delete(this, flags) }
}

#[unsafe(export_name = "??_Ebad_array_new_length@std@@UEAAPEAXI@Z")]
pub unsafe extern "win64" fn bad_array_new_length_vector_delete(this: u64, flags: u32) -> u64 {
    unsafe { exception_delete(this, flags) }
}

// The throwers. Each is what the standard library calls instead of
// writing `throw` at every call site, which is why there are so few
// imports from it.
#[unsafe(export_name = "?_Xout_of_range@std@@YAXPEBD@Z")]
pub unsafe extern "win64" fn x_out_of_range(what: *const u8) -> ! {
    unsafe { throw_std(OUT_OF_RANGE, what) }
}

#[unsafe(export_name = "?_Xlength_error@std@@YAXPEBD@Z")]
pub unsafe extern "win64" fn x_length_error(what: *const u8) -> ! {
    unsafe { throw_std(LENGTH_ERROR, what) }
}

#[unsafe(export_name = "?_Xinvalid_argument@std@@YAXPEBD@Z")]
pub unsafe extern "win64" fn x_invalid_argument(what: *const u8) -> ! {
    unsafe { throw_std(INVALID_ARGUMENT, what) }
}

#[unsafe(export_name = "?_Xruntime_error@std@@YAXPEBD@Z")]
pub unsafe extern "win64" fn x_runtime_error(what: *const u8) -> ! {
    unsafe { throw_std(RUNTIME_ERROR, what) }
}

#[unsafe(export_name = "?_Xoverflow_error@std@@YAXPEBD@Z")]
pub unsafe extern "win64" fn x_overflow_error(what: *const u8) -> ! {
    unsafe { throw_std(OVERFLOW_ERROR, what) }
}

#[unsafe(export_name = "?_Xbad_alloc@std@@YAXXZ")]
pub unsafe extern "win64" fn x_bad_alloc() -> ! {
    unsafe { throw_std(BAD_ALLOC, b"bad allocation\0".as_ptr()) }
}

/// What `new` does when the heap says no: call the handler if one was
/// installed, and throw if it was not.
static NEW_HANDLER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static NEW_MODE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _callnewh(bytes: usize) -> i32 {
    unsafe {
        let handler = NEW_HANDLER.load(core::sync::atomic::Ordering::Relaxed);
        if handler == 0 {
            return 0;
        }
        let f: extern "C" fn(usize) -> i32 = core::mem::transmute(handler);
        f(bytes)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _set_new_mode(mode: i32) -> i32 {
    NEW_MODE.swap(mode as u64, core::sync::atomic::Ordering::Relaxed) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn _set_new_handler(handler: u64) -> u64 {
    NEW_HANDLER.swap(handler, core::sync::atomic::Ordering::Relaxed)
}

/// `operator new(size_t)`.
///
/// Loops while the installed handler says it freed something, which is
/// what the standard requires of it, and throws `std::bad_alloc` when
/// there is no handler left to ask.
#[unsafe(export_name = "??2@YAPEAX_K@Z")]
pub unsafe extern "C" fn operator_new(bytes: usize) -> *mut c_void {
    unsafe {
        loop {
            // Zero bytes must still give a distinct address, which is
            // what makes two empty allocations different objects.
            let got = malloc(bytes.max(1));
            if !got.is_null() {
                return got;
            }
            if _callnewh(bytes) == 0 {
                x_bad_alloc()
            }
        }
    }
}

#[unsafe(export_name = "??_U@YAPEAX_K@Z")]
pub unsafe extern "C" fn operator_new_array(bytes: usize) -> *mut c_void {
    unsafe { operator_new(bytes) }
}

#[unsafe(export_name = "??3@YAXPEAX@Z")]
pub unsafe extern "C" fn operator_delete(mem: *mut c_void) {
    unsafe { free(mem) }
}

#[unsafe(export_name = "??3@YAXPEAX_K@Z")]
pub unsafe extern "C" fn operator_delete_sized(mem: *mut c_void, _bytes: usize) {
    unsafe { free(mem) }
}

#[unsafe(export_name = "??_V@YAXPEAX@Z")]
pub unsafe extern "C" fn operator_delete_array(mem: *mut c_void) {
    unsafe { free(mem) }
}

#[unsafe(export_name = "??_V@YAXPEAX_K@Z")]
pub unsafe extern "C" fn operator_delete_array_sized(mem: *mut c_void, _bytes: usize) {
    unsafe { free(mem) }
}

// ---- std::mutex, std::condition_variable and std::thread --------------
//
// The standard library does not call Win32 for these. It calls `_Mtx_*`,
// `_Cnd_*` and `_Thrd_*`, which are the C11 threads interface, and the
// real runtime implements them over SRW locks. They are what a program
// using `std::mutex`, `std::thread` or `std::call_once` imports - about
// a dozen names, measured from one.
//
// The layouts are not free choices. `std::mutex`'s constructor is
// `constexpr` and writes the structure's fields itself - `_Thread_id` to
// -1, `_Type` to the flags, `_Count` to zero - so the offsets here have
// to be the ones in `__msvc_threads_core.hpp` exactly, and the storage
// has to be the size the header reserves or the object next to it gets
// overwritten.
//
// Built on `WaitOnAddress`, which is the futex these want: compare a
// word, wait while it is unchanged. The classic three-state lock - free,
// held, held-with-waiters - so an uncontended lock and unlock are a
// compare-exchange each and nothing more.

/// `_Mtx_internal_imp_t`: eighty bytes, and the fields the header writes
/// have to be where it writes them.
#[repr(C)]
struct MtxImp {
    /// `_Type`, the flags the constructor stored.
    kind: i32,
    pad: i32,
    /// `_Stl_critical_section::_Unused`, which was a vptr once.
    unused: u64,
    /// Where the real runtime keeps its SRW lock. The lock word here.
    lock: u64,
    rest: [u64; 6],
    /// `_Thread_id`: who holds it, or -1.
    owner: i32,
    /// `_Count`: how many times, for a recursive one.
    count: i32,
}

/// `_Cnd_internal_imp_t`: seventy-two bytes.
#[repr(C)]
struct CndImp {
    unused: u64,
    /// A generation counter. Waiters sleep on it and a signal moves it,
    /// which is all a condition variable has to promise: a wait that
    /// began before a signal does not miss it.
    seq: u64,
    rest: [u64; 7],
}

const FREE: i32 = -1;
const THRD_SUCCESS: i32 = 0;

unsafe fn word(at: *mut u64) -> &'static core::sync::atomic::AtomicU64 {
    unsafe { &*(at as *const core::sync::atomic::AtomicU64) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_init_in_situ(m: *mut MtxImp, kind: i32) {
    unsafe {
        if m.is_null() {
            return;
        }
        (*m).kind = kind;
        (*m).unused = 0;
        (*m).lock = 0;
        (*m).owner = FREE;
        (*m).count = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_destroy_in_situ(_m: *mut MtxImp) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_init(out: *mut *mut MtxImp, kind: i32) -> i32 {
    unsafe {
        let room = malloc(core::mem::size_of::<MtxImp>()) as *mut MtxImp;
        if room.is_null() {
            return 1;
        }
        _Mtx_init_in_situ(room, kind);
        *out = room;
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_destroy(m: *mut MtxImp) {
    unsafe { free(m as *mut c_void) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_lock(m: *mut MtxImp) -> i32 {
    unsafe {
        if m.is_null() {
            return 1;
        }
        let me = GetCurrentThreadId() as i32;
        // Already held by this thread. For a recursive mutex that is a
        // count; for a plain one the standard says undefined, and
        // counting is the kinder of the two things to do with it.
        if (*m).owner == me {
            (*m).count += 1;
            return THRD_SUCCESS;
        }
        let l = word(&raw mut (*m).lock);
        use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        if l.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            // Contended. Two means "held, and somebody is waiting" - so
            // the unlock knows it has to wake anybody.
            while l.swap(2, Acquire) != 0 {
                let mut want = 2u64;
                WaitOnAddress(
                    &raw mut (*m).lock as *mut c_void,
                    &raw mut want as *mut c_void,
                    8,
                    0xFFFF_FFFF,
                );
            }
        }
        let _ = Release;
        (*m).owner = me;
        (*m).count = 1;
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_trylock(m: *mut MtxImp) -> i32 {
    unsafe {
        if m.is_null() {
            return 1;
        }
        let me = GetCurrentThreadId() as i32;
        if (*m).owner == me {
            (*m).count += 1;
            return THRD_SUCCESS;
        }
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        let l = word(&raw mut (*m).lock);
        if l.compare_exchange(0, 1, Acquire, Relaxed).is_ok() {
            (*m).owner = me;
            (*m).count = 1;
            return THRD_SUCCESS;
        }
        // _Thrd_busy
        3
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_unlock(m: *mut MtxImp) -> i32 {
    unsafe {
        if m.is_null() {
            return 1;
        }
        (*m).count -= 1;
        if (*m).count > 0 {
            return THRD_SUCCESS;
        }
        (*m).owner = FREE;
        (*m).count = 0;
        use core::sync::atomic::Ordering::Release;
        let l = word(&raw mut (*m).lock);
        if l.swap(0, Release) == 2 {
            WakeByAddressSingle(&raw mut (*m).lock as *mut c_void);
        }
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Mtx_current_owns(m: *mut MtxImp) -> i32 {
    unsafe {
        if m.is_null() {
            return 0;
        }
        i32::from((*m).owner == GetCurrentThreadId() as i32 && (*m).count > 0)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_init_in_situ(c: *mut CndImp) {
    unsafe {
        if !c.is_null() {
            (*c).unused = 0;
            (*c).seq = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_destroy_in_situ(_c: *mut CndImp) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_init(out: *mut *mut CndImp) -> i32 {
    unsafe {
        let room = malloc(core::mem::size_of::<CndImp>()) as *mut CndImp;
        if room.is_null() {
            return 1;
        }
        _Cnd_init_in_situ(room);
        *out = room;
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_destroy(c: *mut CndImp) {
    unsafe { free(c as *mut c_void) }
}

/// Waits, having let go of the mutex, and takes it again on the way out.
///
/// The generation is read *before* unlocking. A signal that arrives in
/// the gap moves it, so the wait returns at once instead of sleeping
/// through the thing it was waiting for - which is the one bug a
/// condition variable exists to prevent and the reason the order of
/// these four lines is not a matter of taste.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_wait(c: *mut CndImp, m: *mut MtxImp) -> i32 {
    unsafe {
        if c.is_null() || m.is_null() {
            return 1;
        }
        let seen = word(&raw mut (*c).seq).load(core::sync::atomic::Ordering::Acquire);
        _Mtx_unlock(m);
        let mut want = seen;
        WaitOnAddress(
            &raw mut (*c).seq as *mut c_void,
            &raw mut want as *mut c_void,
            8,
            0xFFFF_FFFF,
        );
        _Mtx_lock(m);
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_timedwait(c: *mut CndImp, m: *mut MtxImp, _until: *const c_void) -> i32 {
    unsafe { _Cnd_wait(c, m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn _Cnd_timedwait_for_unchecked(
    c: *mut CndImp,
    m: *mut MtxImp,
    ms: u32,
) -> i32 {
    unsafe {
        if c.is_null() || m.is_null() {
            return 1;
        }
        let seen = word(&raw mut (*c).seq).load(core::sync::atomic::Ordering::Acquire);
        _Mtx_unlock(m);
        let mut want = seen;
        let changed = WaitOnAddress(
            &raw mut (*c).seq as *mut c_void,
            &raw mut want as *mut c_void,
            8,
            ms,
        );
        _Mtx_lock(m);
        // _Thrd_timedout where the wait ran out, which is what
        // `wait_for` reports as `cv_status::timeout`.
        if changed == 0 { 4 } else { THRD_SUCCESS }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_signal(c: *mut CndImp) -> i32 {
    unsafe {
        if c.is_null() {
            return 1;
        }
        word(&raw mut (*c).seq).fetch_add(1, core::sync::atomic::Ordering::Release);
        WakeByAddressSingle(&raw mut (*c).seq as *mut c_void);
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_broadcast(c: *mut CndImp) -> i32 {
    unsafe {
        if c.is_null() {
            return 1;
        }
        word(&raw mut (*c).seq).fetch_add(1, core::sync::atomic::Ordering::Release);
        WakeByAddressAll(&raw mut (*c).seq as *mut c_void);
        THRD_SUCCESS
    }
}

// `notify_all_at_thread_exit` is not supported, and these are what it
// would go through. Doing nothing is wrong for a program that uses it
// and right for every program that does not - and the standard library
// calls the last of these on the way out of every thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_register_at_thread_exit(
    _c: *mut CndImp, _m: *mut MtxImp, _done: *mut i32,
) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_unregister_at_thread_exit(_m: *mut MtxImp) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Cnd_do_broadcast_at_thread_exit() {}

/// `_Thrd_t`: a handle and an id, sixteen bytes - so it is passed by
/// pointer rather than in a register, which is why these take one.
#[repr(C)]
pub struct ThrdT {
    handle: *mut c_void,
    id: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Thrd_id() -> u32 {
    unsafe { GetCurrentThreadId() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Thrd_join(t: *const ThrdT, code: *mut i32) -> i32 {
    unsafe {
        if t.is_null() {
            return 1;
        }
        WaitForSingleObject((*t).handle, 0xFFFF_FFFF);
        if !code.is_null() {
            let mut status = 0u32;
            GetExitCodeThread((*t).handle, &raw mut status);
            *code = status as i32;
        }
        CloseHandle((*t).handle);
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Thrd_detach(t: *const ThrdT) -> i32 {
    unsafe {
        if t.is_null() {
            return 1;
        }
        CloseHandle((*t).handle);
        THRD_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Thrd_yield() {
    unsafe {
        SwitchToThread();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Thrd_hardware_concurrency() -> u32 {
    1
}

/// The C runtime's way of starting a thread, which is what
/// `std::thread` calls. Same thing as `CreateThread` here: the extra
/// that the real one does is per-thread C runtime state, and there is
/// none of that to set up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _beginthreadex(
    security: *mut c_void,
    stack: u32,
    start: *mut c_void,
    argument: *mut c_void,
    flags: u32,
    thread_id: *mut u32,
) -> usize {
    unsafe { CreateThread(security, stack as u64, start, argument, flags, thread_id) as usize }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _endthreadex(code: u32) {
    unsafe { ExitThread(code) }
}

/// What the standard library calls when a lock or a thread fails.
///
/// The real one throws a `std::system_error`, which would mean building
/// that class's tables - and `system_error` carries an `error_code`, so
/// it is not the same shape as the exceptions above. Stopping is honest
/// instead: every call site here is a failure that this implementation
/// does not produce, because its locks cannot fail and a thread that
/// cannot start is reported before this is reached.
#[unsafe(export_name = "?_Throw_Cpp_error@std@@YAXH@Z")]
pub unsafe extern "C" fn throw_cpp_error(_code: i32) -> ! {
    unsafe { abort() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn terminate() -> ! {
    unsafe { abort() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_terminate() -> ! {
    unsafe { abort() }
}

/// `std::call_once`, which goes through these rather than through
/// `InitOnceBeginInitialize` directly.
///
/// Three states in one word: untouched, somebody is running the
/// initialiser, done. A second caller arriving while the first runs
/// waits for the word to say done rather than running it as well, which
/// is the whole promise of `call_once`.
const ONCE_RUNNING: u64 = 1;
const ONCE_DONE: u64 = 2;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __std_init_once_begin_initialize(
    once: *mut u64,
    _flags: u32,
    pending: *mut i32,
    _context: *mut *mut c_void,
) -> i32 {
    unsafe {
        if once.is_null() || pending.is_null() {
            return 0;
        }
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        let w = word(once);
        loop {
            match w.load(Acquire) {
                ONCE_DONE => {
                    *pending = 0;
                    return 1;
                }
                0 => {
                    if w.compare_exchange(0, ONCE_RUNNING, Acquire, Relaxed).is_ok() {
                        // This caller runs the initialiser.
                        *pending = 1;
                        return 1;
                    }
                }
                _ => {
                    let mut want = ONCE_RUNNING;
                    WaitOnAddress(
                        once as *mut c_void,
                        &raw mut want as *mut c_void,
                        8,
                        0xFFFF_FFFF,
                    );
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __std_init_once_complete(
    once: *mut u64,
    _flags: u32,
    _context: *mut c_void,
) -> i32 {
    unsafe {
        if once.is_null() {
            return 0;
        }
        word(once).store(ONCE_DONE, core::sync::atomic::Ordering::Release);
        WakeByAddressAll(once as *mut c_void);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_init_once_link_alternate_names_and_abort() -> ! {
    unsafe { abort() }
}

// ---- the library's own entry point -----------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

// ---- formatting ------------------------------------------------------
//
// One formatter, and everything that prints goes through it. `sprintf`,
// `fprintf`, `_vsnprintf` and the rest differ only in where the bytes go
// and where the arguments come from, and writing the conversion logic
// once is the difference between one thing to get right and six.

/// Where formatted bytes go, and how many there have been.
///
/// The count is kept even when there is nowhere to put them, because
/// `_vscprintf` asks precisely that question - how long would this be -
/// and answering it by formatting into nothing is cheaper than having a
/// second implementation that only measures.
struct Out {
    /// Null when there is nowhere to put bytes, which is what
    /// `_vscprintf` wants - it asks only how long the result would be.
    into: *mut u8,
    /// How many bytes may be written. `None` means no limit, which is
    /// `sprintf`'s contract and the reason it is the dangerous one.
    ///
    /// This was a slice of `usize::MAX / 2` bytes, which is not a length
    /// any slice may have - constructing one is undefined behaviour, and
    /// the compiler took the invitation: the formatter produced an empty
    /// string for `%10s` and then executed an invalid opcode. A raw
    /// pointer and a limit say the same thing without lying to the
    /// compiler about it.
    limit: Option<usize>,
    at: usize,
    total: usize,
    file: Option<*mut FileHandle>,
}

impl Out {
    fn byte(&mut self, b: u8) {
        self.total += 1;
        if !self.into.is_null() {
            if self.limit.is_none_or(|n| self.at < n) {
                unsafe { *self.into.add(self.at) = b };
                self.at += 1;
            }
            return;
        }
        if let Some(f) = self.file {
            unsafe { file_write_byte(f, b) };
        }
    }

    fn bytes(&mut self, s: &[u8]) {
        for &b in s {
            self.byte(b);
        }
    }

    /// Padding, bounded.
    ///
    /// `sprintf` is given no buffer length, so nothing downstream can
    /// stop a runaway - a width taken from a corrupt argument wrote
    /// until it walked off the end of the stack. A real library does not
    /// clamp and relies on the caller; this one has no way to report the
    /// problem and a program is better served by output that is wrong in
    /// a visible way than by a fault in a function it did not write.
    fn pad(&mut self, with: u8, n: usize) {
        const MOST: usize = 4096;
        for _ in 0..n.min(MOST) {
            self.byte(with);
        }
    }
}

/// The argument list, read eight bytes at a time.
///
/// Everything a variadic call puts in the home area occupies one slot,
/// which is what makes this work for every type without knowing which
/// came next - the format string is the only thing that knows, and it is
/// the caller's job to be telling the truth about it.
#[derive(Clone, Copy)]
struct Args(*const u64);

impl Args {
    unsafe fn word(&mut self) -> u64 {
        unsafe {
            let v = *self.0;
            self.0 = self.0.add(1);
            v
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Width {
    Int,
    Long,
    LongLong,
    Short,
    Char,
    Size,
}

/// Digits for a value in a base, written backwards into a buffer and
/// returned as a slice of it. Backwards because that is the direction
/// division produces them, and reversing once at the end is cheaper than
/// being clever.
fn digits(mut value: u64, base: u64, upper: bool, into: &mut [u8; 24]) -> usize {
    let alphabet: &[u8; 16] = if upper {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    if value == 0 {
        into[0] = b'0';
        return 1;
    }
    let mut n = 0;
    while value > 0 {
        into[n] = alphabet[(value % base) as usize];
        value /= base;
        n += 1;
    }
    into[..n].reverse();
    n
}

/// Fixed-point, which is what `%f` is for. Not correctly rounded, and
/// said so where it is written rather than discovered by someone
/// comparing output against a real library.
fn float_digits(value: f64, precision: usize, into: &mut [u8; 64]) -> usize {
    let mut n = 0;
    let mut v = value;
    if v < 0.0 {
        v = -v;
    }
    // The integer part, by repeated division, because there is no
    // integer type guaranteed to hold it.
    let whole = v as u64;
    let mut buf = [0u8; 24];
    let wn = digits(whole, 10, false, &mut buf);
    into[..wn].copy_from_slice(&buf[..wn]);
    n += wn;
    if precision > 0 {
        into[n] = b'.';
        n += 1;
        let mut frac = v - whole as f64;
        for _ in 0..precision {
            frac *= 10.0;
            let d = frac as u64;
            into[n] = b'0' + (d % 10) as u8;
            n += 1;
            frac -= d as f64;
        }
    }
    n
}

unsafe fn format(out: &mut Out, fmt: *const u8, args: Args) -> i32 {
    unsafe { format_as(out, fmt, args, false) }
}

/// Whether a `%s` or `%c` takes a wide argument.
///
/// Microsoft's rules, which the C standard only half agrees with. An `l`
/// (or Microsoft's own `w`) always means wide and an `h` always means
/// narrow. Without either, the lower-case letter means the function's
/// own width and the upper-case `S` and `C` mean the other one - so in
/// `printf` `%S` is a wide string, and in a legacy `wprintf` `%s` is.
/// `wide_default` is that "function's own width", and it is true only
/// for a wide format being read with the UCRT's legacy-wide option; in
/// standard mode a wide format's `%s` is narrow, as C says.
fn takes_wide(conversion: u8, size: Width, wide_default: bool) -> bool {
    match size {
        Width::Long => true,
        Width::Short => false,
        _ => conversion.is_ascii_uppercase() != wide_default,
    }
}

/// One code point as UTF-8, returned as the number of bytes used.
///
/// Wide text leaves the formatter as UTF-8 whatever it is going into:
/// a narrow buffer gets it as is, and the wide entry points decode it
/// back, so a wide string printed through `swprintf` survives the trip
/// unchanged.
fn utf8(cp: u32, into: &mut [u8; 4]) -> usize {
    if cp < 0x80 {
        into[0] = cp as u8;
        1
    } else if cp < 0x800 {
        into[0] = 0xC0 | (cp >> 6) as u8;
        into[1] = 0x80 | (cp & 0x3F) as u8;
        2
    } else if cp < 0x1_0000 {
        into[0] = 0xE0 | (cp >> 12) as u8;
        into[1] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        into[2] = 0x80 | (cp & 0x3F) as u8;
        3
    } else {
        into[0] = 0xF0 | (cp >> 18) as u8;
        into[1] = 0x80 | ((cp >> 12) & 0x3F) as u8;
        into[2] = 0x80 | ((cp >> 6) & 0x3F) as u8;
        into[3] = 0x80 | (cp & 0x3F) as u8;
        4
    }
}

/// `n` UTF-16 units from `s`, out as UTF-8. A surrogate pair becomes the
/// one code point it encodes; a surrogate on its own is passed through
/// as its own value, which is what a lenient decoder does with it rather
/// than dropping text a program will later go looking for.
unsafe fn emit_wide(out: &mut Out, s: *const u16, n: usize) {
    unsafe {
        let mut k = 0;
        while k < n {
            let u = *s.add(k) as u32;
            k += 1;
            let mut cp = u;
            if (0xD800..0xDC00).contains(&u) && k < n {
                let low = *s.add(k) as u32;
                if (0xDC00..0xE000).contains(&low) {
                    cp = 0x1_0000 + ((u - 0xD800) << 10) + (low - 0xDC00);
                    k += 1;
                }
            }
            let mut b = [0u8; 4];
            let used = utf8(cp, &mut b);
            out.bytes(&b[..used]);
        }
    }
}

/// The formatter proper. `wide_default` is whether a bare `%s` and `%c`
/// take wide arguments - see `takes_wide`; it is false for everything
/// narrow.
unsafe fn format_as(out: &mut Out, fmt: *const u8, mut args: Args, wide_default: bool) -> i32 {
    unsafe {
        let mut i = 0usize;
        loop {
            let c = *fmt.add(i);
            if c == 0 {
                break;
            }
            if c != b'%' {
                out.byte(c);
                i += 1;
                continue;
            }
            i += 1;
            if *fmt.add(i) == b'%' {
                out.byte(b'%');
                i += 1;
                continue;
            }

            // Flags, in any order and any number of times.
            let (mut left, mut zero, mut plus, mut space, mut alt) =
                (false, false, false, false, false);
            loop {
                match *fmt.add(i) {
                    b'-' => left = true,
                    b'0' => zero = true,
                    b'+' => plus = true,
                    b' ' => space = true,
                    b'#' => alt = true,
                    _ => break,
                }
                i += 1;
            }

            // Width, possibly taken from an argument.
            let mut width = 0usize;
            if *fmt.add(i) == b'*' {
                i += 1;
                // `as i32` first, and that is the whole of the bug this
                // replaces. A variadic `int` occupies a full eight-byte
                // slot in the home area but only its low four bytes are
                // defined - the rest is whatever the register happened
                // to hold. Reading all sixty-four gave a width of
                // billions, and `sprintf` has no buffer length to check
                // against, so it padded until it reached the top of the
                // stack and faulted there.
                let w = args.word() as i32;
                if w < 0 {
                    left = true;
                    width = (-(w as i64)) as usize;
                } else {
                    width = w as usize;
                }
            } else {
                while (*fmt.add(i)).is_ascii_digit() {
                    width = width * 10 + (*fmt.add(i) - b'0') as usize;
                    i += 1;
                }
            }

            // Precision. Present-but-empty means zero, which is not the
            // same as absent - "%.s" prints nothing and "%s" prints the
            // string.
            let mut precision: Option<usize> = None;
            if *fmt.add(i) == b'.' {
                i += 1;
                if *fmt.add(i) == b'*' {
                    i += 1;
                    // Four bytes, for the same reason as the width.
                    precision = Some(args.word() as i32 as usize);
                } else {
                    let mut p = 0usize;
                    while (*fmt.add(i)).is_ascii_digit() {
                        p = p * 10 + (*fmt.add(i) - b'0') as usize;
                        i += 1;
                    }
                    precision = Some(p);
                }
            }

            // Length. `I64` is Microsoft's and busybox uses it.
            let mut size = Width::Int;
            loop {
                match *fmt.add(i) {
                    b'l' => {
                        size = if size == Width::Long { Width::LongLong } else { Width::Long };
                        i += 1;
                    }
                    b'h' => {
                        size = if size == Width::Short { Width::Char } else { Width::Short };
                        i += 1;
                    }
                    b'z' => {
                        size = Width::Size;
                        i += 1;
                    }
                    // Microsoft's "wide", which only `s` and `c` care
                    // about and which means the same as `l` to them.
                    b'w' => {
                        size = Width::Long;
                        i += 1;
                    }
                    b'j' | b't' => {
                        size = Width::LongLong;
                        i += 1;
                    }
                    b'I' => {
                        if *fmt.add(i + 1) == b'6' && *fmt.add(i + 2) == b'4' {
                            size = Width::LongLong;
                            i += 3;
                        } else {
                            size = Width::Size;
                            i += 1;
                        }
                    }
                    _ => break,
                }
            }

            let conversion = *fmt.add(i);
            i += 1;

            let mut buf = [0u8; 24];
            match conversion {
                b'c' | b'C' => {
                    let raw = args.word();
                    let span = 1;
                    if !left {
                        out.pad(b' ', width.saturating_sub(span));
                    }
                    if takes_wide(conversion, size, wide_default) {
                        // A `wint_t`, sixteen bits here, as UTF-8.
                        let unit = raw as u16;
                        emit_wide(out, &unit, 1);
                    } else {
                        out.byte(raw as u8);
                    }
                    if left {
                        out.pad(b' ', width.saturating_sub(span));
                    }
                }
                b's' | b'S' if takes_wide(conversion, size, wide_default) => {
                    // Width and precision count UTF-16 units of the
                    // argument, not bytes of what it becomes. Exact for
                    // ASCII, which is all this kernel can display, and
                    // the only reading under which a precision cannot
                    // cut a character in half.
                    let p = args.word() as *const u16;
                    const NULL_TEXT: [u16; 6] = [40, 110, 117, 108, 108, 41]; // "(null)"
                    let (s, mut n) =
                        if p.is_null() { (NULL_TEXT.as_ptr(), 6) } else { (p, wcslen(p)) };
                    if let Some(limit) = precision {
                        n = n.min(limit);
                    }
                    if !left {
                        out.pad(b' ', width.saturating_sub(n));
                    }
                    emit_wide(out, s, n);
                    if left {
                        out.pad(b' ', width.saturating_sub(n));
                    }
                }
                b's' | b'S' => {
                    let p = args.word() as *const u8;
                    let s = if p.is_null() { b"(null)".as_ptr() } else { p };
                    let mut n = len(s);
                    if let Some(limit) = precision {
                        // A precision on a string is a maximum, and it
                        // does not require a terminator within it.
                        n = n.min(limit);
                    }
                    if !left {
                        out.pad(b' ', width.saturating_sub(n));
                    }
                    for k in 0..n {
                        out.byte(*s.add(k));
                    }
                    if left {
                        out.pad(b' ', width.saturating_sub(n));
                    }
                }
                b'd' | b'i' => {
                    let raw = args.word();
                    // `long` is thirty-two bits on Windows, so `%ld`
                    // reads four bytes like `%d`. Reading eight took
                    // whatever the upper half of the slot held - the
                    // same garbage the width comment above is about.
                    let v = match size {
                        Width::Char => raw as i8 as i64,
                        Width::Short => raw as i16 as i64,
                        Width::Int | Width::Long => raw as i32 as i64,
                        _ => raw as i64,
                    };
                    let negative = v < 0;
                    let magnitude = if negative { (v as i128).unsigned_abs() as u64 } else { v as u64 };
                    let n = digits(magnitude, 10, false, &mut buf);
                    let sign: &[u8] = if negative {
                        b"-"
                    } else if plus {
                        b"+"
                    } else if space {
                        b" "
                    } else {
                        b""
                    };
                    emit_number(out, sign, &buf[..n], width, precision, left, zero);
                }
                b'u' | b'x' | b'X' | b'o' => {
                    let raw = args.word();
                    let v = match size {
                        Width::Char => raw as u8 as u64,
                        Width::Short => raw as u16 as u64,
                        Width::Int | Width::Long => raw as u32 as u64,
                        _ => raw,
                    };
                    let (base, upper) = match conversion {
                        b'x' => (16, false),
                        b'X' => (16, true),
                        b'o' => (8, false),
                        _ => (10, false),
                    };
                    let n = digits(v, base, upper, &mut buf);
                    let prefix: &[u8] = if !alt || v == 0 {
                        b""
                    } else if conversion == b'x' {
                        b"0x"
                    } else if conversion == b'X' {
                        b"0X"
                    } else if conversion == b'o' {
                        b"0"
                    } else {
                        b""
                    };
                    emit_number(out, prefix, &buf[..n], width, precision, left, zero);
                }
                b'p' => {
                    let v = args.word();
                    let n = digits(v, 16, false, &mut buf);
                    emit_number(out, b"0x", &buf[..n], width, Some(16), left, zero);
                }
                b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => {
                    let bits = args.word();
                    let v = f64::from_bits(bits);
                    let mut fbuf = [0u8; 64];
                    let n = float_digits(v, precision.unwrap_or(6), &mut fbuf);
                    let sign: &[u8] = if v < 0.0 {
                        b"-"
                    } else if plus {
                        b"+"
                    } else if space {
                        b" "
                    } else {
                        b""
                    };
                    emit_number(out, sign, &fbuf[..n], width, None, left, zero);
                }
                b'n' => {
                    // Writes back through a pointer the format string
                    // chose, which is the conversion every security
                    // advisory is about. Accepted and ignored: a program
                    // that wanted it gets a zero rather than a write.
                    let _ = args.word();
                }
                0 => break,
                other => {
                    // An unknown conversion is printed as written, which
                    // is more use than swallowing it - the output then
                    // shows which one was not understood.
                    out.byte(b'%');
                    out.byte(other);
                }
            }
        }
        out.total as i32
    }
}

/// Width, precision and sign for a number, in the order the standard
/// specifies: sign, then zero padding to the precision, then the digits,
/// with space padding outside all of it.
fn emit_number(
    out: &mut Out,
    sign: &[u8],
    body: &[u8],
    width: usize,
    precision: Option<usize>,
    left: bool,
    zero: bool,
) {
    let zeros = precision.unwrap_or(0).saturating_sub(body.len());
    let span = sign.len() + zeros + body.len();
    // A precision turns off zero padding, which is specified and which
    // nobody remembers.
    let pad_with_zero = zero && !left && precision.is_none();

    if !left && !pad_with_zero {
        out.pad(b' ', width.saturating_sub(span));
    }
    out.bytes(sign);
    if pad_with_zero {
        out.pad(b'0', width.saturating_sub(span));
    }
    out.pad(b'0', zeros);
    out.bytes(body);
    if left {
        out.pad(b' ', width.saturating_sub(span));
    }
}

// ---- files -----------------------------------------------------------
//
// A `FILE` is this library's own structure, not a layout a program may
// read through. That is a choice with a cost: a program compiled against
// a real `msvcrt` header, using the macro forms of `getc` or `feof` that
// poke at the fields directly, will read nonsense. Programs that call
// the functions - which is what an import table shows them doing - are
// fine, and busybox imports `_fileno`, `feof` and `ferror` rather than
// inlining them.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        flags: u32,
        narrow: *const u8,
        narrow_len: i32,
        wide: *mut u16,
        wide_len: i32,
    ) -> i32;
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn WriteConsoleA(
        handle: *mut c_void,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn ReadFile(
        handle: *mut c_void,
        buffer: *mut u8,
        to_read: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn OutputDebugStringA(text: *const u8);
}

const STD_INPUT: u32 = -10i32 as u32;
const STD_OUTPUT: u32 = -11i32 as u32;
const STD_ERROR: u32 = -12i32 as u32;

// The flag bits are the Microsoft runtime's own values, not this
// library's choice of them. A program's `feof(f)` is a macro that reads
// `f->_flag & 0x10` directly - it never calls anything - so a different
// numbering here would be a program testing the wrong bit with no call
// to intercept.
const FLAG_READ: i32 = 0x0001; // _IOREAD
const FLAG_WRITE: i32 = 0x0002; // _IOWRT
const FLAG_EOF: i32 = 0x0010; // _IOEOF
const FLAG_ERROR: i32 = 0x0020; // _IOERR
const FLAG_APPEND: i32 = 0x0200; // _IOAPPEND
/// Not one of Microsoft's, and in a bit none of theirs uses. Nothing
/// outside this library reads it; it only records that the stream is a
/// console so `fclose` does not close a standard handle.
const FLAG_CONSOLE: i32 = 0x4000;
/// A slot is in use when `_flag` is not zero, which is also how the real
/// runtime decides - so there is no separate "open" bit to disagree with
/// it.
const FLAG_OPEN: i32 = FLAG_READ | FLAG_WRITE;

/// `struct _iobuf`, in the layout the Microsoft runtime defines.
///
/// This is not an internal detail. A C program compiled against those
/// headers inlines `getc` and `putc` as macros that touch these fields
/// by offset and only call into the library when the buffer runs out:
///
///     getc(f)   is   --f->_cnt >= 0 ? *f->_ptr++ : _filbuf(f)
///
/// So the first field has to be the buffer pointer and the second the
/// count, or a program reading a file dereferences whatever is at offset
/// zero. It did: `_cnt` landed on a flags word that was positive, the
/// macro took its fast path, and `busybox wc` faulted on the file
/// handle - the value 3 - used as a buffer address.
///
/// `_cnt` is held at zero, which makes every `getc` and `putc` take the
/// slow path and call in. There is no buffering here, so that is the
/// only honest value: a count above zero would promise bytes that are
/// not there.
#[repr(C)]
pub struct FileHandle {
    /// `_ptr`: the next byte in the buffer. Always null - see `_cnt`.
    ptr: *mut u8,
    /// `_cnt`: bytes left in the buffer. Always zero.
    cnt: i32,
    /// `_base`: the buffer itself. There is none.
    base: *mut u8,
    /// `_flag`: the bits above.
    flag: i32,
    /// `_file`: the descriptor, which is how the handle is found. A
    /// program's `fileno(f)` macro reads this field directly.
    file: i32,
    /// `_charbuf`: what the real runtime uses for a pushed-back
    /// character on an unbuffered stream, and what `ungetc` uses here.
    /// -1 when nothing is pushed back.
    charbuf: i32,
    /// `_bufsiz`: unused.
    bufsiz: i32,
    /// `_tmpfname`: unused.
    tmpfname: *mut u8,
}

impl FileHandle {
    const fn empty() -> Self {
        Self {
            ptr: core::ptr::null_mut(),
            cnt: 0,
            base: core::ptr::null_mut(),
            flag: 0,
            file: -1,
            charbuf: -1,
            bufsiz: 0,
            tmpfname: core::ptr::null_mut(),
        }
    }
}

/// The three a program is given without opening them, plus room for the
/// ones it opens.
///
/// A fixed table rather than allocation, because `fopen` returning a
/// pointer into a heap this library also hands out would mean a program
/// freeing a `FILE` by accident could take the table with it.
const MAX_FILES: usize = 16;
static mut FILES: [FileHandle; MAX_FILES] = [const { FileHandle::empty() }; MAX_FILES];

/// Sets up the three standard streams on first use.
///
/// Lazily, because there is no guarantee this library's `DllMain` runs
/// before something asks - it does, but relying on initialisation order
/// across a library boundary is how a program ends up writing through a
/// null handle once somebody reorders the loader.
unsafe fn ensure_streams() {
    unsafe {
        let table = &raw mut FILES as *mut FileHandle;
        if (*table).flag != 0 {
            return;
        }
        for (i, which) in [STD_INPUT, STD_OUTPUT, STD_ERROR].into_iter().enumerate() {
            // The handle goes in the descriptor table, not in the
            // stream: a `FILE` has no room for one. The real runtime
            // does the same, which is why `_fileno` and
            // `_get_osfhandle` exist as a pair.
            //
            // Only if the process has nothing there already: a child
            // whose parent redirected its output inherited a handle,
            // and overwriting it with the console is exactly the
            // redirection failing.
            if muninn_descriptor(0, i as u64, 0) == 0 {
                muninn_descriptor(1, i as u64, GetStdHandle(which) as u64);
            }
            let f = table.add(i);
            (*f).file = i as i32;
            (*f).charbuf = -1;
            (*f).flag = FLAG_CONSOLE | if i == 0 { FLAG_READ } else { FLAG_WRITE };
        }
    }
}

unsafe fn standard_streams() -> *mut FileHandle {
    unsafe {
        ensure_streams();
        &raw mut FILES as *mut FileHandle
    }
}

/// The handle a stream reads and writes through, found by its
/// descriptor. Not stored in the stream, because the layout a program
/// compiles against has nowhere to put it.
unsafe fn stream_handle(f: *mut FileHandle) -> *mut c_void {
    unsafe { handle_for((*f).file) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __iob_func() -> *mut FileHandle {
    unsafe { standard_streams() }
}

unsafe fn file_write_byte(f: *mut FileHandle, b: u8) {
    unsafe {
        if (*f).flag & FLAG_WRITE == 0 {
            (*f).flag |= FLAG_ERROR;
            return;
        }
        let mut written = 0u32;
        // One byte at a time is slow and correct. Buffering belongs
        // here eventually; getting the bytes in the right order first
        // matters more than getting them there quickly.
        //
        // Which call depends on what the stream is. `WriteConsole` is
        // not a file write and `WriteFile` is not a console write; the
        // shim keeps them separate, so this has to pick.
        let ok = if (*f).flag & FLAG_CONSOLE != 0 {
            WriteConsoleA(stream_handle(f), &b, 1, &mut written, core::ptr::null_mut())
        } else {
            WriteFile(stream_handle(f), &b, 1, &mut written, core::ptr::null_mut())
        };
        if ok == 0 || written != 1 {
            (*f).flag |= FLAG_ERROR;
        }
    }
}

unsafe fn free_slot() -> Option<*mut FileHandle> {
    unsafe {
        let table = standard_streams();
        for i in 3..MAX_FILES {
            let f = table.add(i);
            if (*f).flag & FLAG_OPEN == 0 {
                return Some(f);
            }
        }
        None
    }
}

/// `fopen`.
///
/// `"w"` truncates and `"a"` appends, as they should. Both were wrong at
/// different times: writing was refused outright before the shim had
/// `WriteFile`, and then `"w"` appended, because the filesystem had no
/// way to shorten a file - so a program rewriting a config produced it
/// twice and nothing reported an error.
///
/// What is still missing is truncating to a length other than zero.
/// `SetEndOfFile` at a position part way through a file refuses, and
/// nothing here has wanted it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(name: *const u8, mode: *const u8) -> *mut FileHandle {
    unsafe {
        let mut wide = [0u16; 260];
        if !widen_name(name, &mut wide) {
            return failed(ENAMETOOLONG, core::ptr::null_mut());
        }
        open_stream(wide.as_ptr(), mode)
    }
}

/// A narrow name widened through the ANSI code page, as kernel32's own
/// narrow calls widen one; false if it does not fit MAX_PATH, which is
/// where `CreateFileA` would stop it too.
///
/// It was widened a byte at a time into 260 units and cut there without
/// a word, so a long name opened a shorter one, and a byte past ASCII
/// became whichever character has that number in Latin-1 rather than in
/// the code page the program was told it had.
unsafe fn widen_name(name: *const u8, into: &mut [u16; 260]) -> bool {
    unsafe {
        let n = len(name);
        if n >= into.len() {
            return false;
        }
        if n == 0 {
            into[0] = 0;
            return true;
        }
        let got = MultiByteToWideChar(0, 0, name, n as i32, into.as_mut_ptr(), (into.len() - 1) as i32);
        if got <= 0 {
            return false;
        }
        into[got as usize] = 0;
        true
    }
}

/// The C error for a Win32 one, for the opens: the reasons a program
/// reports differently.
fn errno_for(win32: u32) -> i32 {
    const EACCES: i32 = 13;
    const EEXIST: i32 = 17;
    const ENOSPC: i32 = 28;
    const EROFS: i32 = 30;
    const EINVAL: i32 = 22;
    match win32 {
        5 | 32 => EACCES,
        19 => EROFS,
        80 | 183 => EEXIST,
        87 | 123 => EINVAL,
        112 => ENOSPC,
        _ => ENOENT,
    }
}

/// One line in the boot log for an open that failed: which call, the
/// mode, and the Win32 error underneath - kernel32 has already logged
/// the name and what was asked of the file.
unsafe fn say_failed(call: &[u8], mode: *const u8, why: u32) {
    let mut line = [0u8; 96];
    let mut n = 0;
    let mut put = |b: &[u8], n: &mut usize| {
        for &c in b {
            if *n < line.len() - 1 {
                line[*n] = c;
                *n += 1;
            }
        }
    };
    put(b"msvcrt: ", &mut n);
    put(call, &mut n);
    put(b" mode \"", &mut n);
    let mut m = 0;
    while m < 8 && unsafe { *mode.add(m) } != 0 {
        put(&[unsafe { *mode.add(m) }], &mut n);
        m += 1;
    }
    put(b"\" failed, error ", &mut n);
    let mut digits = [0u8; 10];
    let mut k = digits.len();
    let mut v = why;
    loop {
        k -= 1;
        digits[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    put(&digits[k..], &mut n);
    line[n] = 0;
    unsafe { OutputDebugStringA(line.as_ptr()) };
}

/// `fopen` once the name is wide, which is where `_wfopen` joins it -
/// a wide name goes to `CreateFileW` as it is rather than being narrowed
/// only to be widened again.
unsafe fn open_stream(wide: *const u16, mode: *const u8) -> *mut FileHandle {
    unsafe {
        let wants_write = !strpbrk(mode, b"wa+\0".as_ptr()).is_null();
        let appending = !strchr(mode, b'a' as i32).is_null();
        let truncating = !strchr(mode, b'w' as i32).is_null();
        let plus = !strchr(mode, b'+' as i32).is_null();
        let Some(f) = free_slot() else {
            return failed(ENOMEM, core::ptr::null_mut());
        };
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const FILE_APPEND_DATA: u32 = 0x4;
        const CREATE_ALWAYS: u32 = 2;
        const OPEN_EXISTING: u32 = 3;
        const OPEN_ALWAYS: u32 = 4;
        // `"a"` writes only ever at the end, wherever the stream has been
        // moved to: a handle that may only append, which the kernel keeps
        // at the end on every write. `"r+"` reads and writes a file that
        // must be there - it used to empty it, as `"w"` does.
        let access = if appending {
            FILE_APPEND_DATA | if plus { GENERIC_READ } else { 0 }
        } else if wants_write {
            GENERIC_READ | GENERIC_WRITE
        } else {
            GENERIC_READ
        };
        let disposition = if appending {
            OPEN_ALWAYS
        } else if truncating {
            CREATE_ALWAYS
        } else {
            OPEN_EXISTING
        };
        // Shared for reading and writing, which is what the Microsoft
        // runtime's `fopen` asks for (_SH_DENYNO).
        let handle = CreateFileW(wide, access, 3, core::ptr::null_mut(), disposition, 0, core::ptr::null_mut());
        if handle as isize == -1 || handle.is_null() {
            let why = GetLastError();
            say_failed(b"fopen", mode, why);
            return failed(errno_for(why), core::ptr::null_mut());
        }
        let d = descriptor_for(handle);
        if d < 0 {
            CloseHandle(handle);
            return failed(ENOMEM, core::ptr::null_mut());
        }
        (*f).file = d;
        (*f).flag = if wants_write {
            FLAG_WRITE | FLAG_READ | if appending { FLAG_APPEND } else { 0 }
        } else {
            FLAG_READ
        };
        (*f).charbuf = -1;
        (*f).cnt = 0;
        f
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fclose(f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() || (*f).flag & FLAG_OPEN == 0 {
            return -1;
        }
        if (*f).flag & FLAG_CONSOLE == 0 {
            CloseHandle(stream_handle(f));
            // The descriptor is released too, or the table fills up
            // after sixteen opens and nothing can be opened again.
            let d = (*f).file;
            if d >= 3 {
                set_descriptor(d, core::ptr::null_mut());
            }
        }
        (*f).flag = 0;
        (*f).file = -1;
        (*f).charbuf = -1;
        0
    }
}

/// How `ReadFile` says that nobody is left to write to a pipe, which to a C
/// program is the end of a file.
const ERROR_BROKEN_PIPE: u32 = 109;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fread(into: *mut u8, size: usize, count: usize, f: *mut FileHandle) -> usize {
    unsafe {
        if f.is_null() || (*f).flag & FLAG_READ == 0 || size == 0 {
            return 0;
        }
        let want = size * count;
        let mut done = 0usize;
        // Whatever `ungetc` put back comes first, or it is lost.
        if (*f).charbuf >= 0 && want > 0 {
            *into = (*f).charbuf as u8;
            (*f).charbuf = -1;
            done = 1;
        }
        let mut got = 0u32;
        if ReadFile(
            stream_handle(f),
            into.add(done),
            (want - done) as u32,
            &mut got,
            core::ptr::null_mut(),
        ) == 0
            && GetLastError() != ERROR_BROKEN_PIPE
        {
            (*f).flag |= FLAG_ERROR;
            return done / size;
        }
        if got == 0 && want > done {
            (*f).flag |= FLAG_EOF;
        }
        (done + got as usize) / size
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fwrite(from: *const u8, size: usize, count: usize, f: *mut FileHandle) -> usize {
    unsafe {
        if f.is_null() || size == 0 {
            return 0;
        }
        // Locked for the whole call, so one `fwrite` is not interleaved
        // byte by byte with another thread's.
        ucrt::_lock_file(f);
        let total = size * count;
        if (*f).flag & (FLAG_CONSOLE | FLAG_WRITE) == FLAG_WRITE && total <= u32::MAX as usize {
            // A file in one write rather than a write a byte: each write
            // is a trip to the disk now that a write lands where it is
            // aimed, and a byte at a time was one per byte.
            let mut written = 0u32;
            if WriteFile(stream_handle(f), from, total as u32, &mut written, core::ptr::null_mut()) == 0
                || written as usize != total
            {
                (*f).flag |= FLAG_ERROR;
            }
        } else {
            for i in 0..total {
                file_write_byte(f, *from.add(i));
            }
        }
        ucrt::_unlock_file(f);
        if (*f).flag & FLAG_ERROR != 0 { 0 } else { count }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgets(into: *mut u8, size: i32, f: *mut FileHandle) -> *mut u8 {
    unsafe {
        if f.is_null() || size <= 1 {
            return core::ptr::null_mut();
        }
        let mut n = 0usize;
        while n < size as usize - 1 {
            let mut b = 0u8;
            if fread(&mut b, 1, 1, f) != 1 {
                break;
            }
            *into.add(n) = b;
            n += 1;
            // The newline is kept, which is what distinguishes this from
            // every function people write to replace it.
            if b == b'\n' {
                break;
            }
        }
        *into.add(n) = 0;
        if n == 0 { core::ptr::null_mut() } else { into }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputc(c: i32, f: *mut FileHandle) -> i32 {
    unsafe {
        file_write_byte(f, c as u8);
        c
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putc(c: i32, f: *mut FileHandle) -> i32 {
    unsafe { fputc(c, f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn putchar(c: i32) -> i32 {
    unsafe { fputc(c, standard_streams().add(1)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputs(s: *const u8, f: *mut FileHandle) -> i32 {
    unsafe {
        let n = len(s);
        ucrt::_lock_file(f);
        for i in 0..n {
            file_write_byte(f, *s.add(i));
        }
        ucrt::_unlock_file(f);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetc(c: i32, f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() || c < 0 || (*f).charbuf >= 0 {
            return -1;
        }
        (*f).charbuf = c;
        // Pushing a character back clears end of file, because there is
        // now something to read.
        (*f).flag &= !FLAG_EOF;
        c
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn feof(f: *mut FileHandle) -> i32 {
    unsafe { if !f.is_null() && (*f).flag & FLAG_EOF != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferror(f: *mut FileHandle) -> i32 {
    unsafe { if !f.is_null() && (*f).flag & FLAG_ERROR != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearerr(f: *mut FileHandle) {
    unsafe {
        if !f.is_null() {
            (*f).flag &= !(FLAG_EOF | FLAG_ERROR);
        }
    }
}

/// Nothing is buffered, so there is nothing to flush and saying so would
/// be a failure a correct program does not deserve.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fflush(_f: *mut FileHandle) -> i32 {
    0
}

/// Accepted and ignored, for the same reason: a program setting a buffer
/// on a stream that has none is not doing anything wrong.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setbuf(_f: *mut FileHandle, _buf: *mut u8) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setvbuf(_f: *mut FileHandle, _buf: *mut u8, _mode: i32, _size: usize) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fileno(f: *mut FileHandle) -> i32 {
    unsafe { if f.is_null() { -1 } else { (*f).file } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _isatty(descriptor: i32) -> i32 {
    // The three standard streams are a console and nothing else is,
    // which is true here and is what a program uses this to decide.
    if (0..=2).contains(&descriptor) { 1 } else { 0 }
}

// ---- the printing entry points ---------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vsnprintf(
    into: *mut u8,
    size: usize,
    fmt: *const u8,
    args: *const u64,
) -> i32 {
    unsafe {
        let mut out = Out {
            into,
            limit: Some(size),
            at: 0,
            total: 0,
            file: None,
        };
        let n = format(&mut out, fmt, Args(args));
        // Terminated only when it fits, which is this function's
        // particular trap: it does not terminate on overflow.
        if !into.is_null() && out.at < size {
            *into.add(out.at) = 0;
        }
        // Two contracts in one function, and the second is the one that
        // matters here.
        //
        // Normally this returns -1 when the result did not fit, which is
        // Microsoft's behaviour and not the C standard's. But a null
        // buffer with a count of zero is the documented way to ask how
        // long the result *would* be, and then it returns that length -
        // it is how a caller sizes a buffer before allocating one.
        //
        // Returning -1 for that case cost an evening. `busybox` asks
        // this way before building every error message, took the -1 as
        // the length, allocated nothing, and wrote the message's
        // trailing newline one byte before where the message should have
        // started - over the space after the applet's name. Every error
        // it printed came out as `ash:` or `ls::` with the message
        // itself missing, which read as a broken formatter rather than a
        // wrong return value. `ash` then exited before running anything,
        // because the thing it was trying to complain about was real.
        if into.is_null() && size == 0 {
            return n;
        }
        if (n as usize) < size { n } else { -1 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vscprintf(fmt: *const u8, args: *const u64) -> i32 {
    unsafe {
        let mut out = Out {
            into: core::ptr::null_mut(),
            limit: None,
            at: 0,
            total: 0,
            file: None,
        };
        format(&mut out, fmt, Args(args))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfprintf(f: *mut FileHandle, fmt: *const u8, args: *const u64) -> i32 {
    unsafe {
        let mut out = Out {
            into: core::ptr::null_mut(),
            limit: None,
            at: 0,
            total: 0,
            file: Some(f),
        };
        ucrt::_lock_file(f);
        let n = format(&mut out, fmt, Args(args));
        ucrt::_unlock_file(f);
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sprintf(into: *mut u8, fmt: *const u8, rest: ...) -> i32 {
    unsafe {
        // A `va_list` on x86-64 Windows is one pointer into the home
        // area, so reading it as such is the whole of the conversion.
        // Nothing portable is being assumed; this library only ever
        // builds for that target.
        let p = &rest as *const _ as *const *const u64;
        let mut out = Out { into, limit: None, at: 0, total: 0, file: None };
        let n = format(&mut out, fmt, Args(*p));
        *into.add(out.at) = 0;
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fprintf(f: *mut FileHandle, fmt: *const u8, rest: ...) -> i32 {
    unsafe {
        // A `va_list` on x86-64 Windows is one pointer into the home
        // area, so reading it as such is the whole of the conversion.
        // Nothing portable is being assumed; this library only ever
        // builds for that target.
        let p = &rest as *const _ as *const *const u64;
        let mut out = Out {
            into: core::ptr::null_mut(),
            limit: None,
            at: 0,
            total: 0,
            file: Some(f),
        };
        format(&mut out, fmt, Args(*p))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn printf(fmt: *const u8, rest: ...) -> i32 {
    unsafe {
        // A `va_list` on x86-64 Windows is one pointer into the home
        // area, so reading it as such is the whole of the conversion.
        // Nothing portable is being assumed; this library only ever
        // builds for that target.
        let p = &rest as *const _ as *const *const u64;
        let mut out = Out {
            into: core::ptr::null_mut(),
            limit: None,
            at: 0,
            total: 0,
            file: Some(standard_streams().add(1)),
        };
        format(&mut out, fmt, Args(*p))
    }
}

// ---- leaving ---------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn exit(code: i32) -> ! {
    unsafe { ExitProcess(code as u32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _exit(code: i32) -> ! {
    unsafe { ExitProcess(code as u32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn abort() -> ! {
    // Three is what a C runtime returns for an abort, and a program
    // checking the code can tell it from a clean exit.
    unsafe { ExitProcess(3) }
}

// ---- memory ----------------------------------------------------------
//
// Over kernel32's heap, which is the program's own allocator in its own
// memory. A C runtime that kept a second heap beside it would be two
// allocators dividing one address space between them by accident.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, mem: *mut c_void) -> i32;
    fn HeapReAlloc(heap: *mut c_void, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void;
    fn WriteFile(
        handle: *mut c_void,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetFileAttributesA(name: *const u8) -> u32;
    fn DeleteFileA(name: *const u8) -> i32;
    fn CreateDirectoryA(name: *const u8, security: *mut c_void) -> i32;
    fn RemoveDirectoryA(name: *const u8) -> i32;
    fn SetFilePointerEx(handle: *mut c_void, distance: i64, new: *mut i64, from: u32) -> i32;
    fn GetFileSize(handle: *mut c_void, high: *mut u32) -> u32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
    fn GetEnvironmentVariableA(name: *const u8, buffer: *mut u8, size: u32) -> u32;
    fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn CreateProcessA(
        application: *const u8, command_line: *const u8,
        process_attributes: *mut c_void, thread_attributes: *mut c_void,
        inherit: i32, flags: u32, environment: *mut c_void,
        directory: *const u8, startup: *mut c_void,
        info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
    fn CreatePipe(
        read_end: *mut *mut c_void, write_end: *mut *mut c_void,
        security: *mut c_void, size: u32,
    ) -> i32;
}

/// The process's descriptor table, which has to be the kernel's so that
/// a child inherits it - see `descriptor_for`.
///
/// In a block of its own, as a raw import, because it is not a Windows
/// function: the real `kernel32.lib` has never heard of it, so the
/// linker has nothing to resolve it against. `raw-dylib` makes the
/// linker write the import entry itself without an import library,
/// which is exactly the case it exists for - and this loader resolves
/// imports by name against the shim's own table, so the entry finds it.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_descriptor(what: u64, which: u64, handle: u64) -> u64;
    fn DuplicateHandle(
        source_process: *mut c_void, source: *mut c_void,
        target_process: *mut c_void, target: *mut *mut c_void,
        access: u32, inherit: i32, options: u32,
    ) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    /// Where this library was loaded, for the C++ type tables below.
    fn muninn_module(at: u64) -> u64;
    /// The throw itself. Naked in the shim, so it describes whoever
    /// called it rather than itself.
    fn _CxxThrowException(object: u64, throw_info: u64);
    /// What the standard library's locks and threads are built on.
    fn WaitOnAddress(address: *mut c_void, compare: *mut c_void, size: usize, ms: u32) -> i32;
    fn WakeByAddressSingle(address: *mut c_void);
    fn WakeByAddressAll(address: *mut c_void);
    fn GetCurrentThreadId() -> u32;
    fn CreateThread(
        security: *mut c_void, stack: u64, routine: *mut c_void,
        parameter: *mut c_void, flags: u32, thread_id: *mut u32,
    ) -> *mut c_void;
    fn GetExitCodeThread(handle: *mut c_void, code: *mut u32) -> i32;
    fn ExitThread(code: u32) -> !;
    fn Sleep(ms: u32);
    fn SwitchToThread() -> i32;
}

/// What `CreateProcess` writes back: two handles and two ids.
#[repr(C)]
pub struct ProcessInformation {
    pub process: *mut c_void,
    pub thread: *mut c_void,
    pub process_id: u32,
    pub thread_id: u32,
}

const HEAP_ZERO: u32 = 8;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(bytes: usize) -> *mut c_void {
    unsafe { HeapAlloc(core::ptr::null_mut(), 0, bytes) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    unsafe {
        // Checked, because `count * size` overflowing is the classic way
        // to be handed a block smaller than the caller believes it asked
        // for and then to write past the end of it.
        match count.checked_mul(size) {
            Some(n) => HeapAlloc(core::ptr::null_mut(), HEAP_ZERO, n),
            None => core::ptr::null_mut(),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(mem: *mut c_void, bytes: usize) -> *mut c_void {
    unsafe {
        if mem.is_null() {
            return malloc(bytes);
        }
        HeapReAlloc(core::ptr::null_mut(), 0, mem, bytes)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strdup(s: *const u8) -> *mut u8 {
    unsafe {
        if s.is_null() {
            return core::ptr::null_mut();
        }
        let n = len(s);
        let p = malloc(n + 1) as *mut u8;
        if !p.is_null() {
            memcpy(p, s, n + 1);
        }
        p
    }
}

// ---- descriptors -----------------------------------------------------
//
// The POSIX-shaped half of this library: small integers rather than
// handles. They are a table here, not a cast of the handle, because a
// program does arithmetic on them - comparing against zero, passing them
// to `dup2`, printing them - and a handle value is not a small number.

const MAX_DESCRIPTORS: usize = 32;

/// The descriptor table is the kernel's, not this library's.
///
/// It was a static array here, and every process maps its own copy of
/// this library - so a child handed a pipe end by descriptor number
/// looked it up in a table that had never heard of it. A pipeline's
/// second half left its output on the console and read nothing.
///
/// On Windows the runtime does keep this table and passes it to a child
/// through a reserved field of the startup record, which works because
/// the runtime is what calls `CreateProcess`. A program that calls it
/// directly gets none of that, and `busybox`'s shell calls it directly.
/// Putting the table on the process is the fix that does not depend on
/// who did the spawning.
unsafe fn descriptor_for(handle: *mut c_void) -> i32 {
    unsafe {
        let got = muninn_descriptor(2, 0, handle as u64);
        if got == u64::MAX { -1 } else { got as i32 }
    }
}

unsafe fn handle_for(descriptor: i32) -> *mut c_void {
    unsafe {
        // The standard three live in the same table as the rest, so
        // there is one lookup and no special case - and no call back
        // into `standard_streams`, which used to call this and would
        // now recurse.
        ensure_streams();
        if descriptor < 0 || descriptor as usize >= MAX_DESCRIPTORS {
            return core::ptr::null_mut();
        }
        muninn_descriptor(0, descriptor as u64, 0) as *mut c_void
    }
}

/// Points a descriptor at a handle, or at nothing.
unsafe fn set_descriptor(descriptor: i32, handle: *mut c_void) {
    unsafe {
        if descriptor >= 0 && (descriptor as usize) < MAX_DESCRIPTORS {
            muninn_descriptor(1, descriptor as u64, handle as u64);
        }
    }
}

const O_RDONLY: i32 = 0;
const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
const O_CREAT: i32 = 0x0100;
const O_TRUNC: i32 = 0x0200;
const O_APPEND: i32 = 0x0008;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _open(name: *const u8, flags: i32, rest: ...) -> i32 {
    unsafe {
        let _ = &rest;
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CREATE_ALWAYS: u32 = 2;
        const OPEN_EXISTING: u32 = 3;
        const OPEN_ALWAYS: u32 = 4;

        // With O_APPEND every write goes to the end: a handle that may
        // only append, which the kernel keeps at the end on each write.
        const FILE_APPEND_DATA: u32 = 0x4;
        let write_access = if flags & O_APPEND != 0 { FILE_APPEND_DATA } else { GENERIC_WRITE };
        let access = match flags & 3 {
            O_WRONLY => write_access,
            O_RDWR => GENERIC_READ | write_access,
            _ => GENERIC_READ,
        };
        let disposition = if flags & O_CREAT != 0 {
            if flags & O_TRUNC != 0 { CREATE_ALWAYS } else { OPEN_ALWAYS }
        } else {
            OPEN_EXISTING
        };
        let mut wide = [0u16; 260];
        if !widen_name(name, &mut wide) {
            return failed(ENAMETOOLONG, -1);
        }
        let handle = CreateFileW(
            wide.as_ptr(), access, 3, core::ptr::null_mut(),
            disposition, 0, core::ptr::null_mut(),
        );
        if handle.is_null() || handle as isize == -1 {
            let why = GetLastError();
            say_failed(b"_open", b"\0".as_ptr(), why);
            return failed(errno_for(why), -1);
        }
        let d = descriptor_for(handle);
        if d >= 0 && flags & O_APPEND != 0 {
            // Positioned at the end too, which is what the flag means on
            // open.
            const FILE_END: u32 = 2;
            SetFilePointerEx(handle, 0, core::ptr::null_mut(), FILE_END);
        }
        d
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _creat(name: *const u8, _mode: i32) -> i32 {
    unsafe { _open(name, O_WRONLY | O_CREAT | O_TRUNC) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _close(descriptor: i32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return -1;
        }
        if descriptor > 2 {
            CloseHandle(h);
            set_descriptor(descriptor, core::ptr::null_mut());
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _read(descriptor: i32, into: *mut u8, count: u32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return -1;
        }
        let mut got = 0u32;
        if ReadFile(h, into, count, &mut got, core::ptr::null_mut()) == 0
            && GetLastError() != ERROR_BROKEN_PIPE
        {
            return -1;
        }
        got as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _write(descriptor: i32, from: *const u8, count: u32) -> i32 {
    unsafe {
        // The two output streams go to the console, which takes a
        // different call from a file. A program writing to descriptor
        // one expects its output on screen, not in a file named after a
        // handle it never opened.
        if descriptor == 1 || descriptor == 2 {
            let f = standard_streams().add(descriptor as usize);
            for i in 0..count as usize {
                file_write_byte(f, *from.add(i));
            }
            return count as i32;
        }
        let h = handle_for(descriptor);
        if h.is_null() {
            return -1;
        }
        let mut put = 0u32;
        if WriteFile(h, from, count, &mut put, core::ptr::null_mut()) == 0 {
            return -1;
        }
        put as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lseeki64(descriptor: i32, offset: i64, from: i32) -> i64 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return -1;
        }
        let mut now = 0i64;
        if SetFilePointerEx(h, offset, &mut now, from as u32) == 0 {
            return -1;
        }
        now
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _telli64(descriptor: i32) -> i64 {
    unsafe { _lseeki64(descriptor, 0, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _get_osfhandle(descriptor: i32) -> isize {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() { -1 } else { h as isize }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _open_osfhandle(handle: isize, _flags: i32) -> i32 {
    unsafe {
        descriptor_for(handle as *mut c_void)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup(descriptor: i32) -> i32 {
    unsafe {
        let h = handle_for(descriptor);
        if h.is_null() {
            return -1;
        }
        // A duplicate, so the two descriptors are independent - which is
        // what `dup` means and what this could not do before a handle
        // was a thing that could be duplicated.
        let mut copy = h;
        DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(),
                        &mut copy, 0, 0, 0);
        descriptor_for(copy)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup2(from: i32, to: i32) -> i32 {
    unsafe {
        let h = handle_for(from);
        if h.is_null() || to < 0 || to as usize >= MAX_DESCRIPTORS {
            return -1;
        }
        // Including the standard three, which this used to refuse - and
        // redirecting one of those is the only thing anybody calls this
        // for. `cmd > file` and `a | b` are both this call.
        //
        // A *duplicate*, not the same handle under a second number. A
        // program redirects a pipe onto its standard output and then
        // closes the descriptor it redirected from, expecting the
        // redirection to survive - which it only does if the two
        // descriptors hold different handles. Aliasing them made every
        // way of counting who still holds a pipe wrong, in one direction
        // or the other, twice.
        let mut copy = h;
        DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(),
                        &mut copy, 0, 0, 0);
        set_descriptor(to, copy);

        // And the stream that reads through that descriptor stops being
        // a console. Otherwise its bytes go to the screen: the write
        // path picks `WriteConsole` or `WriteFile` by that flag, and a
        // redirected stream wants the second.
        if (0..=2).contains(&to) {
            let f = standard_streams().add(to as usize);
            (*f).flag &= !FLAG_CONSOLE;
            (*f).charbuf = -1;
            (*f).cnt = 0;
        }
        to
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _access(name: *const u8, _mode: i32) -> i32 {
    unsafe {
        if GetFileAttributesA(name) == u32::MAX { failed(ENOENT, -1) } else { 0 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _unlink(name: *const u8) -> i32 {
    unsafe { if DeleteFileA(name) != 0 { 0 } else { -1 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove(name: *const u8) -> i32 {
    unsafe { _unlink(name) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mkdir(name: *const u8) -> i32 {
    unsafe { if CreateDirectoryA(name, core::ptr::null_mut()) != 0 { 0 } else { -1 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _rmdir(name: *const u8) -> i32 {
    unsafe { if RemoveDirectoryA(name) != 0 { 0 } else { -1 } }
}

/// There is one directory, so there is nowhere to change to and saying
/// otherwise would make every relative path afterwards wrong.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _chdir(_name: *const u8) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _getcwd(into: *mut u8, size: i32) -> *mut u8 {
    unsafe {
        // A null buffer means "allocate one", which is the extension
        // every program that does not want to guess a length relies on.
        // Returning null instead is what sent `busybox ls` looking for a
        // directory named by the empty string: it asks this way, took
        // the null as a failure, warned, and carried on with nothing.
        if into.is_null() {
            let p = malloc(if size > 2 { size as usize } else { 2 }) as *mut u8;
            if p.is_null() {
                return core::ptr::null_mut();
            }
            *p = b'\\';
            *p.add(1) = 0;
            return p;
        }
        if size < 2 {
            return core::ptr::null_mut();
        }
        *into = b'\\';
        *into.add(1) = 0;
        into
    }
}

/// The same under its POSIX name, which is what a program ported from
/// Unix calls and what the Microsoft headers `#define` to the one above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getcwd(into: *mut u8, size: usize) -> *mut u8 {
    unsafe { _getcwd(into, size as i32) }
}

/// Permissions do not exist here, so changing them succeeds in the only
/// sense available: nothing was refused.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _chmod(_name: *const u8, _mode: i32) -> i32 { 0 }

#[unsafe(no_mangle)]
pub extern "C" fn _umask(_mask: i32) -> i32 { 0 }

/// Text and binary modes are the same thing here - nothing translates a
/// line ending on the way through - so a program setting either gets what
/// it asked for.
#[unsafe(no_mangle)]
pub extern "C" fn _setmode(_descriptor: i32, _mode: i32) -> i32 { 0x8000 }

// ---- time ------------------------------------------------------------

/// Seconds since 1970, from the system clock.
///
/// Windows counts hundred-nanosecond intervals since 1601, so the
/// conversion is a division and a constant - 11644473600 seconds between
/// the two epochs, which is the number everybody looks up and nobody
/// remembers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _time64(into: *mut i64) -> i64 {
    unsafe {
        let mut ft = 0u64;
        GetSystemTimeAsFileTime(&mut ft);
        let seconds = (ft / 10_000_000) as i64 - 11_644_473_600;
        if !into.is_null() {
            *into = seconds;
        }
        seconds
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn clock() -> i64 {
    // CLOCKS_PER_SEC is a thousand in this library's terms, and the
    // clock a program measures with here is the same one `time` reads.
    0
}

/// No time zone, so no offset, and `_tzset` has nothing to set.
#[unsafe(no_mangle)]
pub static _timezone: i64 = 0;

#[unsafe(no_mangle)]
pub extern "C" fn _tzset() {}

// ---- environment -----------------------------------------------------

/// `environ`: an array of pointers to `NAME=VALUE` strings, ending in a
/// null pointer. Not a run of NUL-terminated strings - that is the
/// *Windows* environment block, which `GetEnvironmentStrings` returns
/// and which is a different shape entirely.
///
/// This was declared as a pointer to bytes, pointing at an empty string,
/// which is the Windows shape under the C name. A program walking it
/// read the first slot as a pointer, got the address of a byte that
/// happened to be zero, and then read whatever followed in memory as
/// the next entry. `busybox ash` faulted storing through the result.
///
/// There are no variables, so the array is one null. A program that
/// iterates finds that out on the first step.
static mut NO_ENVIRONMENT: [*mut u8; 1] = [core::ptr::null_mut()];

#[unsafe(no_mangle)]
pub static mut _environ: *mut *mut u8 = unsafe { (&raw const NO_ENVIRONMENT) as *mut *mut u8 };

/// The same array under its POSIX name, which is what a program ported
/// from Unix declares `extern`.
#[unsafe(no_mangle)]
pub static mut environ: *mut *mut u8 = unsafe { (&raw const NO_ENVIRONMENT) as *mut *mut u8 };

/// And the wide one, which a program built for Unicode asks for. Empty
/// in the same way.
static mut NO_WIDE_ENVIRONMENT: [*mut u16; 1] = [core::ptr::null_mut()];
#[unsafe(no_mangle)]
pub static mut _wenviron: *mut *mut u16 =
    unsafe { (&raw const NO_WIDE_ENVIRONMENT) as *mut *mut u16 };

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const u8) -> *mut u8 {
    unsafe {
        static mut VALUE: [u8; 256] = [0; 256];
        let got = GetEnvironmentVariableA(name, (&raw mut VALUE) as *mut u8, 255);
        if got == 0 {
            core::ptr::null_mut()
        } else {
            (&raw mut VALUE) as *mut u8
        }
    }
}

/// Refused rather than accepted and dropped. A program setting a
/// variable and then reading it back would otherwise get a surprise at
/// the second step instead of the first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _putenv(_entry: *const u8) -> i32 { -1 }

// ---- what runs before main -------------------------------------------
//
// A Microsoft C runtime does a good deal before a program's own code
// sees anything, and a program linked against one calls every function
// below during that. None of them do much; all of them have to exist, or
// the program stops before it starts and the fault points at startup
// code it did not write.

/// Where `errno` lives. A function, not a variable, because the real one
/// is per-thread and a program takes the address and dereferences it.
static mut ERRNO: i32 = 0;

pub const ENOENT: i32 = 2;
pub const ENAMETOOLONG: i32 = 38;
pub const EBADF: i32 = 9;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const EEXIST: i32 = 17;
pub const EINVAL: i32 = 22;

/// Records why something failed, and hands back what the caller should
/// return.
///
/// Nothing set `errno` at all, which cost real legibility: `cat NOPE.TXT`
/// printed `cat: can't open 'NOPE.TXT'` with no reason, because the
/// reason comes from `strerror(errno)` and errno was zero. A program that
/// cannot say *why* something failed is a program whose output has to be
/// guessed at - and this project spent an evening on exactly that when
/// every error message came out empty for a different reason.
fn failed<T>(code: i32, answer: T) -> T {
    unsafe { ERRNO = code };
    answer
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _errno() -> *mut i32 {
    (&raw mut ERRNO) as *mut i32
}

/// One byte per character, which is what the single code page here
/// means. A program reads this to decide whether a character can span
/// bytes.
static MB_CUR_MAX: i32 = 1;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ___mb_cur_max_func() -> *mut i32 {
    (&MB_CUR_MAX) as *const i32 as *mut i32
}

/// Console or GUI. Recorded and never read: there is one kind of
/// program here.
#[unsafe(no_mangle)]
pub extern "C" fn _set_app_type(_kind: i32) {}

/// Where a program's math error handler would be registered. Nothing
/// here raises one.
#[unsafe(no_mangle)]
pub extern "C" fn __setusermatherr(_handler: *mut c_void) {}

/// Text or binary mode for the standard streams, which are the same
/// thing here.
#[unsafe(no_mangle)]
pub static _commode: i32 = 0;
#[unsafe(no_mangle)]
pub static _fmode: i32 = 0;

/// Runs a table of initialisers - the mechanism behind C++ static
/// constructors and `#pragma init_seg`. A null entry is a hole to skip
/// rather than the end, which is the detail that matters: stopping at
/// the first null leaves the rest of a program's static objects
/// unconstructed, and it will not say so.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _initterm(from: *const *const c_void, to: *const *const c_void) {
    unsafe {
        let mut at = from;
        while at < to {
            let f = *at;
            if !f.is_null() {
                let call: extern "C" fn() = core::mem::transmute(f);
                call();
            }
            at = at.add(1);
        }
    }
}

/// The same, for initialisers that report failure. A non-zero result
/// stops the sequence, because what follows may depend on what failed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _initterm_e(
    from: *const *const c_void,
    to: *const *const c_void,
) -> i32 {
    unsafe {
        let mut at = from;
        while at < to {
            let f = *at;
            if !f.is_null() {
                let call: extern "C" fn() -> i32 = core::mem::transmute(f);
                let bad = call();
                if bad != 0 {
                    return bad;
                }
            }
            at = at.add(1);
        }
    }
    0
}

/// How a C runtime reports that it has given up before `main` - a bad
/// command line, a failed initialisation. It never returns, and a
/// program reaching it is already over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _amsg_exit(code: i32) -> ! {
    unsafe {
        let f = standard_streams().add(2);
        let message = b"the C runtime gave up before main\n";
        for &b in message {
            file_write_byte(f, b);
        }
        ExitProcess(code as u32)
    }
}

/// Runs what `atexit` registered, without ending the process. There is
/// nothing registered, because `atexit` keeps nothing.
#[unsafe(no_mangle)]
pub extern "C" fn _cexit() {}

#[unsafe(no_mangle)]
pub extern "C" fn _c_exit() {}

/// Accepted and dropped, with the reason stated: handlers run when a
/// process ends normally, and `ExitProcess` here does not come back
/// through this library. What they would have done is flush buffers that
/// were never buffered.
#[unsafe(no_mangle)]
pub extern "C" fn atexit(_handler: *mut c_void) -> i32 { 0 }

#[unsafe(no_mangle)]
pub extern "C" fn _onexit(handler: *mut c_void) -> *mut c_void { handler }

/// The arguments, as the old startup entry point asks for them.
///
/// A program using this rather than `GetCommandLine` wants them already
/// split. The command line is split here on spaces, which is not the
/// rule Microsoft's runtime uses - quoting and backslash escapes are a
/// specification of their own - and a program given a path with a space
/// in it will see two arguments. Stated rather than hidden.
static mut ARG_POINTERS: [*mut u8; 32] = [core::ptr::null_mut(); 32];
static mut ARG_STORAGE: [u8; 1024] = [0; 1024];

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCommandLineA() -> *const u8;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __getmainargs(
    argc: *mut i32,
    argv: *mut *mut *mut u8,
    env: *mut *mut *mut u8,
    _wildcard: i32,
    _startinfo: *mut c_void,
) -> i32 {
    unsafe {
        let line = GetCommandLineA();
        let n = len(line).min(1022);
        let store = (&raw mut ARG_STORAGE) as *mut u8;
        memcpy(store, line, n);
        *store.add(n) = 0;

        // Split on spaces, except inside double quotes.
        //
        // Windows hands a program one string and leaves the splitting to
        // the runtime, which is why two programs can disagree about the
        // same line. A quoted run is one argument - that is the only
        // rule that matters here and the one that was missing: without
        // it `ash -c "echo one two"` reached the shell as three
        // arguments and the script was the word `echo`.
        //
        // Not implemented: a backslash before a quote, and the rule
        // about runs of backslashes before one. Nothing here produces
        // either, and a half-right version of that rule is worse than a
        // stated absence.
        let pointers = (&raw mut ARG_POINTERS) as *mut *mut u8;
        let mut count = 0usize;
        let mut i = 0usize;
        while i < n && count < 31 {
            while i < n && *store.add(i) == b' ' {
                *store.add(i) = 0;
                i += 1;
            }
            if i >= n {
                break;
            }
            if *store.add(i) == b'"' {
                // The opening quote is overwritten so the argument
                // starts after it, and the closing one becomes the
                // terminator.
                *store.add(i) = 0;
                i += 1;
                *pointers.add(count) = store.add(i);
                count += 1;
                while i < n && *store.add(i) != b'"' {
                    i += 1;
                }
                if i < n {
                    *store.add(i) = 0;
                    i += 1;
                }
                continue;
            }
            *pointers.add(count) = store.add(i);
            count += 1;
            while i < n && *store.add(i) != b' ' {
                i += 1;
            }
        }
        *pointers.add(count) = core::ptr::null_mut();

        if !argc.is_null() {
            *argc = count as i32;
        }
        if !argv.is_null() {
            *argv = pointers;
        }
        if !env.is_null() {
            // The array itself, not the address of the variable holding
            // it. Handing back `&_environ` gave a program an array whose
            // first element was a pointer to a pointer.
            *env = _environ;
        }

        // The same three as globals, because a program reads them
        // directly rather than only through the arguments here. They are
        // exported data, and a program that imports `__argv` gets the
        // address of this variable - so it has to hold the array by the
        // time anything looks.
        //
        // Leaving them unset is what faulted `busybox ash`: it reads
        // `__argv` through a getter, indexes it, and writes through the
        // result. `__argv` was null, so `__argv[0]` was read from the
        // null page and the store went to address zero.
        __argc = count as i32;
        __argv = pointers;
        __initenv = _environ;
        0
    }
}

#[unsafe(no_mangle)]
pub static mut __argc: i32 = 0;
#[unsafe(no_mangle)]
pub static mut __argv: *mut *mut u8 = core::ptr::null_mut();
#[unsafe(no_mangle)]
pub static mut __initenv: *mut *mut u8 = core::ptr::null_mut();

/// Structured exception handling, which this does not have.
///
/// The real one walks unwind tables to find a handler. A program reaches
/// it only when something has already gone wrong, and there is nothing
/// here that could carry on afterwards - the kernel stops a program that
/// faults. Returning "keep searching" is the honest answer: no handler
/// was found here.
#[unsafe(no_mangle)]
pub extern "C" fn __C_specific_handler(
    _record: *mut c_void,
    _frame: *mut c_void,
    _context: *mut c_void,
    _dispatch: *mut c_void,
) -> i32 {
    // ExceptionContinueSearch.
    1
}

/// Signals, which do not exist. Registering one succeeds and it will
/// never be raised; refusing would stop a program that only wanted to be
/// tidy about being interrupted.
#[unsafe(no_mangle)]
pub extern "C" fn signal(_number: i32, handler: *mut c_void) -> *mut c_void {
    handler
}

#[unsafe(no_mangle)]
pub extern "C" fn raise(_number: i32) -> i32 { 0 }

/// `strerror`, for the handful of numbers anything here produces.
#[unsafe(no_mangle)]
pub extern "C" fn strerror(number: i32) -> *const u8 {
    // The text the C runtime uses, capital and all, because a program
    // prints it straight into a message beside its own words and a
    // lowercase one reads as part of the sentence rather than as the
    // reason.
    match number {
        0 => b"No error\0".as_ptr(),
        ENOENT => b"No such file or directory\0".as_ptr(),
        EBADF => b"Bad file descriptor\0".as_ptr(),
        ENOMEM => b"Not enough space\0".as_ptr(),
        EACCES => b"Permission denied\0".as_ptr(),
        EEXIST => b"File exists\0".as_ptr(),
        EINVAL => b"Invalid argument\0".as_ptr(),
        21 => b"Is a directory\0".as_ptr(),
        28 => b"No space left on device\0".as_ptr(),
        32 => b"Broken pipe\0".as_ptr(),
        _ => b"Unknown error\0".as_ptr(),
    }
}

/// `struct lconv`, the "C" locale's, in the full layout the UCRT header
/// declares.
///
/// It was the first five fields only, which is all a program formatting
/// a number reads - until one reads a sixth. `localeconv` hands out a
/// pointer to the whole structure, so a program asking for
/// `mon_thousands_sep` or `frac_digits` read past the end of this one
/// into whatever static followed it. Every field is here now, with the
/// values the standard gives the "C" locale: "." for the decimal point,
/// empty strings for the rest, and `CHAR_MAX` - "not available" - for
/// every number. The wide copies at the end are the UCRT's additions.
#[repr(C)]
pub struct Lconv {
    pub decimal_point: *const u8,
    pub thousands_sep: *const u8,
    pub grouping: *const u8,
    pub int_curr_symbol: *const u8,
    pub currency_symbol: *const u8,
    pub mon_decimal_point: *const u8,
    pub mon_thousands_sep: *const u8,
    pub mon_grouping: *const u8,
    pub positive_sign: *const u8,
    pub negative_sign: *const u8,
    pub int_frac_digits: u8,
    pub frac_digits: u8,
    pub p_cs_precedes: u8,
    pub p_sep_by_space: u8,
    pub n_cs_precedes: u8,
    pub n_sep_by_space: u8,
    pub p_sign_posn: u8,
    pub n_sign_posn: u8,
    pub w_decimal_point: *const u16,
    pub w_thousands_sep: *const u16,
    pub w_int_curr_symbol: *const u16,
    pub w_currency_symbol: *const u16,
    pub w_mon_decimal_point: *const u16,
    pub w_mon_thousands_sep: *const u16,
    pub w_positive_sign: *const u16,
    pub w_negative_sign: *const u16,
}

static EMPTY: [u8; 1] = [0];
static POINT: [u8; 2] = [b'.', 0];
static WIDE_EMPTY: [u16; 1] = [0];
static WIDE_POINT: [u16; 2] = [b'.' as u16, 0];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn localeconv() -> *mut Lconv {
    // `CHAR_MAX`: the standard's "this locale does not say".
    const UNSAID: u8 = 127;
    static mut LOCALE: Lconv = Lconv {
        decimal_point: core::ptr::null(),
        thousands_sep: core::ptr::null(),
        grouping: core::ptr::null(),
        int_curr_symbol: core::ptr::null(),
        currency_symbol: core::ptr::null(),
        mon_decimal_point: core::ptr::null(),
        mon_thousands_sep: core::ptr::null(),
        mon_grouping: core::ptr::null(),
        positive_sign: core::ptr::null(),
        negative_sign: core::ptr::null(),
        int_frac_digits: UNSAID,
        frac_digits: UNSAID,
        p_cs_precedes: UNSAID,
        p_sep_by_space: UNSAID,
        n_cs_precedes: UNSAID,
        n_sep_by_space: UNSAID,
        p_sign_posn: UNSAID,
        n_sign_posn: UNSAID,
        w_decimal_point: core::ptr::null(),
        w_thousands_sep: core::ptr::null(),
        w_int_curr_symbol: core::ptr::null(),
        w_currency_symbol: core::ptr::null(),
        w_mon_decimal_point: core::ptr::null(),
        w_mon_thousands_sep: core::ptr::null(),
        w_positive_sign: core::ptr::null(),
        w_negative_sign: core::ptr::null(),
    };
    unsafe {
        let p = &raw mut LOCALE;
        let e = EMPTY.as_ptr();
        let we = WIDE_EMPTY.as_ptr();
        (*p).decimal_point = POINT.as_ptr();
        (*p).thousands_sep = e;
        (*p).grouping = e;
        (*p).int_curr_symbol = e;
        (*p).currency_symbol = e;
        (*p).mon_decimal_point = e;
        (*p).mon_thousands_sep = e;
        (*p).mon_grouping = e;
        (*p).positive_sign = e;
        (*p).negative_sign = e;
        (*p).w_decimal_point = WIDE_POINT.as_ptr();
        (*p).w_thousands_sep = we;
        (*p).w_int_curr_symbol = we;
        (*p).w_currency_symbol = we;
        (*p).w_mon_decimal_point = we;
        (*p).w_mon_thousands_sep = we;
        (*p).w_positive_sign = we;
        (*p).w_negative_sign = we;
        p
    }
}

// ---- things that need something this system has not got --------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _pipe(fds: *mut i32, _size: u32, _mode: i32) -> i32 {
    unsafe {
        if fds.is_null() {
            return -1;
        }
        let mut read_end = core::ptr::null_mut();
        let mut write_end = core::ptr::null_mut();
        if CreatePipe(&mut read_end, &mut write_end, core::ptr::null_mut(), 0) == 0 {
            return -1;
        }
        // Each end gets a descriptor, because this interface deals in
        // descriptors and the rest of this library looks a handle up by
        // one. The requested size is ignored: the pipe's capacity is
        // the kernel's and a program cannot choose it.
        let r = descriptor_for(read_end);
        let w = descriptor_for(write_end);
        if r < 0 || w < 0 {
            CloseHandle(read_end);
            CloseHandle(write_end);
            return -1;
        }
        *fds = r;
        *fds.add(1) = w;
        0
    }
}


#[unsafe(no_mangle)]
pub unsafe extern "C" fn _spawnve(
    mode: i32, path: *const u8, argv: *const *const u8, _env: *const *const u8,
) -> isize {
    unsafe {
        if path.is_null() || argv.is_null() {
            return -1;
        }
        // Windows takes one command line, not an argument array, so the
        // array has to be joined back into one. A word containing a
        // space is quoted; nothing here escapes an embedded quote,
        // which is a gap and is a gap in the other direction too - the
        // program on the far side splits the line with its own rules.
        let mut line = [0u8; 512];
        let mut at = 0usize;
        let mut i = 0usize;
        while !(*argv.add(i)).is_null() {
            let word = *argv.add(i);
            let n = len(word);
            let spaced = {
                let mut k = 0;
                let mut found = false;
                while k < n {
                    if *word.add(k) == b' ' {
                        found = true;
                        break;
                    }
                    k += 1;
                }
                found
            };
            let needed = n + if spaced { 2 } else { 0 } + if i > 0 { 1 } else { 0 };
            if at + needed + 1 >= line.len() {
                break;
            }
            if i > 0 {
                line[at] = b' ';
                at += 1;
            }
            if spaced {
                line[at] = b'"';
                at += 1;
            }
            let mut k = 0;
            while k < n {
                line[at] = *word.add(k);
                at += 1;
                k += 1;
            }
            if spaced {
                line[at] = b'"';
                at += 1;
            }
            i += 1;
        }
        line[at] = 0;

        let mut info = ProcessInformation {
            process: core::ptr::null_mut(),
            thread: core::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        // A STARTUPINFO with nothing chosen but its size.
        let mut startup = [104u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if CreateProcessA(
            path, line.as_ptr(), core::ptr::null_mut(), core::ptr::null_mut(),
            0, 0, core::ptr::null_mut(), core::ptr::null(),
            startup.as_mut_ptr() as *mut c_void, &mut info,
        ) == 0
        {
            return -1;
        }

        // The thread's handle is nobody's to keep; kernel32's handles are
        // places in a table now, and one left open is held for good.
        CloseHandle(info.thread);
        // P_WAIT is zero and means "wait and give me the exit code".
        // Everything else means "do not wait and give me a handle" - the
        // process's, which the caller closes (or `_cwait`s on).
        const P_WAIT: i32 = 0;
        if mode != P_WAIT {
            return info.process as isize;
        }
        WaitForSingleObject(info.process, 0xFFFF_FFFF);
        let mut code = 0u32;
        GetExitCodeProcess(info.process, &mut code);
        CloseHandle(info.process);
        code as isize
    }
}

/// The same with the environment left to be inherited, which is what it
/// would be either way - nothing here passes one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _spawnv(mode: i32, path: *const u8, argv: *const *const u8) -> isize {
    unsafe { _spawnve(mode, path, argv, core::ptr::null()) }
}

/// A single character, unbuffered, which the console does not offer -
/// reading is by the line. Returning end of file is what a program
/// should see for input it cannot have.
#[unsafe(no_mangle)]
pub extern "C" fn _getch() -> i32 { -1 }

#[unsafe(no_mangle)]
pub extern "C" fn _getche() -> i32 { -1 }

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fullpath(into: *mut u8, name: *const u8, size: usize) -> *mut u8 {
    unsafe {
        // There is one directory, so a name is already its own full
        // path. Copying rather than refusing, because a program that
        // cannot resolve a path often stops.
        if name.is_null() {
            return core::ptr::null_mut();
        }
        let n = len(name);
        // A null buffer means "allocate one", the same extension
        // `_getcwd` has and for the same callers. Returning null instead
        // is what made `busybox ls` print an empty filename: its
        // `realpath` is this with a null buffer, and the null came back
        // as the name of the directory it then tried to open.
        let into = if into.is_null() {
            let p = malloc(n + 1) as *mut u8;
            if p.is_null() {
                return core::ptr::null_mut();
            }
            p
        } else {
            if n + 1 > size {
                return core::ptr::null_mut();
            }
            into
        };
        memcpy(into, name, n + 1);
        into
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mktemp(pattern: *mut u8) -> *mut u8 {
    unsafe {
        // The trailing XXXXXX replaced by something from the clock.
        // Not unique in the sense the interface promises - two calls in
        // the same tick collide - and good enough for one program making
        // one scratch file.
        let n = len(pattern);
        if n < 6 {
            return core::ptr::null_mut();
        }
        let mut seed = 0i64;
        _time64(&mut seed);
        let mut v = seed as u64 ^ (rand() as u64) << 16;
        for i in (n - 6)..n {
            *pattern.add(i) = b'a' + (v % 26) as u8;
            v /= 26;
        }
        pattern
    }
}

// ---- the heap's other half -------------------------------------------

/// Absent until now, which was a real gap and not a missing export: a
/// program could allocate and never release. Long-running programs grew
/// until the heap ran out.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(mem: *mut c_void) {
    unsafe {
        if !mem.is_null() {
            HeapFree(core::ptr::null_mut(), 0, mem);
        }
    }
}

// ---- seeking a stream ------------------------------------------------

const SEEK_SET: i32 = 0;
const SEEK_CUR: i32 = 1;
const SEEK_END: i32 = 2;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseek(f: *mut FileHandle, offset: i32, from: i32) -> i32 {
    unsafe { fseeko(f, offset as i64, from) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseeko(f: *mut FileHandle, offset: i64, from: i32) -> i32 {
    unsafe {
        if f.is_null() || (*f).flag & FLAG_OPEN == 0 || (*f).flag & FLAG_CONSOLE != 0 {
            return -1;
        }
        // A character put back by `ungetc` is at the old position and
        // means nothing at the new one.
        (*f).charbuf = -1;
        (*f).flag &= !FLAG_EOF;
        if SetFilePointerEx(stream_handle(f), offset, core::ptr::null_mut(), from as u32) == 0 {
            return -1;
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftell(f: *mut FileHandle) -> i32 {
    unsafe { ftello(f) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftello(f: *mut FileHandle) -> i64 {
    unsafe {
        if f.is_null() || (*f).flag & FLAG_OPEN == 0 || (*f).flag & FLAG_CONSOLE != 0 {
            return -1;
        }
        let mut now = 0i64;
        if SetFilePointerEx(stream_handle(f), 0, &mut now, SEEK_CUR as u32) == 0 {
            return -1;
        }
        // What `ungetc` holds is a byte the caller has not consumed, so
        // the position it should see is one earlier.
        if (*f).charbuf >= 0 { now - 1 } else { now }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewind(f: *mut FileHandle) {
    unsafe {
        fseeko(f, 0, SEEK_SET);
        if !f.is_null() {
            (*f).flag &= !(FLAG_EOF | FLAG_ERROR);
        }
    }
}

/// Wraps a descriptor a program already has in a stream. The two tables
/// now hold the same handle twice, so closing either closes the file and
/// the other is left pointing at nothing - the same hazard `_dup` has
/// here, and for the same reason.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fdopen(descriptor: i32, mode: *const u8) -> *mut FileHandle {
    unsafe {
        let handle = handle_for(descriptor);
        if handle.is_null() {
            return core::ptr::null_mut();
        }
        if (0..=2).contains(&descriptor) {
            return standard_streams().add(descriptor as usize);
        }
        let Some(f) = free_slot() else { return core::ptr::null_mut() };
        let writing = !strpbrk(mode, b"wa+\0".as_ptr()).is_null();
        let _ = handle;
        (*f).file = descriptor;
        (*f).charbuf = -1;
        (*f).cnt = 0;
        (*f).flag = if writing { FLAG_WRITE } else { FLAG_READ };
        f
    }
}

/// The hook `getc` expands to when its buffer is empty. There are no
/// buffers here, so this is a one-byte read - which is what the macro
/// wanted, only slower.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _filbuf(f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() {
            return -1;
        }
        // Held at zero for the same reason `_flsbuf` does it: the macro
        // has already decremented it to -1 and will keep going down
        // otherwise.
        (*f).cnt = 0;
        (*f).ptr = core::ptr::null_mut();
        let mut b = 0u8;
        if fread(&mut b, 1, 1, f) == 1 { b as i32 } else { -1 }
    }
}

// ---- stat ------------------------------------------------------------

/// `struct _stat64`, laid out as the C runtime declares it. A program
/// reads `st_mode` to tell a file from a directory and `st_size` to know
/// how much to read; the rest it mostly prints.
#[repr(C)]
pub struct Stat64 {
    pub device: u32,
    pub inode: u16,
    pub mode: u16,
    pub links: i16,
    pub user: i16,
    pub group: i16,
    pub rdevice: u32,
    pub size: i64,
    pub accessed: i64,
    pub modified: i64,
    pub created: i64,
}

const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

unsafe fn fill_stat(into: *mut Stat64, mode: u16, size: i64) {
    unsafe {
        core::ptr::write_bytes(into as *mut u8, 0, core::mem::size_of::<Stat64>());
        (*into).mode = mode | 0o666;
        (*into).links = 1;
        (*into).size = size;
        // The three times stay zero. There is no stored timestamp to
        // report, and a made-up one is worse than an obvious zero - a
        // program comparing two of them would get a wrong answer rather
        // than no answer.
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fstat64(descriptor: i32, into: *mut Stat64) -> i32 {
    unsafe {
        if into.is_null() {
            return -1;
        }
        let handle = handle_for(descriptor);
        if handle.is_null() {
            return -1;
        }
        let mut high = 0u32;
        let low = GetFileSize(handle, &mut high);
        let size = if low == u32::MAX { 0 } else { low as i64 | ((high as i64) << 32) };
        fill_stat(into, S_IFREG, size);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _stat64(name: *const u8, into: *mut Stat64) -> i32 {
    unsafe {
        if name.is_null() || into.is_null() {
            return -1;
        }
        let attributes = GetFileAttributesA(name);
        if attributes == u32::MAX {
            return failed(ENOENT, -1);
        }
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            fill_stat(into, S_IFDIR, 0);
            return 0;
        }
        // The size needs the file open, because the only call that
        // reports it takes a handle.
        let descriptor = _open(name, O_RDONLY);
        if descriptor < 0 {
            fill_stat(into, S_IFREG, 0);
            return 0;
        }
        let result = _fstat64(descriptor, into);
        _close(descriptor);
        result
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _stat32(name: *const u8, into: *mut Stat64) -> i32 {
    unsafe { _stat64(name, into) }
}

// ---- renaming --------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename(from: *const u8, to: *const u8) -> i32 {
    unsafe { if MoveFileExA(from, to, 0) != 0 { 0 } else { failed(ENOENT, -1) } }
}

#[unsafe(no_mangle)]
pub extern "C" fn _getpid() -> i32 {
    unsafe { GetCurrentProcessId() as i32 }
}

/// The name the compiler's own startup uses for `_set_app_type`. Two
/// names, one function, because which one a program imports depends on
/// which runtime version it was built against.
#[unsafe(no_mangle)]
pub extern "C" fn __set_app_type(kind: i32) {
    _set_app_type(kind);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _iob_func() -> *mut FileHandle {
    unsafe { standard_streams() }
}

// ---- the calendar ----------------------------------------------------
//
// Five functions need to turn a count of seconds into a date and back,
// and none of them can be written without this. It is worth doing
// properly rather than stubbing, because a program that formats a wrong
// date looks like it worked.
//
// The conversion is Howard Hinnant's: shift the year so it begins in
// March, which puts the leap day at the end where it does not disturb
// the month lengths, count whole 400-year eras, and index inside one.
// It is exact for every date in range and has no table of month lengths
// and no special case for February.

#[repr(C)]
pub struct Tm {
    pub sec: i32,
    pub min: i32,
    pub hour: i32,
    pub mday: i32,
    /// Months since January, so 0 to 11 - not the month number.
    pub mon: i32,
    /// Years since 1900, which is the part that surprises people.
    pub year: i32,
    pub wday: i32,
    pub yday: i32,
    pub isdst: i32,
}

/// Days since 1970-01-01 for a year, month (1-12) and day.
fn days_from_civil(mut y: i64, m: i64, d: i64) -> i64 {
    y -= (m <= 2) as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let year_of_era = y - era * 400; // 0..399
    let day_of_year = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1; // 0..365
    let day_of_era =
        year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year; // 0..146096
    era * 146097 + day_of_era - 719468
}

/// The inverse: year, month (1-12), day from days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let day_of_era = z - era * 146097; // 0..146096
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524
        - day_of_era / 146096)
        / 365; // 0..399
    let y = year_of_era + era * 400;
    let day_of_year =
        day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100); // 0..365
    let mp = (5 * day_of_year + 2) / 153; // 0..11, March-based
    let d = day_of_year - (153 * mp + 2) / 5 + 1; // 1..31
    let m = mp + if mp < 10 { 3 } else { -9 }; // 1..12
    (y + (m <= 2) as i64, m, d)
}

/// One `tm` handed back by reference, which is what these functions
/// promise and why calling two of them in one `printf` loses the first.
static mut BROKEN_DOWN: Tm = Tm {
    sec: 0, min: 0, hour: 0, mday: 1, mon: 0, year: 70,
    wday: 4, yday: 0, isdst: 0,
};

unsafe fn break_down(seconds: i64, into: *mut Tm) {
    unsafe {
        // Floor division, so dates before 1970 do not round towards zero
        // and land a day late.
        let mut days = seconds.div_euclid(86_400);
        let rest = seconds.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        (*into).sec = (rest % 60) as i32;
        (*into).min = (rest / 60 % 60) as i32;
        (*into).hour = (rest / 3600) as i32;
        (*into).mday = d as i32;
        (*into).mon = (m - 1) as i32;
        (*into).year = (y - 1900) as i32;
        // 1970-01-01 was a Thursday, which is why the shift is four.
        (*into).wday = (days.rem_euclid(7) + 4).rem_euclid(7) as i32;
        (*into).yday = (days - days_from_civil(y, 1, 1)) as i32;
        (*into).isdst = 0;
        days = 0;
        let _ = days;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _gmtime64(when: *const i64) -> *mut Tm {
    unsafe {
        if when.is_null() {
            return core::ptr::null_mut();
        }
        let into = &raw mut BROKEN_DOWN;
        break_down(*when, into);
        into
    }
}

/// Local time, which here is the same as UTC: nothing on this system
/// knows what zone it is in, and inventing an offset would put every
/// timestamp a few hours out with no way for a program to tell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _localtime64(when: *const i64) -> *mut Tm {
    unsafe { _gmtime64(when) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _gmtime32(when: *const i32) -> *mut Tm {
    unsafe {
        if when.is_null() {
            return core::ptr::null_mut();
        }
        let wide = *when as i64;
        _gmtime64(&wide)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _localtime32(when: *const i32) -> *mut Tm {
    unsafe { _gmtime32(when) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mktime64(from: *mut Tm) -> i64 {
    unsafe {
        if from.is_null() {
            return -1;
        }
        // Fields outside their range are normalised, which is the whole
        // reason to call this rather than do the arithmetic: adding 40
        // to `mday` and calling it is how a program says "forty days
        // from now".
        let months = (*from).year as i64 * 12 + (*from).mon as i64;
        let year = 1900 + months.div_euclid(12);
        let month = months.rem_euclid(12) + 1;
        let seconds = days_from_civil(year, month, (*from).mday as i64) * 86_400
            + (*from).hour as i64 * 3600
            + (*from).min as i64 * 60
            + (*from).sec as i64;
        // Written back, normalised, as the interface requires.
        break_down(seconds, from);
        seconds
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mktime32(from: *mut Tm) -> i32 {
    unsafe { _mktime64(from) as i32 }
}

const DAY_NAMES: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
const MONTH_NAMES: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun",
    b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];
const DAY_FULL: [&[u8]; 7] = [
    b"Sunday", b"Monday", b"Tuesday", b"Wednesday", b"Thursday", b"Friday", b"Saturday",
];
const MONTH_FULL: [&[u8]; 12] = [
    b"January", b"February", b"March", b"April", b"May", b"June",
    b"July", b"August", b"September", b"October", b"November", b"December",
];

/// The 26-character line `ctime` and `asctime` produce, in one buffer
/// the caller does not own - the same hazard as `_gmtime64`'s `tm`.
static mut TIME_LINE: [u8; 32] = [0; 32];

unsafe fn two(into: *mut u8, at: usize, value: i32, pad: u8) {
    unsafe {
        let v = value.rem_euclid(100);
        into.add(at).write(if v < 10 && pad == b' ' && at == 8 {
            b' '
        } else {
            b'0' + (v / 10) as u8
        });
        into.add(at + 1).write(b'0' + (v % 10) as u8);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn asctime(from: *const Tm) -> *mut u8 {
    unsafe {
        let out = &raw mut TIME_LINE as *mut u8;
        if from.is_null() {
            out.write(0);
            return out;
        }
        let t = &*from;
        let day = DAY_NAMES[(t.wday.rem_euclid(7)) as usize];
        let month = MONTH_NAMES[(t.mon.rem_euclid(12)) as usize];
        for i in 0..3 {
            out.add(i).write(day[i]);
            out.add(4 + i).write(month[i]);
        }
        out.add(3).write(b' ');
        out.add(7).write(b' ');
        two(out, 8, t.mday, b' ');
        out.add(10).write(b' ');
        two(out, 11, t.hour, b'0');
        out.add(13).write(b':');
        two(out, 14, t.min, b'0');
        out.add(16).write(b':');
        two(out, 17, t.sec, b'0');
        out.add(19).write(b' ');
        let year = 1900 + t.year;
        two(out, 20, year / 100, b'0');
        two(out, 22, year, b'0');
        out.add(24).write(b'\n');
        out.add(25).write(0);
        out
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ctime64(when: *const i64) -> *mut u8 {
    unsafe { asctime(_gmtime64(when)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ctime32(when: *const i32) -> *mut u8 {
    unsafe { asctime(_gmtime32(when)) }
}

/// `strftime`. Every conversion a program here has asked for, and `%`
/// followed by anything else copied through unchanged so an unknown one
/// shows up in the output rather than vanishing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strftime(
    into: *mut u8, size: usize, format: *const u8, from: *const Tm,
) -> usize {
    unsafe {
        if into.is_null() || size == 0 || format.is_null() || from.is_null() {
            if !into.is_null() && size > 0 {
                into.write(0);
            }
            return 0;
        }
        let t = &*from;
        let mut out = 0usize;
        let mut put = |b: u8| -> bool {
            if out + 1 >= size {
                return false;
            }
            into.add(out).write(b);
            out += 1;
            true
        };
        let mut text = |s: &[u8], f: &mut dyn FnMut(u8) -> bool| -> bool {
            for &b in s {
                if !f(b) {
                    return false;
                }
            }
            true
        };
        let mut number = |value: i64, width: usize, pad: u8,
                          f: &mut dyn FnMut(u8) -> bool| -> bool {
            let mut digits = [0u8; 20];
            let negative = value < 0;
            let mut v = value.unsigned_abs();
            let mut n = 0;
            loop {
                digits[n] = b'0' + (v % 10) as u8;
                v /= 10;
                n += 1;
                if v == 0 {
                    break;
                }
            }
            if negative && !f(b'-') {
                return false;
            }
            while n < width {
                if !f(pad) {
                    return false;
                }
                n += 1;
            }
            for i in (0..n.min(digits.len())).rev() {
                if digits[i] != 0 && !f(digits[i]) {
                    return false;
                }
            }
            true
        };

        let mut at = 0usize;
        'format: loop {
            let c = *format.add(at);
            if c == 0 {
                break;
            }
            at += 1;
            if c != b'%' {
                if !put(c) {
                    break;
                }
                continue;
            }
            let spec = *format.add(at);
            if spec == 0 {
                put(b'%');
                break;
            }
            at += 1;
            let ok = match spec {
                b'%' => put(b'%'),
                b'n' => put(b'\n'),
                b't' => put(b'\t'),
                b'a' => text(DAY_NAMES[t.wday.rem_euclid(7) as usize], &mut put),
                b'A' => text(DAY_FULL[t.wday.rem_euclid(7) as usize], &mut put),
                b'b' | b'h' => text(MONTH_NAMES[t.mon.rem_euclid(12) as usize], &mut put),
                b'B' => text(MONTH_FULL[t.mon.rem_euclid(12) as usize], &mut put),
                b'd' => number(t.mday as i64, 2, b'0', &mut put),
                b'e' => number(t.mday as i64, 2, b' ', &mut put),
                b'm' => number(t.mon as i64 + 1, 2, b'0', &mut put),
                b'y' => number((1900 + t.year).rem_euclid(100) as i64, 2, b'0', &mut put),
                b'Y' => number(1900 + t.year as i64, 1, b'0', &mut put),
                b'C' => number((1900 + t.year) as i64 / 100, 2, b'0', &mut put),
                b'H' => number(t.hour as i64, 2, b'0', &mut put),
                b'I' => {
                    let h = t.hour.rem_euclid(12);
                    number(if h == 0 { 12 } else { h } as i64, 2, b'0', &mut put)
                }
                b'M' => number(t.min as i64, 2, b'0', &mut put),
                b'S' => number(t.sec as i64, 2, b'0', &mut put),
                b'j' => number(t.yday as i64 + 1, 3, b'0', &mut put),
                b'p' => text(if t.hour < 12 { b"AM" } else { b"PM" }, &mut put),
                b'u' => number(if t.wday == 0 { 7 } else { t.wday } as i64, 1, b'0', &mut put),
                b'w' => number(t.wday as i64, 1, b'0', &mut put),
                // No zone is known, so the name is the one that says so
                // rather than a guess, and the offset is zero.
                b'Z' => text(b"UTC", &mut put),
                b'z' => text(b"+0000", &mut put),
                b's' => {
                    let months = t.year as i64 * 12 + t.mon as i64;
                    let seconds = days_from_civil(
                        1900 + months.div_euclid(12),
                        months.rem_euclid(12) + 1,
                        t.mday as i64,
                    ) * 86_400
                        + t.hour as i64 * 3600
                        + t.min as i64 * 60
                        + t.sec as i64;
                    number(seconds, 1, b'0', &mut put)
                }
                b'D' => {
                    number(t.mon as i64 + 1, 2, b'0', &mut put)
                        && put(b'/')
                        && number(t.mday as i64, 2, b'0', &mut put)
                        && put(b'/')
                        && number((1900 + t.year).rem_euclid(100) as i64, 2, b'0', &mut put)
                }
                b'F' => {
                    number(1900 + t.year as i64, 4, b'0', &mut put)
                        && put(b'-')
                        && number(t.mon as i64 + 1, 2, b'0', &mut put)
                        && put(b'-')
                        && number(t.mday as i64, 2, b'0', &mut put)
                }
                b'T' => {
                    number(t.hour as i64, 2, b'0', &mut put)
                        && put(b':')
                        && number(t.min as i64, 2, b'0', &mut put)
                        && put(b':')
                        && number(t.sec as i64, 2, b'0', &mut put)
                }
                b'R' => {
                    number(t.hour as i64, 2, b'0', &mut put)
                        && put(b':')
                        && number(t.min as i64, 2, b'0', &mut put)
                }
                b'c' => {
                    let line = asctime(from);
                    let mut i = 0;
                    loop {
                        let b = *line.add(i);
                        if b == 0 || b == b'\n' {
                            break;
                        }
                        if !put(b) {
                            break 'format;
                        }
                        i += 1;
                    }
                    true
                }
                // Unknown: both characters through, so it is visible.
                other => put(b'%') && put(other),
            };
            if !ok {
                break;
            }
        }
        into.add(out.min(size - 1)).write(0);
        out
    }
}

// ---- setjmp and longjmp ----------------------------------------------
//
// The only two functions here that cannot be written in Rust at all.
// They do not call anything and they do not return normally; they save
// and restore the machine. Written as naked functions so the compiler
// adds no prologue to undo.
//
// The layout is the one the Microsoft runtime defines, because a program
// declares `jmp_buf` from its own headers and passes a buffer sized and
// laid out to that. Getting a field in the wrong slot would restore a
// register from the wrong eight bytes, which is the kind of bug that
// looks like memory corruption somewhere else entirely.
//
//   0   frame pointer (unused here, stored as zero)
//   8   rbx      16  rsp      24  rbp      32  rsi      40  rdi
//   48  r12      56  r13      64  r14      72  r15      80  rip
//   88  mxcsr    92  x87 control word
//   96  xmm6 .. 240 xmm15
//
// The vector registers are moved unaligned. The runtime's own buffer is
// declared 16-byte aligned, but a program that puts one inside a packed
// structure or allocates it from a heap with 8-byte alignment would
// fault on an aligned move, and the unaligned form costs nothing on any
// processor this runs on.

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn _setjmp(_buffer: *mut c_void) -> i32 {
    core::arch::naked_asm!(
        "xor eax, eax",
        "mov [rcx], rax",          // frame pointer: not used here
        "mov [rcx + 8], rbx",
        "mov [rcx + 24], rbp",
        "mov [rcx + 32], rsi",
        "mov [rcx + 40], rdi",
        "mov [rcx + 48], r12",
        "mov [rcx + 56], r13",
        "mov [rcx + 64], r14",
        "mov [rcx + 72], r15",
        // The return address is on the stack; rsp is saved as it will be
        // once this returns, which is eight bytes higher.
        "mov rdx, [rsp]",
        "mov [rcx + 80], rdx",
        "lea rdx, [rsp + 8]",
        "mov [rcx + 16], rdx",
        "stmxcsr [rcx + 88]",
        "fnstcw [rcx + 92]",
        "movups [rcx + 96], xmm6",
        "movups [rcx + 112], xmm7",
        "movups [rcx + 128], xmm8",
        "movups [rcx + 144], xmm9",
        "movups [rcx + 160], xmm10",
        "movups [rcx + 176], xmm11",
        "movups [rcx + 192], xmm12",
        "movups [rcx + 208], xmm13",
        "movups [rcx + 224], xmm14",
        "movups [rcx + 240], xmm15",
        "ret",
    )
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn longjmp(_buffer: *mut c_void, _value: i32) -> ! {
    core::arch::naked_asm!(
        // The value first, before rdx is overwritten: zero becomes one,
        // because `setjmp` returning zero has to mean "this is the
        // original call" and nothing else.
        "mov eax, edx",
        "test eax, eax",
        "jnz 2f",
        "mov eax, 1",
        "2:",
        "mov rbx, [rcx + 8]",
        "mov rbp, [rcx + 24]",
        "mov rsi, [rcx + 32]",
        "mov rdi, [rcx + 40]",
        "mov r12, [rcx + 48]",
        "mov r13, [rcx + 56]",
        "mov r14, [rcx + 64]",
        "mov r15, [rcx + 72]",
        "ldmxcsr [rcx + 88]",
        "fnclex",
        "fldcw [rcx + 92]",
        "movups xmm6, [rcx + 96]",
        "movups xmm7, [rcx + 112]",
        "movups xmm8, [rcx + 128]",
        "movups xmm9, [rcx + 144]",
        "movups xmm10, [rcx + 160]",
        "movups xmm11, [rcx + 176]",
        "movups xmm12, [rcx + 192]",
        "movups xmm13, [rcx + 208]",
        "movups xmm14, [rcx + 224]",
        "movups xmm15, [rcx + 240]",
        // The stack and the jump last, and together: rdx holds the
        // address to return to while rsp is being moved, so nothing is
        // read from the stack between the two.
        "mov rdx, [rcx + 80]",
        "mov rsp, [rcx + 16]",
        "jmp rdx",
    )
}

/// The name a program gets when it builds against the newer runtime,
/// where `setjmp` is a macro around this. One function, two names.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn _setjmpex(_buffer: *mut c_void) -> i32 {
    core::arch::naked_asm!("jmp {}", sym _setjmp)
}

// ---- scanning --------------------------------------------------------
//
// `printf`'s mirror, and harder: formatting knows how much it produced,
// scanning has to decide how much of the input belongs to a conversion
// before it converts it, and stop in the right place when it does not.
//
// What is supported: `d i u x X o b` integers with every length
// modifier, `c` characters, `s` whitespace-delimited strings, `[...]`
// and `[^...]` sets with ranges, `f e g a` floating point, `p`
// pointers, `n` the count so far, `%%` a literal percent, a field
// width, and `*` to match without storing. What is not: the locale's
// grouping, wide conversions, and `%m`.

struct Scanner {
    at: *const u8,
    start: *const u8,
}

impl Scanner {
    unsafe fn peek(&self) -> u8 {
        unsafe { *self.at }
    }
    unsafe fn next(&mut self) -> u8 {
        unsafe {
            let c = *self.at;
            if c != 0 {
                self.at = self.at.add(1);
            }
            c
        }
    }
    fn back(&mut self) {
        if self.at > self.start {
            self.at = unsafe { self.at.sub(1) };
        }
    }
    fn consumed(&self) -> usize {
        self.at as usize - self.start as usize
    }
    unsafe fn skip_space(&mut self) {
        unsafe {
            while is_space_byte(*self.at) {
                self.at = self.at.add(1);
            }
        }
    }
}

fn is_space_byte(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

fn digit_value(c: u8) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u32),
        b'a'..=b'z' => Some((c - b'a') as u32 + 10),
        b'A'..=b'Z' => Some((c - b'A') as u32 + 10),
        _ => None,
    }
}

unsafe fn store_integer(into: *mut c_void, width: Width, value: i64) {
    unsafe {
        match width {
            Width::Char => (into as *mut u8).write_unaligned(value as u8),
            Width::Short => (into as *mut u16).write_unaligned(value as u16),
            // `long` is four bytes on Windows, which is the one place
            // this differs from the same code on Linux and the one that
            // would corrupt the four bytes after the target if it were
            // written as eight.
            Width::Int | Width::Long => (into as *mut u32).write_unaligned(value as u32),
            Width::LongLong | Width::Size => (into as *mut u64).write_unaligned(value as u64),
        }
    }
}

/// The core of every `scanf`. Returns how many conversions stored a
/// value, or -1 if the input ended before the first one did.
unsafe fn scan(input: *const u8, format: *const u8, args: &mut Args) -> i32 {
    unsafe {
        let mut s = Scanner { at: input, start: input };
        let mut format_at = 0usize;
        let mut stored = 0i32;
        let mut matched_anything = false;

        loop {
            let f = *format.add(format_at);
            if f == 0 {
                break;
            }
            format_at += 1;

            if is_space_byte(f) {
                // Whitespace in the format matches any amount, none
                // included.
                s.skip_space();
                continue;
            }

            if f != b'%' {
                // A literal has to be there. If it is not, scanning
                // stops - and what has already been stored still counts.
                s.skip_space_if(false);
                if s.peek() == 0 {
                    return if matched_anything { stored } else { -1 };
                }
                if s.next() != f {
                    s.back();
                    return stored;
                }
                matched_anything = true;
                continue;
            }

            // ---- the conversion ----
            let mut suppress = false;
            let mut field = usize::MAX;
            let mut width = Width::Int;

            if *format.add(format_at) == b'*' {
                suppress = true;
                format_at += 1;
            }
            while let Some(d) = digit_value(*format.add(format_at)).filter(|d| *d < 10) {
                if field == usize::MAX {
                    field = 0;
                }
                field = field.saturating_mul(10) + d as usize;
                format_at += 1;
            }
            loop {
                match *format.add(format_at) {
                    b'h' => {
                        width = if width == Width::Short { Width::Char } else { Width::Short };
                        format_at += 1;
                    }
                    b'l' => {
                        width = if width == Width::Long { Width::LongLong } else { Width::Long };
                        format_at += 1;
                    }
                    b'L' | b'j' => {
                        width = Width::LongLong;
                        format_at += 1;
                    }
                    b'z' | b't' => {
                        width = Width::Size;
                        format_at += 1;
                    }
                    // Microsoft's own: I64 and I32.
                    b'I' => {
                        if *format.add(format_at + 1) == b'6' && *format.add(format_at + 2) == b'4'
                        {
                            width = Width::LongLong;
                            format_at += 3;
                        } else if *format.add(format_at + 1) == b'3'
                            && *format.add(format_at + 2) == b'2'
                        {
                            width = Width::Int;
                            format_at += 3;
                        } else {
                            width = Width::LongLong;
                            format_at += 1;
                        }
                    }
                    _ => break,
                }
            }

            let spec = *format.add(format_at);
            if spec == 0 {
                break;
            }
            format_at += 1;

            match spec {
                b'%' => {
                    s.skip_space();
                    if s.next() != b'%' {
                        s.back();
                        return stored;
                    }
                }

                b'n' => {
                    // Not a conversion: it stores the count and does not
                    // consume input, and so does not raise the total.
                    if !suppress {
                        store_integer(args.pointer(), width, s.consumed() as i64);
                    }
                }

                b'c' => {
                    let want = if field == usize::MAX { 1 } else { field };
                    let into = if suppress { core::ptr::null_mut() } else { args.pointer() };
                    let mut got = 0usize;
                    while got < want {
                        let c = s.next();
                        if c == 0 {
                            break;
                        }
                        if !into.is_null() {
                            (into as *mut u8).add(got).write(c);
                        }
                        got += 1;
                    }
                    if got < want {
                        return if stored > 0 || matched_anything { stored } else { -1 };
                    }
                    matched_anything = true;
                    if !suppress {
                        stored += 1;
                    }
                }

                b's' => {
                    s.skip_space();
                    if s.peek() == 0 {
                        return if stored > 0 { stored } else { -1 };
                    }
                    let into = if suppress { core::ptr::null_mut() } else { args.pointer() };
                    let mut got = 0usize;
                    while got < field {
                        let c = s.peek();
                        if c == 0 || is_space_byte(c) {
                            break;
                        }
                        s.next();
                        if !into.is_null() {
                            (into as *mut u8).add(got).write(c);
                        }
                        got += 1;
                    }
                    if !into.is_null() {
                        (into as *mut u8).add(got).write(0);
                    }
                    if got == 0 {
                        return stored;
                    }
                    matched_anything = true;
                    if !suppress {
                        stored += 1;
                    }
                }

                b'[' => {
                    // The set, read out of the format. A `]` first is a
                    // literal `]`, which is the one rule everybody
                    // forgets.
                    let negate = *format.add(format_at) == b'^';
                    if negate {
                        format_at += 1;
                    }
                    let mut set = [false; 256];
                    let mut first = true;
                    loop {
                        let c = *format.add(format_at);
                        if c == 0 {
                            break;
                        }
                        if c == b']' && !first {
                            format_at += 1;
                            break;
                        }
                        first = false;
                        // A range, unless the dash is last.
                        if *format.add(format_at + 1) == b'-'
                            && *format.add(format_at + 2) != b']'
                            && *format.add(format_at + 2) != 0
                        {
                            let to = *format.add(format_at + 2);
                            let (lo, hi) = if c <= to { (c, to) } else { (to, c) };
                            for b in lo..=hi {
                                set[b as usize] = true;
                            }
                            format_at += 3;
                            continue;
                        }
                        set[c as usize] = true;
                        format_at += 1;
                    }
                    let into = if suppress { core::ptr::null_mut() } else { args.pointer() };
                    let mut got = 0usize;
                    while got < field {
                        let c = s.peek();
                        if c == 0 || set[c as usize] == negate {
                            break;
                        }
                        s.next();
                        if !into.is_null() {
                            (into as *mut u8).add(got).write(c);
                        }
                        got += 1;
                    }
                    if !into.is_null() {
                        (into as *mut u8).add(got).write(0);
                    }
                    if got == 0 {
                        return if s.peek() == 0 && stored == 0 { -1 } else { stored };
                    }
                    matched_anything = true;
                    if !suppress {
                        stored += 1;
                    }
                }

                b'd' | b'i' | b'u' | b'x' | b'X' | b'o' | b'b' | b'p' => {
                    s.skip_space();
                    let mut seen = 0usize;
                    let mut negative = false;
                    let mut take = |s: &mut Scanner, seen: &mut usize| -> u8 {
                        if *seen >= field {
                            return 0;
                        }
                        let c = s.next();
                        if c != 0 {
                            *seen += 1;
                        }
                        c
                    };

                    let mut c = take(&mut s, &mut seen);
                    if c == b'+' || c == b'-' {
                        negative = c == b'-';
                        c = take(&mut s, &mut seen);
                    }

                    let mut base: u32 = match spec {
                        b'x' | b'X' | b'p' => 16,
                        b'o' => 8,
                        b'b' => 2,
                        b'i' => 0, // decided by the prefix
                        _ => 10,
                    };
                    // A `0x` or `0b` prefix, where the base allows one.
                    if c == b'0' {
                        let after = s.peek();
                        if (base == 16 || base == 0) && (after == b'x' || after == b'X') {
                            s.next();
                            seen += 2;
                            base = 16;
                            c = take(&mut s, &mut seen);
                        } else if (base == 2 || base == 0) && (after == b'b' || after == b'B') {
                            s.next();
                            seen += 2;
                            base = 2;
                            c = take(&mut s, &mut seen);
                        } else if base == 0 {
                            base = 8;
                            // The leading zero is itself a digit, so a
                            // lone "0" scans as zero rather than failing.
                        }
                    }
                    if base == 0 {
                        base = 10;
                    }

                    let mut value: u64 = 0;
                    let mut digits = 0usize;
                    loop {
                        match digit_value(c).filter(|d| *d < base) {
                            Some(d) => {
                                value = value.wrapping_mul(base as u64).wrapping_add(d as u64);
                                digits += 1;
                            }
                            None => break,
                        }
                        if seen >= field {
                            c = 0;
                            break;
                        }
                        c = take(&mut s, &mut seen);
                    }
                    if c != 0 {
                        s.back();
                    }
                    if digits == 0 {
                        // Nothing numeric was there. What was consumed
                        // looking for it is put back as far as a sign.
                        return if stored > 0 { stored } else { -1 };
                    }
                    matched_anything = true;
                    if !suppress {
                        let signed = if negative {
                            (value as i64).wrapping_neg()
                        } else {
                            value as i64
                        };
                        if spec == b'p' {
                            (args.pointer() as *mut u64).write_unaligned(value);
                        } else {
                            store_integer(args.pointer(), width, signed);
                        }
                        stored += 1;
                    }
                }

                b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                    s.skip_space();
                    let mut seen = 0usize;
                    let mut text = [0u8; 64];
                    let mut n = 0usize;
                    // Collected first, converted after: deciding where
                    // the number ends is the hard part, and `strtod`
                    // already knows how to turn the text into a double.
                    while n + 1 < text.len() && seen < field {
                        let c = s.peek();
                        let ok = match c {
                            b'0'..=b'9' | b'.' => true,
                            b'+' | b'-' => n == 0 || {
                                let p = text[n - 1];
                                p == b'e' || p == b'E'
                            },
                            b'e' | b'E' => n > 0,
                            b'x' | b'X' => n == 1 && text[0] == b'0',
                            b'a'..=b'd' | b'f' | b'A'..=b'D' | b'F' => {
                                // Hex digits, only inside a hex float.
                                n >= 2 && (text[1] | 0x20) == b'x'
                            }
                            b'p' | b'P' => n >= 2 && (text[1] | 0x20) == b'x',
                            _ => false,
                        };
                        if !ok {
                            break;
                        }
                        text[n] = s.next();
                        n += 1;
                        seen += 1;
                    }
                    text[n] = 0;
                    if n == 0 {
                        return if stored > 0 { stored } else { -1 };
                    }
                    let value = strtod(text.as_ptr(), core::ptr::null_mut());
                    matched_anything = true;
                    if !suppress {
                        let into = args.pointer();
                        match width {
                            Width::Int => (into as *mut f32).write_unaligned(value as f32),
                            _ => (into as *mut f64).write_unaligned(value),
                        }
                        stored += 1;
                    }
                }

                _ => {
                    // An unknown conversion. Stopping is the only honest
                    // answer: guessing how wide it is would consume
                    // input that belongs to the next one.
                    return stored;
                }
            }
        }
        stored
    }
}

impl Scanner {
    /// A literal in the format matches the input exactly, except that
    /// the C library skips leading whitespace before most conversions
    /// and not before a literal. Named so the distinction is visible at
    /// the call site rather than implied by its absence.
    fn skip_space_if(&mut self, yes: bool) {
        if yes {
            unsafe { self.skip_space() };
        }
    }
}

impl Args {
    /// Every `scanf` argument is a pointer, so this is the only kind of
    /// read the scanner needs.
    unsafe fn pointer(&mut self) -> *mut c_void {
        unsafe { self.word() as *mut c_void }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sscanf(input: *const u8, format: *const u8, rest: ...) -> i32 {
    unsafe {
        if input.is_null() || format.is_null() {
            return -1;
        }
        let p = &rest as *const _ as *const *const u64;
        scan(input, format, &mut Args(*p))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsscanf(
    input: *const u8, format: *const u8, args: *const u64,
) -> i32 {
    unsafe {
        if input.is_null() || format.is_null() {
            return -1;
        }
        scan(input, format, &mut Args(args))
    }
}

/// The checked-runtime name, which takes a count this does not use -
/// there is nothing here to check it against.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sscanf_s(input: *const u8, format: *const u8, rest: ...) -> i32 {
    unsafe {
        let p = &rest as *const _ as *const *const u64;
        scan(input, format, &mut Args(*p))
    }
}

/// `putc`'s slow path, the twin of `_filbuf`.
///
/// A program's `putc` is a macro: it decrements `_cnt`, and if that is
/// still positive it stores the byte in the buffer itself and never
/// calls anything. `_cnt` is held at zero here, so it always goes
/// negative and always lands in this. Which is the point - there is no
/// buffer for the macro to write into, and if it thought there was it
/// would write into whatever `_ptr` happens to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _flsbuf(c: i32, f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() {
            return -1;
        }
        // Put back where the macro expects to find it, so the next call
        // takes this path too rather than drifting towards a positive
        // count after two billion characters.
        (*f).cnt = 0;
        (*f).ptr = core::ptr::null_mut();
        file_write_byte(f, c as u8);
        if (*f).flag & FLAG_ERROR != 0 { -1 } else { c & 0xFF }
    }
}
