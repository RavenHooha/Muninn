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

use core::ffi::c_void;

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

unsafe fn len(s: *const u8) -> usize {
    unsafe {
        let mut n = 0;
        while *s.add(n) != 0 {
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
unsafe fn parse(s: *const u8, end: *mut *mut u8, mut base: i32) -> (bool, u64, usize) {
    unsafe {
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
            value = value.wrapping_mul(base as u64).wrapping_add(digit as u64);
            any = true;
            i += 1;
        }
        if !end.is_null() {
            // On failure this points at the start, not at where it
            // stopped - which is how a caller tells "no digits" from
            // "the value was zero".
            *end = if any { s.add(i) as *mut u8 } else { s as *mut u8 };
        }
        (negative, value, if any { i } else { 0 })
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
        while (*s.add(i)).is_ascii_digit() {
            whole = whole * 10.0 + (*s.add(i) - b'0') as f64;
            i += 1;
        }
        if *s.add(i) == b'.' {
            i += 1;
            let mut scale = 0.1f64;
            while (*s.add(i)).is_ascii_digit() {
                whole += (*s.add(i) - b'0') as f64 * scale;
                scale *= 0.1;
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
        if negative { -whole } else { whole }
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
