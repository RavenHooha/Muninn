//! What VLC media player's libraries ask of the C runtime, each called
//! with known inputs and its answer checked.
//!
//! The answers are Windows': this machine's own msvcrt.dll was asked the
//! same questions from a console program with no window, and what it
//! said is what is expected here - which errno a failure leaves, what a
//! count that cuts a copy short does, what the bytes of a structure are.
//! The maths is held to one unit in the last place, which is how closely
//! two runtimes can be expected to agree; the build machine's
//! tools/mathcheck holds it to Windows' over hundreds of thousands of
//! arguments.

use core::ffi::c_void;

use crate::{say, Handle, FAILURES};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTempPathW(room: u32, into: *mut u16) -> u32;
    fn GetCommandLineA() -> *const u8;
    fn GetCurrentThreadId() -> u32;
    fn CreateThread(
        security: *mut c_void, stack: usize, start: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void, flags: u32, id: *mut u32,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn Sleep(ms: u32);
}

#[link(name = "msvcrt", kind = "raw-dylib")]
unsafe extern "C" {
    // The two the compiler itself calls, for copying and clearing: this
    // program has no runtime of its own, and takes them from the one it
    // is testing, as a program built against it does.
    #[allow(dead_code)]
    fn memcpy(to: *mut u8, from: *const u8, bytes: usize) -> *mut u8;
    #[allow(dead_code)]
    fn memset(to: *mut u8, value: i32, bytes: usize) -> *mut u8;
    fn _errno() -> *mut i32;
    fn _lock(number: i32);
    fn _unlock(number: i32);
    fn ___lc_codepage_func() -> u32;
    static _sys_nerr: i32;
    static _sys_errlist: [*const u8; 44];
    static _acmdln: *const u8;
    fn strerror(number: i32) -> *const u8;
    fn strcmp(a: *const u8, b: *const u8) -> i32;
    fn div(a: i32, b: i32) -> u64;
    fn _atoi64(s: *const u8) -> i64;
    fn strncat(dst: *mut u8, src: *const u8, n: usize) -> *mut u8;
    fn _swab(from: *const u8, to: *mut u8, bytes: i32);
    fn _isctype(c: i32, mask: i32) -> i32;
    fn strtok_s(s: *mut u8, set: *const u8, place: *mut *mut u8) -> *mut u8;
    fn _snprintf(into: *mut u8, size: usize, fmt: *const u8, ...) -> i32;
    fn malloc(bytes: usize) -> *mut c_void;
    fn free(mem: *mut c_void);
    fn _msize(mem: *mut c_void) -> usize;
    fn _getmaxstdio() -> i32;
    fn _setmaxstdio(most: i32) -> i32;
    fn difftime(later: i64, earlier: i64) -> f64;
    fn _mkgmtime64(from: *mut [i32; 9]) -> i64;
    fn _control87(new: u32, mask: u32) -> u32;
    fn _clearfp() -> u32;

    fn wcscat(dst: *mut u16, src: *const u16) -> *mut u16;
    fn wcschr(s: *const u16, c: u16) -> *mut u16;
    fn wcsrchr(s: *const u16, c: u16) -> *mut u16;
    fn wcsstr(s: *const u16, find: *const u16) -> *mut u16;
    fn wcsncpy(dst: *mut u16, src: *const u16, n: usize) -> *mut u16;
    fn _wcsdup(s: *const u16) -> *mut u16;
    fn wcscpy_s(dst: *mut u16, room: usize, src: *const u16) -> i32;
    fn wcscat_s(dst: *mut u16, room: usize, src: *const u16) -> i32;
    fn wcstombs_s(made: *mut usize, into: *mut u8, room: usize, from: *const u16, most: usize) -> i32;
    fn wcstol(s: *const u16, end: *mut *mut u16, base: i32) -> i32;
    fn wcstoul(s: *const u16, end: *mut *mut u16, base: i32) -> u32;
    fn _snwprintf(into: *mut u16, count: usize, fmt: *const u16, ...) -> i32;

    fn _wmkdir(name: *const u16) -> i32;
    fn _wrmdir(name: *const u16) -> i32;
    fn _wunlink(name: *const u16) -> i32;
    fn _wrename(from: *const u16, to: *const u16) -> i32;
    fn _waccess(name: *const u16, mode: i32) -> i32;
    fn _wchmod(name: *const u16, mode: i32) -> i32;
    fn _wopen(name: *const u16, flags: i32, ...) -> i32;
    fn _wsopen(name: *const u16, flags: i32, share: i32, ...) -> i32;
    fn _close(descriptor: i32) -> i32;
    fn _write(descriptor: i32, from: *const u8, count: u32) -> i32;
    fn _commit(descriptor: i32) -> i32;
    fn _lseek(descriptor: i32, offset: i32, from: i32) -> i32;
    fn _filelengthi64(descriptor: i32) -> i64;
    fn _chsize(descriptor: i32, size: i32) -> i32;
    fn _wstat64(name: *const u16, into: *mut [u8; 56]) -> i32;
    fn _wstat(name: *const u16, into: *mut [u8; 48]) -> i32;
    fn _wgetcwd(into: *mut u16, size: i32) -> *mut u16;
    fn _wfullpath(into: *mut u16, name: *const u16, size: usize) -> *mut u16;
    fn _wfindfirst(pattern: *const u16, into: *mut [u8; 560]) -> isize;
    fn _wfindnext(find: isize, into: *mut [u8; 560]) -> i32;
    fn _findclose(find: isize) -> i32;
    fn _wgetenv(name: *const u16) -> *mut u16;

    fn exp(x: f64) -> f64;
    fn log(x: f64) -> f64;
    fn log10(x: f64) -> f64;
    fn tan(x: f64) -> f64;
    fn atan(x: f64) -> f64;
    fn asin(x: f64) -> f64;
    fn acos(x: f64) -> f64;
    fn sinh(x: f64) -> f64;
    fn cosh(x: f64) -> f64;
    fn tanh(x: f64) -> f64;
    fn _hypot(x: f64, y: f64) -> f64;
    fn frexp(x: f64, power: *mut i32) -> f64;
    fn ldexp(x: f64, power: i32) -> f64;
    fn ceil(x: f64) -> f64;
    fn ceilf(x: f32) -> f32;
}

const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const EACCES: i32 = 13;
const EEXIST: i32 = 17;
const EINVAL: i32 = 22;
const EDOM: i32 = 33;
const ERANGE: i32 = 34;
const ENOTEMPTY: i32 = 41;

/// One check: its name said first, so a fault inside it is named, and a
/// line if it did not hold.
unsafe fn expect(out: Handle, label: &[u8], held: bool) {
    unsafe {
        say(out, b"    case ");
        say(out, label);
        say(out, b"\n");
        if !held {
            FAILURES += 1;
            say(out, b"  WRONG ");
            say(out, label);
            say(out, b"\n");
        }
    }
}

/// A call's answer and the errno it left, errno cleared first.
unsafe fn with_errno<T>(call: impl FnOnce() -> T) -> (T, i32) {
    unsafe {
        *_errno() = 0;
        let answer = call();
        (answer, *_errno())
    }
}

/// Room for the wide strings a check hands to the runtime: eight at a
/// time, each gone when eight more have been made. Not on the stack - the
/// long functions below make dozens, and a frame over a page would want
/// the compiler's stack probe, which a program with no runtime of its own
/// has nowhere to get. One thread makes them.
static mut TEXTS: [[u16; 300]; 8] = [[0; 300]; 8];
static mut NEXT_TEXT: usize = 0;

/// The next of those places, empty.
unsafe fn place() -> *mut u16 {
    unsafe {
        let at = (&raw mut TEXTS as *mut [u16; 300]).add(NEXT_TEXT % 8) as *mut u16;
        NEXT_TEXT += 1;
        for i in 0..300 {
            at.add(i).write_volatile(0);
        }
        at
    }
}

/// A wide string copied to a place that is not made again: the names a
/// long check holds on to while it makes dozens of others.
unsafe fn kept(from: *const u16) -> *mut u16 {
    static mut KEPT: [[u16; 300]; 8] = [[0; 300]; 8];
    static mut NEXT_KEPT: usize = 0;
    unsafe {
        let at = (&raw mut KEPT as *mut [u16; 300]).add(NEXT_KEPT % 8) as *mut u16;
        NEXT_KEPT += 1;
        for i in 0..300 {
            at.add(i).write_volatile(from.add(i).read_volatile());
        }
        at
    }
}

/// ASCII as NUL-terminated wide text.
#[inline(never)]
fn wide(text: &[u8]) -> *mut u16 {
    unsafe {
        let at = place();
        for (i, &b) in text.iter().enumerate() {
            at.add(i).write_volatile(b as u16);
        }
        at
    }
}

/// A directory's path and a name under it, wide and terminated.
#[inline(never)]
fn under(directory: *const u16, name: &[u8]) -> *mut u16 {
    unsafe {
        let at = place();
        let mut n = 0;
        while directory.add(n).read_volatile() != 0 {
            at.add(n).write_volatile(directory.add(n).read_volatile());
            n += 1;
        }
        for (i, &b) in name.iter().enumerate() {
            at.add(n + i).write_volatile(b as u16);
        }
        at
    }
}

unsafe fn wide_is(at: *const u16, want: &[u8]) -> bool {
    unsafe { want.iter().enumerate().all(|(i, &b)| *at.add(i) == b as u16) && *at.add(want.len()) == 0 }
}

/// Whether two doubles are the same or next to each other.
fn close(got: f64, want_bits: u64) -> bool {
    let key = |bits: u64| if bits >> 63 != 0 { (1i64 << 63).wrapping_sub(bits as i64) } else { bits as i64 };
    key(got.to_bits()).abs_diff(key(want_bits)) <= 1
}

// ---- the locks ---------------------------------------------------------------

static mut SHARED: u32 = 0;

/// Adds to a counter a hundred thousand times, each under the lock, with
/// the reading and the writing far enough apart to lose counts without it.
unsafe extern "system" fn counts(_: *mut c_void) -> u32 {
    unsafe {
        for _ in 0..100_000 {
            _lock(8);
            let seen = core::ptr::read_volatile(&raw const SHARED);
            core::hint::spin_loop();
            core::ptr::write_volatile(&raw mut SHARED, seen + 1);
            _unlock(8);
        }
    }
    0
}

static mut HELD_BY_OTHER: u32 = 0;

/// Takes the lock the main thread holds, and says when it got it.
unsafe extern "system" fn waits(_: *mut c_void) -> u32 {
    unsafe {
        _lock(9);
        core::ptr::write_volatile(&raw mut HELD_BY_OTHER, GetCurrentThreadId());
        _unlock(9);
    }
    0
}

unsafe fn locks(out: Handle) {
    unsafe {
        // Four threads counting under one lock lose nothing.
        let mut threads = [core::ptr::null_mut(); 4];
        for t in threads.iter_mut() {
            *t = CreateThread(core::ptr::null_mut(), 0, counts, core::ptr::null_mut(), 0, core::ptr::null_mut());
        }
        for t in threads {
            WaitForSingleObject(t, u32::MAX);
            CloseHandle(t);
        }
        expect(out, b"_lock: four threads counting under it lose no count", SHARED == 400_000);

        // Taken twice by one thread, and another waits until it is given
        // back as many times.
        _lock(9);
        _lock(9);
        let other = CreateThread(core::ptr::null_mut(), 0, waits, core::ptr::null_mut(), 0, core::ptr::null_mut());
        Sleep(50);
        let while_held = core::ptr::read_volatile(&raw const HELD_BY_OTHER);
        _unlock(9);
        Sleep(50);
        let after_one = core::ptr::read_volatile(&raw const HELD_BY_OTHER);
        _unlock(9);
        WaitForSingleObject(other, u32::MAX);
        CloseHandle(other);
        expect(out, b"_lock: taken twice by one thread, another waits for both to be given back",
               while_held == 0 && after_one == 0 && HELD_BY_OTHER != 0);
    }
}

// ---- strings, numbers and the small ones ------------------------------------------

unsafe fn small(out: Handle) {
    unsafe {
        expect(out, b"___lc_codepage_func: the C locale's is nought", ___lc_codepage_func() == 0);
        expect(out, b"_sys_nerr is 43", core::ptr::read_volatile(&raw const _sys_nerr) == 43);
        let list = &raw const _sys_errlist as *const *const u8;
        expect(out, b"_sys_errlist: 2, 34 and the last", strcmp(*list.add(2), c"No such file or directory".as_ptr() as *const u8) == 0
            && strcmp(*list.add(34), c"Result too large".as_ptr() as *const u8) == 0
            && strcmp(*list.add(43), c"Unknown error".as_ptr() as *const u8) == 0);
        expect(out, b"strerror: Windows' wording, and the last message past the end",
               strcmp(strerror(13), c"Permission denied".as_ptr() as *const u8) == 0
            && strcmp(strerror(41), c"Directory not empty".as_ptr() as *const u8) == 0
            && strcmp(strerror(500), c"Unknown error".as_ptr() as *const u8) == 0);
        // The command line as the program was given it, whatever that
        // is: a copy of the runtime's own, to write on.
        let line = core::ptr::read_volatile(&raw const _acmdln);
        let given = GetCommandLineA();
        expect(out, b"_acmdln: the command line, in memory of its own", !line.is_null() && line != given
            && strcmp(line, given) == 0);

        let pair = |a, b| (div(a, b) as i32, (div(a, b) >> 32) as i32);
        expect(out, b"div: towards nought, the remainder with the dividend's sign",
               pair(7, 2) == (3, 1) && pair(-7, 2) == (-3, -1) && pair(7, -2) == (-3, 1) && pair(-7, -2) == (3, -1));

        expect(out, b"_atoi64: a sign, digits, and where they stop",
               with_errno(|| _atoi64(c" -9000000000x".as_ptr() as *const u8)) == (-9_000_000_000, 0)
            && with_errno(|| _atoi64(c"abc".as_ptr() as *const u8)) == (0, 0));
        expect(out, b"_atoi64: past either end is that end and ERANGE",
               with_errno(|| _atoi64(c"99999999999999999999".as_ptr() as *const u8)) == (i64::MAX, ERANGE)
            && with_errno(|| _atoi64(c"-99999999999999999999".as_ptr() as *const u8)) == (i64::MIN, ERANGE));

        let mut joined = *b"ab\0XXXXXXXX\0";
        strncat(joined.as_mut_ptr(), c"cdef".as_ptr() as *const u8, 2);
        expect(out, b"strncat: so many bytes and a terminator", joined[..6] == *b"abcd\0X");
        strncat(joined.as_mut_ptr(), c"z".as_ptr() as *const u8, 5);
        expect(out, b"strncat: a source shorter than the count", joined[..7] == *b"abcdz\0X");

        let mut swapped = *b"........";
        _swab(b"ABCDEFG\0".as_ptr(), swapped.as_mut_ptr(), 7);
        expect(out, b"_swab: pairs swapped, an odd last byte left", swapped == *b"BADCFE..");

        expect(out, b"_isctype: the classes' bits", _isctype(b'a' as i32, 0x2) == 2 && _isctype(b'a' as i32, 0x1) == 0
            && _isctype(b'5' as i32, 0x4) == 4 && _isctype(9, 0x8) == 8 && _isctype(9, 0x40) == 0
            && _isctype(b'f' as i32, 0x80) == 0x80 && _isctype(b'g' as i32, 0x80) == 0
            && _isctype(b'A' as i32, 0x103) == 1 && _isctype(200, 3) == 0 && _isctype(-1, 3) == 0);

        let mut text = *b",,a,b;;c,\0";
        let mut place = core::ptr::null_mut();
        let first = strtok_s(text.as_mut_ptr(), c",;".as_ptr() as *const u8, &mut place);
        let second = strtok_s(core::ptr::null_mut(), c",;".as_ptr() as *const u8, &mut place);
        let third = strtok_s(core::ptr::null_mut(), c",;".as_ptr() as *const u8, &mut place);
        let fourth = strtok_s(core::ptr::null_mut(), c",;".as_ptr() as *const u8, &mut place);
        expect(out, b"strtok_s: three tokens and then none", !first.is_null() && *first == b'a' && *second == b'b'
            && *third == b'c' && fourth.is_null());

        let mut room = [0xAAu8; 8];
        let fits = _snprintf(room.as_mut_ptr(), 8, c"%d-%s".as_ptr() as *const u8, 5, c"ab".as_ptr());
        expect(out, b"_snprintf: what fits is terminated", fits == 4 && room[..5] == *b"5-ab\0");
        let mut room = [0xAAu8; 8];
        let exact = _snprintf(room.as_mut_ptr(), 4, c"%d-%s".as_ptr() as *const u8, 5, c"ab".as_ptr());
        expect(out, b"_snprintf: what fills the buffer exactly is not", exact == 4 && room[..5] == *b"5-ab\xAA");
        let mut room = [0xAAu8; 8];
        let cut = _snprintf(room.as_mut_ptr(), 3, c"%d-%s".as_ptr() as *const u8, 5, c"ab".as_ptr());
        expect(out, b"_snprintf: what does not fit is -1", cut == -1 && room[..4] == *b"5-a\xAA");

        let block = malloc(100);
        expect(out, b"_msize: what was asked for", _msize(block) == 100);
        free(block);

        expect(out, b"_getmaxstdio: 512 to begin with", _getmaxstdio() == 512);
        expect(out, b"_setmaxstdio: up to 2048, and never down",
               _setmaxstdio(600) == 600 && _setmaxstdio(5000) == -1 && _setmaxstdio(10) == -1 && _getmaxstdio() == 600);

        expect(out, b"difftime", difftime(100, 40) == 60.0 && difftime(40, 100) == -60.0);
        // 2000-01-01, a Saturday and the year's first day; and fields out
        // of range brought into it.
        let mut when = [0, 0, 0, 1, 0, 100, 0, 0, 0];
        expect(out, b"_mkgmtime64: 2000-01-01", _mkgmtime64(&mut when) == 946_684_800 && when[6] == 6 && when[7] == 0);
        let mut when = [70, 61, 25, 32, 12, 99, 0, 0, 0];
        expect(out, b"_mkgmtime64: fields out of range are brought into it",
               _mkgmtime64(&mut when) == 949_456_930 && when[..8] == [10, 2, 2, 2, 1, 100, 3, 32]);
        let mut when = [0, 0, 0, 1, 0, 60, 0, 0, 0];
        expect(out, b"_mkgmtime64: before 1970 is -1", _mkgmtime64(&mut when) == -1);

        // Every exception masked, as a process starts; and the record of
        // what has gone wrong is cleared by being read.
        expect(out, b"_control87: a process starts with every exception masked", _control87(0, 0) & 0x8001F == 0x8001F);
        _clearfp();
        let tiny = core::hint::black_box(1.0f64) / core::hint::black_box(3.0f64);
        expect(out, b"_clearfp: an inexact division is recorded, and cleared by the asking",
               tiny != 0.0 && _clearfp() & 1 == 1 && _clearfp() & 1 == 0);
    }
}

unsafe fn wide_strings(out: Handle) {
    unsafe {
        let text = wide(b"a/b/c");
        let at = |p: *mut u16| if p.is_null() { -1 } else { p.offset_from(text) };
        expect(out, b"wcschr: the first, the terminator, and none",
               at(wcschr(text, b'/' as u16)) == 1 && at(wcschr(text, 0)) == 5
            && wcschr(text, b'z' as u16).is_null());
        expect(out, b"wcsrchr: the last, the terminator, and none",
               at(wcsrchr(text, b'/' as u16)) == 3 && at(wcsrchr(text, 0)) == 5
            && wcsrchr(text, b'z' as u16).is_null());
        expect(out, b"wcsstr: where it is, an empty one at the start, and none",
               at(wcsstr(text, wide(b"b/"))) == 2 && at(wcsstr(text, wide(b""))) == 0
            && wcsstr(text, wide(b"zz")).is_null());

        let padded = wide(b"abXXXXXX");
        wcsncpy(padded, wide(b"q"), 4);
        expect(out, b"wcsncpy: a short source is followed by zeros", (0..6).map(|i| *padded.add(i)).eq([b'q' as u16, 0, 0, 0, b'X' as u16, b'X' as u16]));
        wcsncpy(padded, wide(b"lmnop"), 3);
        expect(out, b"wcsncpy: a long one is cut with no terminator", (0..5).map(|i| *padded.add(i)).eq([b'l' as u16, b'm' as u16, b'n' as u16, 0, b'X' as u16]));

        let joined = wide(b"ab");
        wcscat(joined, wide(b"cd"));
        expect(out, b"wcscat", wide_is(joined, b"abcd"));
        let copy = _wcsdup(joined);
        expect(out, b"_wcsdup", !copy.is_null() && copy != joined && wide_is(copy, b"abcd"));
        free(copy as *mut c_void);

        let room = wide(b"XXXXXXXX");
        expect(out, b"wcscpy_s: what fits", wcscpy_s(room, 4, wide(b"abc")) == 0 && wide_is(room, b"abc"));
        expect(out, b"wcscat_s: what fits", wcscat_s(room, 6, wide(b"de")) == 0 && wide_is(room, b"abcde"));
        expect(out, b"wcscpy_s: what does not is ERANGE and leaves nothing",
               wcscpy_s(room, 3, wide(b"abc")) == ERANGE && *room == 0);

        let (mut made, mut narrow) = (99usize, [0xAAu8; 16]);
        expect(out, b"wcstombs_s: so many bytes, a terminator, and the count with it",
               wcstombs_s(&mut made, narrow.as_mut_ptr(), 16, wide(b"hello"), 3) == 0 && made == 4 && narrow[..5] == *b"hel\0\xAA");
        expect(out, b"wcstombs_s: with no buffer, how many it would take",
               wcstombs_s(&mut made, core::ptr::null_mut(), 0, wide(b"hello"), 0) == 0 && made == 6);

        // (text, base, wcstol, its errno, wcstoul, its errno, how far read)
        let cases: [(&[u8], i32, i32, i32, u32, i32, isize); 12] = [
            (b"123", 10, 123, 0, 123, 0, 3),
            (b"  -42abc", 10, -42, 0, 4294967254, 0, 5),
            (b"0x1F", 0, 31, 0, 31, 0, 4),
            (b"0x1F", 16, 31, 0, 31, 0, 4),
            (b"077", 0, 63, 0, 63, 0, 3),
            (b"99999999999", 10, i32::MAX, ERANGE, u32::MAX, ERANGE, 11),
            (b"-99999999999", 10, i32::MIN, ERANGE, 1, ERANGE, 12),
            (b"zz", 36, 1295, 0, 1295, 0, 2),
            (b"+", 10, 0, 0, 0, 0, 0),
            (b"0x", 16, 0, 0, 0, 0, 0),
            (b"12", 1, 0, EINVAL, 0, EINVAL, 0),
            (b"4294967295", 10, i32::MAX, ERANGE, u32::MAX, 0, 10),
        ];
        let mut all = true;
        for (text, base, signed, signed_errno, unsigned, unsigned_errno, read) in cases {
            let text = wide(text);
            let mut end = core::ptr::null_mut();
            all &= with_errno(|| wcstol(text, &mut end, base)) == (signed, signed_errno)
                && end.offset_from(text) == read;
            all &= with_errno(|| wcstoul(text, &mut end, base)) == (unsigned, unsigned_errno)
                && end.offset_from(text) == read;
        }
        expect(out, b"wcstol and wcstoul: twelve numbers, their ends and their errors", all);

        let mut room = [0xAAAAu16; 8];
        let n = _snwprintf(room.as_mut_ptr(), 8, wide(b"%d-%s"), 5, wide(b"ab"));
        expect(out, b"_snwprintf: what fits is terminated", n == 4 && wide_is(room.as_ptr(), b"5-ab"));
        let mut room = [0xAAAAu16; 8];
        let n = _snwprintf(room.as_mut_ptr(), 4, wide(b"%d-%s"), 5, wide(b"ab"));
        expect(out, b"_snwprintf: what fills the buffer exactly is not", n == 4 && room[3] == b'b' as u16 && room[4] == 0xAAAA);
        let mut room = [0xAAAAu16; 8];
        let n = _snwprintf(room.as_mut_ptr(), 3, wide(b"%d-%s"), 5, wide(b"ab"));
        expect(out, b"_snwprintf: what does not fit is -1", n == -1 && room[2] == b'a' as u16 && room[3] == 0xAAAA);
        let mut room = [0xAAAAu16; 16];
        let n = _snwprintf(room.as_mut_ptr(), 16, wide(b"%hs|%S|%ls|%c"), c"na".as_ptr(), c"NA".as_ptr(),
                           wide(b"wi"), b'x' as i32);
        expect(out, b"_snwprintf: narrow and wide arguments by their letters", n == 10 && wide_is(room.as_ptr(), b"na|NA|wi|x"));
    }
}

// ---- files by name -------------------------------------------------------------

unsafe fn files(out: Handle) {
    unsafe {
        // A directory of this test's own, under the temporary one.
        // Kept for the whole of this function, so not one of the eight
        // that come round again.
        static mut BASE: [u16; 300] = [0; 300];
        let base = &raw mut BASE as *mut u16;
        let n = GetTempPathW(260, base) as usize;
        for (i, &b) in b"crttest.vlc\0".iter().enumerate() {
            base.add(n + i).write(b as u16);
        }
        // Left from a run that did not finish: taken away first.
        let _ = _wunlink(under(base, b"\\f.txt"));
        let _ = _wunlink(under(base, b"\\h.txt"));
        let _ = _wunlink(under(base, b"\\d\\in.txt"));
        let _ = _wrmdir(under(base, b"\\d"));
        let _ = _wrmdir(under(base, b"\\d2"));
        let _ = _wrmdir(base);

        expect(out, b"_wmkdir: a new directory", with_errno(|| _wmkdir(base)) == (0, 0));
        expect(out, b"_wmkdir: one that is there is EEXIST", with_errno(|| _wmkdir(base)) == (-1, EEXIST));
        expect(out, b"_wmkdir: under one that is not is ENOENT",
               with_errno(|| _wmkdir(under(base, b"\\zz\\n"))) == (-1, ENOENT));

        const O_RDWR: i32 = 2;
        const O_WRONLY: i32 = 1;
        const O_CREAT: i32 = 0x100;
        const O_TRUNC: i32 = 0x200;
        const O_EXCL: i32 = 0x400;
        const O_BINARY: i32 = 0x8000;
        let file = kept(under(base, b"\\f.txt"));
        expect(out, b"_wopen: a file that is not there is ENOENT", with_errno(|| _wopen(file, 0)) == (-1, ENOENT));
        let d = _wopen(file, O_CREAT | O_RDWR | O_BINARY, 0o600);
        expect(out, b"_wopen: made", d >= 0);
        expect(out, b"_write: ten bytes", _write(d, b"0123456789".as_ptr(), 10) == 10);
        expect(out, b"_commit", with_errno(|| _commit(d)) == (0, 0) && with_errno(|| _commit(77)) == (-1, EBADF));
        expect(out, b"_filelengthi64", _filelengthi64(d) == 10 && with_errno(|| _filelengthi64(77)) == (-1, EBADF));
        expect(out, b"_lseek: from the end, the start and where it is",
               _lseek(d, 0, 2) == 10 && _lseek(d, 3, 0) == 3 && _lseek(d, 2, 1) == 5);
        expect(out, b"_lseek: before the start and from nowhere are EINVAL, a descriptor that is none EBADF",
               with_errno(|| _lseek(d, -100, 0)) == (-1, EINVAL) && with_errno(|| _lseek(d, 0, 7)) == (-1, EINVAL)
            && with_errno(|| _lseek(77, 0, 0)) == (-1, EBADF));
        expect(out, b"_chsize: longer, and where it was reading stays", _chsize(d, 20) == 0 && _filelengthi64(d) == 20 && _lseek(d, 0, 1) == 5);
        expect(out, b"_chsize: shorter", _chsize(d, 4) == 0 && _filelengthi64(d) == 4 && with_errno(|| _chsize(77, 4)) == (-1, EBADF));
        _close(d);

        expect(out, b"_wopen: made anew where it is there is EEXIST",
               with_errno(|| _wopen(file, O_CREAT | O_EXCL | O_RDWR, 0o600)) == (-1, EEXIST));
        expect(out, b"_wopen: emptying what is opened only to be read is EINVAL",
               with_errno(|| _wopen(file, O_TRUNC)) == (-1, EINVAL));
        expect(out, b"_wsopen: a sharing flag that is none is EINVAL",
               with_errno(|| _wsopen(file, O_RDWR, 0x99, 0o600)) == (-1, EINVAL));

        // __stat64 and msvcrt's own _wstat structure, by their bytes.
        let mut long = [0xAAu8; 56];
        let found = _wstat64(file, &mut long);
        let mode = u16::from_le_bytes([long[6], long[7]]);
        let size = i64::from_le_bytes(long[24..32].try_into().unwrap());
        let modified = i64::from_le_bytes(long[40..48].try_into().unwrap());
        expect(out, b"_wstat64: a file is found", found == 0);
        expect(out, b"_wstat64: an ordinary file all may read and write, at 6", mode == 0x81B6);
        expect(out, b"_wstat64: its size at 24", size == 4);
        expect(out, b"_wstat64: one link, at 8", long[8] == 1 && long[9] == 0);
        // A volume that keeps no times says nought, and so does this:
        // the stick the tests run from is one.
        expect(out, b"_wstat64: when it was written, at 40: a time this century, or none kept",
               modified == 0 || modified > 946_684_800);
        let mut short = [0xAAu8; 48];
        let found = _wstat(file, &mut short);
        expect(out, b"_wstat: the size in four bytes at 20, the times after it",
               found == 0 && u32::from_le_bytes(short[20..24].try_into().unwrap()) == 4
            && i64::from_le_bytes(short[32..40].try_into().unwrap()) == modified);
        let found = _wstat64(base, &mut long);
        expect(out, b"_wstat64: a directory", found == 0 && u16::from_le_bytes([long[6], long[7]]) == 0x41FF);
        expect(out, b"_wstat64: a name that is not there is ENOENT",
               with_errno(|| _wstat64(under(base, b"\\nothere"), &mut long)) == (-1, ENOENT));
        expect(out, b"_wstat64: a file's name with a separator after it is ENOENT",
               with_errno(|| _wstat64(under(base, b"\\f.txt\\"), &mut long)) == (-1, ENOENT));

        expect(out, b"_waccess: there, and to be written", _waccess(file, 0) == 0 && _waccess(file, 2) == 0
            && _waccess(file, 6) == 0);
        expect(out, b"_waccess: a name that is not there is ENOENT",
               with_errno(|| _waccess(under(base, b"\\nothere"), 0)) == (-1, ENOENT));
        // Marking a file read-only is not here yet: nothing under
        // kernel32 sets a file's attributes, and the call says so. On
        // Windows the mark is set, writing is then EACCES and so is
        // removing the file. What can be asked is what the file already
        // is.
        expect(out, b"_wchmod: with the write bit, a file that may be written stays so",
               _wchmod(file, 0o600) == 0 && _waccess(file, 2) == 0);
        expect(out, b"_wchmod: taking the write bit away is refused, as what is under it refuses",
               _wchmod(file, 0o400) == -1 && _waccess(file, 2) == 0);
        expect(out, b"_wchmod: a name that is not there is ENOENT",
               with_errno(|| _wchmod(under(base, b"\\nothere"), 0o600)) == (-1, ENOENT));

        // A directory with a file in it.
        let sub = kept(under(base, b"\\d"));
        let inside = kept(under(base, b"\\d\\in.txt"));
        _wmkdir(sub);
        _close(_wopen(inside, O_CREAT | O_WRONLY, 0o600));
        expect(out, b"_wrmdir: one with something in it is ENOTEMPTY", with_errno(|| _wrmdir(sub)) == (-1, ENOTEMPTY));
        expect(out, b"_wrmdir: a file is EINVAL", with_errno(|| _wrmdir(file)) == (-1, EINVAL));
        expect(out, b"_wunlink: a directory is EACCES", with_errno(|| _wunlink(sub)) == (-1, EACCES));
        expect(out, b"_wunlink: a name that is not there is ENOENT",
               with_errno(|| _wunlink(under(base, b"\\nothere"))) == (-1, ENOENT));

        let other = kept(under(base, b"\\h.txt"));
        expect(out, b"_wrename: a name that is not there is ENOENT",
               with_errno(|| _wrename(under(base, b"\\nothere"), other)) == (-1, ENOENT));
        // Both names in one directory: a move from one directory to
        // another is not something the file system here does yet.
        let second = kept(under(base, b"\\g.txt"));
        _close(_wopen(second, O_CREAT | O_WRONLY, 0o600));
        expect(out, b"_wrename: onto one that is there is EEXIST",
               with_errno(|| _wrename(second, file)) == (-1, EEXIST));
        expect(out, b"_wunlink: a file", _wunlink(second) == 0 && _waccess(second, 0) == -1);
        expect(out, b"_wrename: a file", _wrename(file, other) == 0 && _waccess(other, 0) == 0
            && _waccess(file, 0) == -1);

        // What a pattern finds: _wfinddata_t with the size at 32 and the
        // name at 36.
        static mut FOUND: [u8; 560] = [0xAA; 560];
        let data = &mut *(&raw mut FOUND);
        let find = _wfindfirst(under(base, b"\\h.*"), data);
        let name = data.as_ptr().add(36) as *const u16;
        expect(out, b"_wfindfirst: the file, its size at 32 and its name at 36",
               find != -1 && u32::from_le_bytes(data[32..36].try_into().unwrap()) == 4 && wide_is(name, b"h.txt")
            && u32::from_le_bytes(data[0..4].try_into().unwrap()) & 0x10 == 0
            && i64::from_le_bytes(data[24..32].try_into().unwrap()) == modified);
        expect(out, b"_wfindnext: no more is ENOENT", with_errno(|| _wfindnext(find, data)) == (-1, ENOENT));
        expect(out, b"_findclose", _findclose(find) == 0 && with_errno(|| _findclose(-1)) == (-1, EINVAL));
        expect(out, b"_wfindfirst: a pattern that finds nothing is ENOENT",
               with_errno(|| _wfindfirst(under(base, b"\\nothere.*"), data)) == (-1, ENOENT));
        // Everything in the directory: the two dots, the directory and
        // the file.
        // Everything in the directory: the directory and the file made
        // above, and the directory's own two names, which Windows lists
        // with the rest.
        let find = _wfindfirst(under(base, b"\\*"), data);
        let (mut made, mut own, mut others) = (0, 0, 0);
        if find != -1 {
            loop {
                let name = data.as_ptr().add(36) as *const u16;
                let directory = u32::from_le_bytes(data[0..4].try_into().unwrap()) & 0x10 != 0;
                if (wide_is(name, b"d") && directory) || (wide_is(name, b"h.txt") && !directory) {
                    made += 1;
                } else if (wide_is(name, b".") || wide_is(name, b"..")) && directory {
                    own += 1;
                } else {
                    others += 1;
                }
                if _wfindnext(find, data) != 0 {
                    break;
                }
            }
            _findclose(find);
        }
        expect(out, b"_wfindfirst: every name of a directory, the two made in it and no other", made == 2 && others == 0);
        expect(out, b"_wfindfirst: and the directory's own two names, as Windows lists them", own == 2);

        // Where things are.
        let here = kept(place());
        let got = _wgetcwd(here, 300);
        let length = (0..300).position(|i| *here.add(i) == 0).unwrap_or(0);
        expect(out, b"_wgetcwd: the current directory, from its drive", got == here && length >= 3 && *here.add(1) == b':' as u16);
        expect(out, b"_wgetcwd: no room for its end is ERANGE",
               with_errno(|| _wgetcwd(place(), length as i32)) == (core::ptr::null_mut(), ERANGE));
        let made = _wgetcwd(core::ptr::null_mut(), 0);
        expect(out, b"_wgetcwd: with no buffer one is made", !made.is_null() && (0..=length).all(|i| *made.add(i) == *here.add(i)));
        free(made as *mut c_void);

        let full = kept(place());
        let got = _wfullpath(full, wide(b"C:\\a\\..\\b"), 300);
        expect(out, b"_wfullpath: the dots worked out", !got.is_null() && wide_is(full, b"C:\\b"));
        let got = _wfullpath(full, wide(b""), 300);
        expect(out, b"_wfullpath: no name is the current directory", !got.is_null() && (0..=length).all(|i| *full.add(i) == *here.add(i)));
        expect(out, b"_wfullpath: no room is ERANGE",
               with_errno(|| _wfullpath(full, wide(b"C:\\a\\b\\c"), 5)) == (core::ptr::null_mut(), ERANGE));

        expect(out, b"_wgetenv: a variable whatever its case, and none", !_wgetenv(wide(b"path")).is_null()
            && !_wgetenv(wide(b"PATH")).is_null() && _wgetenv(wide(b"NoSuchThing_123")).is_null());

        // Cleared away.
        expect(out, b"_wunlink and _wrmdir: the test's own files and directories",
               _wunlink(other) == 0 && _wunlink(inside) == 0 && _wrmdir(sub) == 0
            && _wrmdir(base) == 0 && with_errno(|| _wrmdir(base)) == (-1, ENOENT));
    }
}

// ---- the maths ---------------------------------------------------------------------

unsafe fn maths(out: Handle) {
    unsafe {
        // (the function, its argument, Windows' answer's bits)
        let one: [(unsafe extern "C" fn(f64) -> f64, f64, u64, &[u8]); 26] = [
            (exp, 0.5, 0x3ffa61298e1e069c, b"exp(0.5)"),
            (exp, -3.7, 0x3f99511fc6871044, b"exp(-3.7)"),
            (exp, 700.0, 0x7f0d945df4f8ec8e, b"exp(700)"),
            (exp, -745.0, 0x0000000000000001, b"exp(-745)"),
            (log, 2.5, 0x3fed5240f0e0e078, b"log(2.5)"),
            (log, 1e-10, 0xc037069e2aa2aa5b, b"log(1e-10)"),
            (log, 5e-324, 0xc0874385446d71c3, b"log of the smallest double"),
            (log10, 2.5, 0x3fd977d95ec10c02, b"log10(2.5)"),
            (log10, 1e-10, 0xc024000000000000, b"log10(1e-10)"),
            (log10, 1e300, 0x4072c00000000000, b"log10(1e300)"),
            (tan, 1.0, 0x3ff8eb245cbee3a6, b"tan(1)"),
            (tan, 100.0, 0xbfe2ca74d62b5d38, b"tan(100)"),
            (tan, 1e300, 0x3ff6be411f37ac77, b"tan(1e300)"),
            (atan, 0.5, 0x3fddac670561bb4f, b"atan(0.5)"),
            (atan, -3.7, 0xbff4e8c94dbf54e5, b"atan(-3.7)"),
            (atan, 1e300, 0x3ff921fb54442d18, b"atan(1e300)"),
            (asin, 0.5, 0x3fe0c152382d7366, b"asin(0.5)"),
            (asin, 1.0, 0x3ff921fb54442d18, b"asin(1)"),
            (acos, -0.5, 0x4000c152382d7366, b"acos(-0.5)"),
            (acos, 1e-10, 0x3ff921fb543d4de0, b"acos(1e-10)"),
            (sinh, 2.5, 0x40183368cdb0b6d3, b"sinh(2.5)"),
            (sinh, 1e-10, 0x3ddb7cdfd9d7bdbb, b"sinh(1e-10)"),
            (cosh, -3.7, 0x40343c6b68e7bd63, b"cosh(-3.7)"),
            (cosh, 700.0, 0x7efd945df4f8ec8e, b"cosh(700)"),
            (tanh, 0.5, 0x3fdd9353d7568af3, b"tanh(0.5)"),
            (tanh, -3.7, 0xbfeff5fdc948488c, b"tanh(-3.7)"),
        ];
        for (f, x, want, label) in one {
            expect(out, label, close(f(core::hint::black_box(x)), want));
        }
        // What is outside a function's domain, or too large to hold, and
        // the errno each leaves.
        let nan = |v: f64| v.to_bits() == 0xFFF8_0000_0000_0000;
        let (v, e) = with_errno(|| log(-0.5));
        expect(out, b"log of a negative number is a NaN and EDOM", nan(v) && e == EDOM);
        let (v, e) = with_errno(|| log10(0.0));
        expect(out, b"log10(0) is minus infinity and ERANGE", v == f64::NEG_INFINITY && e == ERANGE);
        let (v, e) = with_errno(|| exp(710.0));
        expect(out, b"exp(710) is infinity and ERANGE", v == f64::INFINITY && e == ERANGE);
        let (v, e) = with_errno(|| exp(-800.0));
        expect(out, b"exp(-800) is nought and no error", v == 0.0 && e == 0);
        let (v, e) = with_errno(|| acos(2.5));
        expect(out, b"acos(2.5) is a NaN and EDOM", nan(v) && e == EDOM);
        let (v, e) = with_errno(|| asin(-3.7));
        expect(out, b"asin(-3.7) is a NaN and EDOM", nan(v) && e == EDOM);
        let (v, e) = with_errno(|| cosh(1e300));
        expect(out, b"cosh(1e300) is infinity and ERANGE", v == f64::INFINITY && e == ERANGE);
        let (v, e) = with_errno(|| tanh(1e300));
        expect(out, b"tanh(1e300) is one", v == 1.0 && e == 0);
        expect(out, b"tan(-0) is -0", tan(-0.0).to_bits() == 0x8000_0000_0000_0000);

        expect(out, b"_hypot(3, 4) is 5", _hypot(3.0, 4.0) == 5.0);
        expect(out, b"_hypot: sides whose squares would overflow", close(_hypot(1e200, 1e200), 0x697d8f9811335b57));
        expect(out, b"_hypot: sides whose squares would vanish", close(_hypot(1e-200, 1e-200), 0x167151f68876f410));
        expect(out, b"_hypot: an infinity, whatever the other", _hypot(f64::INFINITY, f64::NAN) == f64::INFINITY);

        let mut power = 77;
        expect(out, b"frexp(8)", frexp(8.0, &mut power) == 0.5 && power == 4);
        expect(out, b"frexp(-3.5)", frexp(-3.5, &mut power) == -0.875 && power == 2);
        expect(out, b"frexp of the smallest double", frexp(5e-324, &mut power) == 0.5 && power == -1073);
        let (v, e) = with_errno(|| frexp(f64::INFINITY, &mut power));
        expect(out, b"frexp of an infinity is a NaN, -1 and EDOM", nan(v) && power == -1 && e == EDOM);

        expect(out, b"ldexp: a power of two, exactly", ldexp(0.75, 10) == 768.0 && ldexp(5e-324, 1074) == 1.0);
        let (v, e) = with_errno(|| ldexp(1.0, 1024));
        expect(out, b"ldexp: too large is infinity and ERANGE", v == f64::INFINITY && e == ERANGE);
        expect(out, b"ldexp: among the subnormals the bits that do not fit are dropped",
               ldexp(3.0, -1075).to_bits() == 1 && ldexp(1.5, -1075) == 0.0 && ldexp(1.0, -1075) == 0.0);

        expect(out, b"ceil", ceil(0.5) == 1.0 && ceil(-3.7) == -3.0 && ceil(2.5) == 3.0 && ceil(100.0) == 100.0
            && ceil(-0.5).to_bits() == 0x8000_0000_0000_0000 && ceil(1e300) == 1e300);
        expect(out, b"ceilf", ceilf(0.5) == 1.0 && ceilf(-2.5) == -2.0 && ceilf(-0.5).to_bits() == 0x8000_0000);
    }
}

pub unsafe fn check(out: Handle) {
    unsafe {
        say(out, b"  what VLC's libraries ask of the C runtime\n");
        locks(out);
        small(out);
        wide_strings(out);
        files(out);
        maths(out);
    }
}
