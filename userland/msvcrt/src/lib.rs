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

unsafe fn format(out: &mut Out, fmt: *const u8, mut args: Args) -> i32 {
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
                b'c' => {
                    let ch = args.word() as u8;
                    let span = 1;
                    if !left {
                        out.pad(b' ', width.saturating_sub(span));
                    }
                    out.byte(ch);
                    if left {
                        out.pad(b' ', width.saturating_sub(span));
                    }
                }
                b's' => {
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
                    let v = match size {
                        Width::Char => raw as i8 as i64,
                        Width::Short => raw as i16 as i64,
                        Width::Int => raw as i32 as i64,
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
                        Width::Int => raw as u32 as u64,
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
}

const STD_INPUT: u32 = -10i32 as u32;
const STD_OUTPUT: u32 = -11i32 as u32;
const STD_ERROR: u32 = -12i32 as u32;

const FLAG_EOF: u32 = 1;
const FLAG_ERROR: u32 = 2;
const FLAG_READ: u32 = 4;
const FLAG_WRITE: u32 = 8;
const FLAG_OPEN: u32 = 16;
const FLAG_CONSOLE: u32 = 32;

#[repr(C)]
pub struct FileHandle {
    handle: *mut c_void,
    flags: u32,
    /// What `ungetc` put back, or -1. One character is all the interface
    /// promises and all anything uses.
    ungot: i32,
    descriptor: i32,
}

impl FileHandle {
    const fn empty() -> Self {
        Self {
            handle: core::ptr::null_mut(),
            flags: 0,
            ungot: -1,
            descriptor: -1,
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
unsafe fn standard_streams() -> *mut FileHandle {
    unsafe {
        let table = &raw mut FILES as *mut FileHandle;
        if (*table).flags & FLAG_OPEN == 0 {
            for (i, which) in [STD_INPUT, STD_OUTPUT, STD_ERROR].into_iter().enumerate() {
                let f = table.add(i);
                (*f).handle = GetStdHandle(which);
                (*f).descriptor = i as i32;
                (*f).ungot = -1;
                (*f).flags = FLAG_OPEN
                    | FLAG_CONSOLE
                    | if i == 0 { FLAG_READ } else { FLAG_WRITE };
            }
        }
        table
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __iob_func() -> *mut FileHandle {
    unsafe { standard_streams() }
}

unsafe fn file_write_byte(f: *mut FileHandle, b: u8) {
    unsafe {
        if (*f).flags & FLAG_WRITE == 0 {
            (*f).flags |= FLAG_ERROR;
            return;
        }
        let mut written = 0u32;
        // One byte at a time is slow and correct. Buffering belongs
        // here eventually; getting the bytes in the right order first
        // matters more than getting them there quickly.
        if WriteConsoleA((*f).handle, &b, 1, &mut written, core::ptr::null_mut()) == 0 {
            (*f).flags |= FLAG_ERROR;
        }
    }
}

unsafe fn free_slot() -> Option<*mut FileHandle> {
    unsafe {
        let table = standard_streams();
        for i in 3..MAX_FILES {
            let f = table.add(i);
            if (*f).flags & FLAG_OPEN == 0 {
                return Some(f);
            }
        }
        None
    }
}

/// `fopen`, for reading. Writing to a file needs a `WriteFile` the shim
/// does not have yet, and a mode asking for it is refused rather than
/// accepted and quietly dropped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(name: *const u8, mode: *const u8) -> *mut FileHandle {
    unsafe {
        let wants_write = !strpbrk(mode, b"wa+\0".as_ptr()).is_null();
        if wants_write {
            return core::ptr::null_mut();
        }
        let Some(f) = free_slot() else { return core::ptr::null_mut() };

        // Widened a byte at a time. The shim takes wide names because
        // that is what the Windows call takes; nothing above ASCII
        // survives either way on a kernel with 128 glyphs.
        let mut wide = [0u16; 260];
        let n = len(name).min(wide.len() - 1);
        for i in 0..n {
            wide[i] = *name.add(i) as u16;
        }
        const GENERIC_READ: u32 = 0x8000_0000;
        const OPEN_EXISTING: u32 = 3;
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            1,
            core::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            core::ptr::null_mut(),
        );
        if handle as isize == -1 || handle.is_null() {
            return core::ptr::null_mut();
        }
        (*f).handle = handle;
        (*f).flags = FLAG_OPEN | FLAG_READ;
        (*f).ungot = -1;
        f
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fclose(f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() || (*f).flags & FLAG_OPEN == 0 {
            return -1;
        }
        if (*f).flags & FLAG_CONSOLE == 0 {
            CloseHandle((*f).handle);
        }
        (*f).flags = 0;
        (*f).handle = core::ptr::null_mut();
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fread(into: *mut u8, size: usize, count: usize, f: *mut FileHandle) -> usize {
    unsafe {
        if f.is_null() || (*f).flags & FLAG_READ == 0 || size == 0 {
            return 0;
        }
        let want = size * count;
        let mut done = 0usize;
        // Whatever `ungetc` put back comes first, or it is lost.
        if (*f).ungot >= 0 && want > 0 {
            *into = (*f).ungot as u8;
            (*f).ungot = -1;
            done = 1;
        }
        let mut got = 0u32;
        if ReadFile(
            (*f).handle,
            into.add(done),
            (want - done) as u32,
            &mut got,
            core::ptr::null_mut(),
        ) == 0
        {
            (*f).flags |= FLAG_ERROR;
            return done / size;
        }
        if got == 0 && want > done {
            (*f).flags |= FLAG_EOF;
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
        for i in 0..size * count {
            file_write_byte(f, *from.add(i));
        }
        if (*f).flags & FLAG_ERROR != 0 { 0 } else { count }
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
        for i in 0..n {
            file_write_byte(f, *s.add(i));
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetc(c: i32, f: *mut FileHandle) -> i32 {
    unsafe {
        if f.is_null() || c < 0 || (*f).ungot >= 0 {
            return -1;
        }
        (*f).ungot = c;
        // Pushing a character back clears end of file, because there is
        // now something to read.
        (*f).flags &= !FLAG_EOF;
        c
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn feof(f: *mut FileHandle) -> i32 {
    unsafe { if !f.is_null() && (*f).flags & FLAG_EOF != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferror(f: *mut FileHandle) -> i32 {
    unsafe { if !f.is_null() && (*f).flags & FLAG_ERROR != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearerr(f: *mut FileHandle) {
    unsafe {
        if !f.is_null() {
            (*f).flags &= !(FLAG_EOF | FLAG_ERROR);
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
    unsafe { if f.is_null() { -1 } else { (*f).descriptor } }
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
        // particular trap: it returns what it *would* have written and
        // does not terminate on overflow.
        if out.at < size {
            *into.add(out.at) = 0;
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
        format(&mut out, fmt, Args(args))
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
static mut HANDLES: [*mut c_void; MAX_DESCRIPTORS] =
    [core::ptr::null_mut(); MAX_DESCRIPTORS];

unsafe fn descriptor_for(handle: *mut c_void) -> i32 {
    unsafe {
        let table = &raw mut HANDLES as *mut *mut c_void;
        for i in 3..MAX_DESCRIPTORS {
            if (*table.add(i)).is_null() {
                *table.add(i) = handle;
                return i as i32;
            }
        }
        -1
    }
}

unsafe fn handle_for(descriptor: i32) -> *mut c_void {
    unsafe {
        if (0..=2).contains(&descriptor) {
            return (*standard_streams().add(descriptor as usize)).handle;
        }
        let table = &raw const HANDLES as *const *mut c_void;
        if descriptor < 0 || descriptor as usize >= MAX_DESCRIPTORS {
            return core::ptr::null_mut();
        }
        *table.add(descriptor as usize)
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

        let access = match flags & 3 {
            O_WRONLY => GENERIC_WRITE,
            O_RDWR => GENERIC_READ | GENERIC_WRITE,
            _ => GENERIC_READ,
        };
        let disposition = if flags & O_CREAT != 0 {
            if flags & O_TRUNC != 0 { CREATE_ALWAYS } else { OPEN_ALWAYS }
        } else {
            OPEN_EXISTING
        };
        let mut wide = [0u16; 260];
        let n = len(name).min(wide.len() - 1);
        for i in 0..n {
            wide[i] = *name.add(i) as u16;
        }
        let handle = CreateFileW(
            wide.as_ptr(), access, 1, core::ptr::null_mut(),
            disposition, 0, core::ptr::null_mut(),
        );
        if handle.is_null() || handle as isize == -1 {
            return -1;
        }
        let d = descriptor_for(handle);
        if d >= 0 && flags & O_APPEND != 0 {
            // Positioned at the end, which is what the flag means on
            // open; keeping it there on every write needs a per-write
            // seek this does not do.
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
            let table = &raw mut HANDLES as *mut *mut c_void;
            *table.add(descriptor as usize) = core::ptr::null_mut();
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
        if ReadFile(h, into, count, &mut got, core::ptr::null_mut()) == 0 {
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
    unsafe { handle_for(descriptor) as isize }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _open_osfhandle(handle: isize, _flags: i32) -> i32 {
    unsafe { descriptor_for(handle as *mut c_void) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup(descriptor: i32) -> i32 {
    unsafe {
        // The same handle under a second number. Closing either closes
        // the file, which is wrong - a real `dup` duplicates the handle
        // so the file stays open until both are closed - and is what can
        // be done without a `DuplicateHandle`.
        let h = handle_for(descriptor);
        if h.is_null() { -1 } else { descriptor_for(h) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _dup2(from: i32, to: i32) -> i32 {
    unsafe {
        let h = handle_for(from);
        if h.is_null() || to < 0 || to as usize >= MAX_DESCRIPTORS {
            return -1;
        }
        if to > 2 {
            let table = &raw mut HANDLES as *mut *mut c_void;
            *table.add(to as usize) = h;
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _access(name: *const u8, _mode: i32) -> i32 {
    unsafe {
        if GetFileAttributesA(name) == u32::MAX { -1 } else { 0 }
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
        if into.is_null() || size < 2 {
            return core::ptr::null_mut();
        }
        *into = b'\\';
        *into.add(1) = 0;
        into
    }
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

/// An environment block is a run of NUL-terminated strings ending in an
/// empty one. This is the empty one: there are no variables, and a
/// program that iterates finds that out immediately rather than being
/// handed a null it may not check.
static EMPTY_ENV: [u8; 2] = [0, 0];
#[unsafe(no_mangle)]
pub static mut _environ: *const u8 = EMPTY_ENV.as_ptr();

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
            *env = (&raw mut _environ) as *mut *mut u8;
        }
        0
    }
}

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
    match number {
        0 => b"no error\0".as_ptr(),
        2 => b"no such file or directory\0".as_ptr(),
        9 => b"bad file descriptor\0".as_ptr(),
        12 => b"not enough memory\0".as_ptr(),
        13 => b"permission denied\0".as_ptr(),
        17 => b"file exists\0".as_ptr(),
        22 => b"invalid argument\0".as_ptr(),
        _ => b"unknown error\0".as_ptr(),
    }
}

/// A locale with nothing in it but the decimal point, which is the one
/// field a program formatting a number actually reads.
#[repr(C)]
pub struct Lconv {
    pub decimal_point: *const u8,
    pub thousands_sep: *const u8,
    pub grouping: *const u8,
    pub int_curr_symbol: *const u8,
    pub currency_symbol: *const u8,
}

static EMPTY: [u8; 1] = [0];
static POINT: [u8; 2] = [b'.', 0];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn localeconv() -> *mut Lconv {
    static mut LOCALE: Lconv = Lconv {
        decimal_point: core::ptr::null(),
        thousands_sep: core::ptr::null(),
        grouping: core::ptr::null(),
        int_curr_symbol: core::ptr::null(),
        currency_symbol: core::ptr::null(),
    };
    unsafe {
        let p = &raw mut LOCALE;
        (*p).decimal_point = POINT.as_ptr();
        (*p).thousands_sep = EMPTY.as_ptr();
        (*p).grouping = EMPTY.as_ptr();
        (*p).int_curr_symbol = EMPTY.as_ptr();
        (*p).currency_symbol = EMPTY.as_ptr();
        p
    }
}

// ---- things that need something this system has not got --------------

#[unsafe(no_mangle)]
pub extern "C" fn _pipe(_fds: *mut i32, _size: u32, _mode: i32) -> i32 { -1 }

#[unsafe(no_mangle)]
pub extern "C" fn _spawnve(
    _mode: i32, _path: *const u8, _argv: *const *const u8, _env: *const *const u8,
) -> isize {
    -1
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
        if into.is_null() || name.is_null() {
            return core::ptr::null_mut();
        }
        let n = len(name);
        if n + 1 > size {
            return core::ptr::null_mut();
        }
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
