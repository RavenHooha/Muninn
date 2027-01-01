//! The small ones a program built with MinGW asks msvcrt.dll for and
//! that were not here: the runtime's own locks, the tables `strerror`
//! reads, the narrow command line, a handful of string and number
//! functions, the stream calls around `fopen`, and the floating-point
//! control word.
//!
//! What each answers is what this machine's Windows answered when its
//! msvcrt.dll was asked the same, and `crttest` holds those answers.

use super::*;
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

const ERANGE: i32 = 34;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn HeapSize(heap: *mut c_void, flags: u32, mem: *const c_void) -> usize;
}

// ---- the runtime's locks ---------------------------------------------------

/// How many numbered locks msvcrt.dll has. A program built with MinGW
/// takes a few of them by number around its own tables: the exit
/// handlers' (8), the heap's (4), a stream's (16 and up).
const LOCKS: usize = 64;

/// Who holds each lock (a thread's id, nought for nobody) and how many
/// times over: they may be taken again by the thread that holds them, as
/// the critical sections behind Windows' are.
static LOCK_OWNER: [AtomicU32; LOCKS] = [const { AtomicU32::new(0) }; LOCKS];
static LOCK_DEPTH: [AtomicU32; LOCKS] = [const { AtomicU32::new(0) }; LOCKS];

/// Takes one of the runtime's locks, waiting for whoever has it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lock(number: i32) {
    unsafe {
        let Some(owner) = LOCK_OWNER.get(number as usize) else { return };
        let me = GetCurrentThreadId();
        if owner.load(Ordering::Acquire) != me {
            loop {
                match owner.compare_exchange(0, me, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => break,
                    Err(mut held) => {
                        // Asleep until the word changes from what was seen.
                        WaitOnAddress(owner.as_ptr() as *mut c_void, &raw mut held as *mut c_void, 4, u32::MAX);
                    }
                }
            }
        }
        LOCK_DEPTH[number as usize].fetch_add(1, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _unlock(number: i32) {
    unsafe {
        let Some(owner) = LOCK_OWNER.get(number as usize) else { return };
        if owner.load(Ordering::Acquire) != GetCurrentThreadId() {
            return;
        }
        if LOCK_DEPTH[number as usize].fetch_sub(1, Ordering::Relaxed) == 1 {
            owner.store(0, Ordering::Release);
            WakeByAddressSingle(owner.as_ptr() as *mut c_void);
        }
    }
}

// ---- tables and variables a program reads ------------------------------------

/// The code page of the C locale's character type: nought, which is how
/// the runtime says "the C locale" - not a code page's number. A program
/// built with MinGW asks before every conversion between narrow and
/// wide, and converts a byte at a time when told nought.
///
/// "C" is the only locale this library has (see `setlocale`), so nought
/// is the only answer.
#[unsafe(no_mangle)]
pub extern "C" fn ___lc_codepage_func() -> u32 {
    0
}

/// The command line as bytes, as the startup code of a program built
/// with MinGW reads it to find where its arguments begin. Set when this
/// library starts.
#[unsafe(no_mangle)]
pub static mut _acmdln: *mut u8 = core::ptr::null_mut();

/// And wide.
#[unsafe(no_mangle)]
pub static mut _wcmdln: *mut u16 = core::ptr::null_mut();

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCommandLineW() -> *const u16;
}

/// Before anything of the program's runs: copies of the two command
/// lines, which are the program's to write on.
pub(super) unsafe fn begin() {
    unsafe {
        _acmdln = _strdup(GetCommandLineA());
        _wcmdln = wide::_wcsdup(GetCommandLineW());
    }
}

/// A pointer that may sit in a table other threads read.
#[repr(transparent)]
pub struct Text(*const u8);
unsafe impl Sync for Text {}

macro_rules! texts {
    ($($t:literal),* $(,)?) => { [$(Text(concat!($t, "\0").as_ptr())),*] };
}

/// How many messages `_sys_errlist` holds: `strerror` of anything from
/// there up is the last one.
#[unsafe(no_mangle)]
pub static _sys_nerr: i32 = 43;

/// The C errors' messages by number, Windows' own wording.
#[unsafe(no_mangle)]
pub static _sys_errlist: [Text; 44] = texts![
    "No error", "Operation not permitted", "No such file or directory", "No such process",
    "Interrupted function call", "Input/output error", "No such device or address", "Arg list too long",
    "Exec format error", "Bad file descriptor", "No child processes", "Resource temporarily unavailable",
    "Not enough space", "Permission denied", "Bad address", "Unknown error", "Resource device", "File exists",
    "Improper link", "No such device", "Not a directory", "Is a directory", "Invalid argument",
    "Too many open files in system", "Too many open files", "Inappropriate I/O control operation",
    "Unknown error", "File too large", "No space left on device", "Invalid seek", "Read-only file system",
    "Too many links", "Broken pipe", "Domain error", "Result too large", "Unknown error",
    "Resource deadlock avoided", "Unknown error", "Filename too long", "No locks available",
    "Function not implemented", "Directory not empty", "Illegal byte sequence", "Unknown error",
];

/// A C error's message: the table's, and its last for a number past it.
pub(super) fn message(number: i32) -> *const u8 {
    let at = if (0..43).contains(&number) { number as usize } else { 43 };
    _sys_errlist[at].0
}

/// A line on the error stream: what the program says it was doing, a
/// colon, and the message for `errno`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn perror(what: *const u8) {
    unsafe {
        let error = standard_streams().add(2);
        if !what.is_null() && *what != 0 {
            fputs(what, error);
            fputs(c": ".as_ptr() as *const u8, error);
        }
        fputs(message(*_errno()), error);
        fputc(b'\n' as i32, error);
    }
}

// ---- numbers and strings -----------------------------------------------------

/// A quotient and a remainder together, in the two halves of the answer:
/// the quotient rounds towards nought and the remainder has the
/// dividend's sign.
#[unsafe(no_mangle)]
pub extern "C" fn div(a: i32, b: i32) -> u64 {
    if b == 0 {
        // Windows' raises the processor's own divide error; so does this.
        return (a / core::hint::black_box(b)) as u64;
    }
    (a.wrapping_div(b) as u32 as u64) | (a.wrapping_rem(b) as u32 as u64) << 32
}

/// A sixty-four-bit whole number from text: spaces, a sign, digits. Past
/// either end is that end and ERANGE.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _atoi64(s: *const u8) -> i64 {
    unsafe {
        let mut p = s;
        while matches!(*p, b' ' | 0x09..=0x0D) {
            p = p.add(1);
        }
        let negative = *p == b'-';
        if negative || *p == b'+' {
            p = p.add(1);
        }
        let (mut value, mut over) = (0u64, false);
        while (*p).is_ascii_digit() {
            match value.checked_mul(10).and_then(|v| v.checked_add((*p - b'0') as u64)) {
                Some(v) => value = v,
                None => over = true,
            }
            p = p.add(1);
        }
        let most = if negative { 1u64 << 63 } else { (1u64 << 63) - 1 };
        if over || value > most {
            return failed(ERANGE, if negative { i64::MIN } else { i64::MAX });
        }
        if negative { (value as i64).wrapping_neg() } else { value as i64 }
    }
}

/// At most `n` bytes of one string onto the end of another, and always a
/// terminator after them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncat(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let end = dst.add(len(dst));
        let mut i = 0;
        while i < n && *src.add(i) != 0 {
            *end.add(i) = *src.add(i);
            i += 1;
        }
        *end.add(i) = 0;
        dst
    }
}

/// Copies bytes with each pair swapped. An odd byte at the end is left
/// where it was.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _swab(from: *const u8, to: *mut u8, bytes: i32) {
    unsafe {
        let mut i = 0usize;
        while i + 1 < bytes.max(0) as usize {
            let (a, b) = (*from.add(i), *from.add(i + 1));
            *to.add(i) = b;
            *to.add(i + 1) = a;
            i += 2;
        }
    }
}

/// The C locale's classes of a character, as the bits the `is...` macros
/// of Microsoft's header test: upper 1, lower 2, digit 4, space 8,
/// punctuation 0x10, control 0x20, blank 0x40, hexadecimal 0x80. The
/// header has a ninth, 0x100 for a letter, which Windows' table does not
/// set for the letters of the C locale: they are letters by being upper
/// or lower.
fn classes(c: u8) -> i32 {
    let mut bits = 0;
    if c.is_ascii_uppercase() {
        bits |= 0x1;
    }
    if c.is_ascii_lowercase() {
        bits |= 0x2;
    }
    if c.is_ascii_digit() {
        bits |= 0x4;
    }
    if matches!(c, b' ' | 0x09..=0x0D) {
        bits |= 0x8;
    }
    if c.is_ascii_punctuation() {
        bits |= 0x10;
    }
    if c.is_ascii_control() {
        bits |= 0x20;
    }
    if c == b' ' {
        bits |= 0x40;
    }
    if c.is_ascii_hexdigit() {
        bits |= 0x80;
    }
    bits
}

/// Which of the asked-for classes a character is in.
#[unsafe(no_mangle)]
pub extern "C" fn _isctype(c: i32, mask: i32) -> i32 {
    if (0..=255).contains(&c) { classes(c as u8) & mask } else { 0 }
}

/// `strtok` with the place it has reached kept by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtok_s(s: *mut u8, set: *const u8, place: *mut *mut u8) -> *mut u8 {
    unsafe {
        if set.is_null() || place.is_null() || (s.is_null() && (*place).is_null()) {
            return failed(EINVAL, core::ptr::null_mut());
        }
        let mut p = if s.is_null() { *place } else { s };
        p = p.add(strspn(p, set));
        if *p == 0 {
            *place = p;
            return core::ptr::null_mut();
        }
        let token = p;
        p = p.add(strcspn(p, set));
        if *p != 0 {
            *p = 0;
            p = p.add(1);
        }
        *place = p;
        token
    }
}

/// The first element of an array that a comparison calls equal to a key,
/// looked for from the start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _lfind(
    key: *const c_void, base: *const c_void, count: *const u32, size: u32,
    compare: unsafe extern "C" fn(*const c_void, *const c_void) -> i32,
) -> *mut c_void {
    unsafe {
        if key.is_null() || count.is_null() || (base.is_null() && *count != 0) || size == 0 {
            return failed(EINVAL, core::ptr::null_mut());
        }
        for i in 0..*count as usize {
            let at = (base as *const u8).add(i * size as usize) as *const c_void;
            if compare(key, at) == 0 {
                return at as *mut c_void;
            }
        }
        core::ptr::null_mut()
    }
}

/// Wide text as bytes in the locale's code page, told how much room
/// there is and how many bytes to make at most; the count it hands back
/// includes the terminator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstombs_s(
    made: *mut usize, into: *mut u8, room: usize, from: *const u16, most: usize,
) -> i32 {
    unsafe {
        if !made.is_null() {
            *made = 0;
        }
        if from.is_null() || (into.is_null() && room != 0) || (!into.is_null() && room == 0) {
            return failed(EINVAL, EINVAL);
        }
        let whole = ucrt::wcstombs(core::ptr::null_mut(), from, 0);
        if whole == usize::MAX {
            if !into.is_null() {
                *into = 0;
            }
            return *_errno();
        }
        if into.is_null() {
            if !made.is_null() {
                *made = whole + 1;
            }
            return 0;
        }
        let wanted = whole.min(most);
        if wanted >= room {
            *into = 0;
            return failed(ERANGE, ERANGE);
        }
        let n = ucrt::wcstombs(into, from, wanted);
        *into.add(n) = 0;
        if !made.is_null() {
            *made = n + 1;
        }
        0
    }
}

/// `_vsnprintf` with its arguments in the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _snprintf(into: *mut u8, size: usize, fmt: *const u8, rest: ...) -> i32 {
    unsafe {
        let args = &rest as *const _ as *const *const u64;
        // A text that exactly fills the buffer is a success with no
        // terminator, as Windows has it: only a longer one is -1.
        let n = _vscprintf(fmt, *args);
        let wrote = _vsnprintf(into, size, fmt, *args);
        if wrote < 0 && n >= 0 && n as usize == size { n } else { wrote }
    }
}

// ---- memory ------------------------------------------------------------------

/// How many bytes a block from `malloc` was asked to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _msize(mem: *mut c_void) -> usize {
    unsafe {
        if mem.is_null() {
            return failed(EINVAL, usize::MAX);
        }
        HeapSize(core::ptr::null_mut(), 0, mem)
    }
}

// ---- streams -----------------------------------------------------------------

/// A string and a line's end on the output stream.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn puts(s: *const u8) -> i32 {
    unsafe {
        if s.is_null() {
            return failed(EINVAL, -1);
        }
        let out = standard_streams().add(1);
        ucrt::_lock_file(out);
        fputs(s, out);
        fputc(b'\n' as i32, out);
        ucrt::_unlock_file(out);
        if ferror(out) != 0 { -1 } else { 0 }
    }
}

/// Where a stream is, in a form `fsetpos` takes back: the offset from
/// the start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetpos(f: *mut FileHandle, into: *mut i64) -> i32 {
    unsafe {
        if f.is_null() || into.is_null() {
            return failed(EINVAL, -1);
        }
        let at = ucrt::_ftelli64(f);
        if at < 0 {
            return -1;
        }
        *into = at;
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsetpos(f: *mut FileHandle, from: *const i64) -> i32 {
    unsafe {
        if f.is_null() || from.is_null() || *from < 0 {
            return failed(EINVAL, -1);
        }
        ucrt::_fseeki64(f, *from, 0)
    }
}

/// How many streams may be open at once: 512 until the program raises
/// it, and never more than 2048 or fewer than it already is.
static MOST_STREAMS: AtomicI32 = AtomicI32::new(512);

#[unsafe(no_mangle)]
pub extern "C" fn _getmaxstdio() -> i32 {
    MOST_STREAMS.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "C" fn _setmaxstdio(most: i32) -> i32 {
    if most > 2048 || most < MOST_STREAMS.load(Ordering::Relaxed) {
        return -1;
    }
    MOST_STREAMS.store(most, Ordering::Relaxed);
    most
}

/// `fopen` with the stream handed back through a pointer and the error
/// as the answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen_s(into: *mut *mut FileHandle, name: *const u8, mode: *const u8) -> i32 {
    unsafe {
        if into.is_null() || name.is_null() || mode.is_null() {
            return failed(EINVAL, EINVAL);
        }
        *into = fopen(name, mode);
        if (*into).is_null() { *_errno() } else { 0 }
    }
}

/// Closes what a stream has open and opens a file in its place: the
/// same stream afterwards, which is how a program points its output
/// somewhere else. If the file cannot be opened the stream is closed and
/// the answer is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn freopen(name: *const u8, mode: *const u8, f: *mut FileHandle) -> *mut FileHandle {
    unsafe {
        if f.is_null() || mode.is_null() || name.is_null() {
            return failed(EINVAL, core::ptr::null_mut());
        }
        let mut wide = [0u16; 260];
        if !widen_name(name, &mut wide) {
            return failed(ENAMETOOLONG, core::ptr::null_mut());
        }
        ucrt::_lock_file(f);
        if (*f).flag & FLAG_OPEN != 0 {
            fclose(f);
        }
        let opened = open_stream_in(f, wide.as_ptr(), mode);
        ucrt::_unlock_file(f);
        opened
    }
}

// ---- time --------------------------------------------------------------------

/// `_time64` in thirty-two bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _time32(into: *mut i32) -> i32 {
    unsafe {
        let now = _time64(core::ptr::null_mut()) as i32;
        if !into.is_null() {
            *into = now;
        }
        now
    }
}

/// The seconds between two times.
#[unsafe(no_mangle)]
pub extern "C" fn difftime(later: i64, earlier: i64) -> f64 {
    (later - earlier) as f64
}

/// `struct __timeb64`: the time in seconds, the thousandths past it, how
/// many minutes the zone is behind universal time, and whether daylight
/// time is on.
#[repr(C)]
pub struct TimeB {
    time: i64,
    thousandths: u16,
    zone: i16,
    daylight: i16,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ftime64(into: *mut TimeB) {
    unsafe {
        if into.is_null() {
            failed(EINVAL, ());
            return;
        }
        let mut now = 0u64;
        GetSystemTimeAsFileTime(&mut now);
        let seconds = (now / 10_000_000) as i64 - 11_644_473_600;
        (*into).time = seconds;
        (*into).thousandths = (now / 10_000 % 1000) as u16;
        (*into).zone = standard_minutes() as i16;
        (*into).daylight = local_of(seconds).1 as i16;
    }
}

/// A broken-down universal time as seconds since 1970, with the fields
/// brought into range and the day of the week and of the year filled in.
/// A time before 1970 is not one this can say: -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mkgmtime64(from: *mut Tm) -> i64 {
    unsafe {
        if from.is_null() {
            return failed(EINVAL, -1);
        }
        let months = (*from).year as i64 * 12 + (*from).mon as i64;
        let year = 1900 + months.div_euclid(12);
        let month = months.rem_euclid(12) + 1;
        let seconds = days_from_civil(year, month, (*from).mday as i64) * 86_400
            + (*from).hour as i64 * 3600
            + (*from).min as i64 * 60
            + (*from).sec as i64;
        if seconds < 0 {
            return failed(EINVAL, -1);
        }
        break_down(seconds, from);
        seconds
    }
}

// ---- the floating-point control word -------------------------------------------

/// MXCSR, the control and status word of the processor's own floating
/// point, read and written.
fn mxcsr() -> u32 {
    let mut word = 0u32;
    unsafe { core::arch::asm!("stmxcsr [{}]", in(reg) &raw mut word, options(nostack)) };
    word
}

fn set_mxcsr(word: u32) {
    unsafe { core::arch::asm!("ldmxcsr [{}]", in(reg) &raw const word, options(nostack, readonly)) };
}

/// MXCSR's exception masks (bits 7 to 12: invalid, denormal, divide by
/// zero, overflow, underflow, inexact) and rounding (bits 13 and 14) as
/// the runtime's own word has them, and back.
///
/// The runtime's bits: inexact 1, underflow 2, overflow 4, divide by
/// zero 8, invalid 0x10, denormal 0x80000; rounding in 0x300, in the
/// processor's order; and two of MXCSR's own that the x87 has no like
/// of, flush-to-zero and denormals-are-zero, in 0x03000000.
fn abstract_control(csr: u32) -> u32 {
    let mut word = 0;
    for (bit, flag) in [(7, 0x10), (8, 0x80000), (9, 0x8), (10, 0x4), (11, 0x2), (12, 0x1)] {
        if csr & 1 << bit != 0 {
            word |= flag;
        }
    }
    word |= (csr >> 13 & 3) << 8;
    if csr & 1 << 15 != 0 {
        word |= 0x0100_0000; // flush to zero
    }
    if csr & 1 << 6 != 0 {
        word |= 0x0200_0000; // denormals are zero
    }
    word
}

fn processor_control(word: u32) -> u32 {
    let mut csr = 0;
    for (bit, flag) in [(7, 0x10), (8, 0x80000), (9, 0x8), (10, 0x4), (11, 0x2), (12, 0x1)] {
        if word & flag != 0 {
            csr |= 1 << bit;
        }
    }
    csr |= (word >> 8 & 3) << 13;
    if word & 0x0100_0000 != 0 {
        csr |= 1 << 15;
    }
    if word & 0x0200_0000 != 0 {
        csr |= 1 << 6;
    }
    csr
}

/// Reads the floating-point control word, and first changes the bits of
/// it that `mask` names to `new`'s. On sixty-four bits the word is
/// MXCSR's: precision cannot be chosen there, and a mask asking for it
/// changes nothing.
#[unsafe(no_mangle)]
pub extern "C" fn _control87(new: u32, mask: u32) -> u32 {
    const CONTROL: u32 = 0x1F80 | 0x8040; // the masks, the rounding, and the two modes
    const SETTABLE: u32 = 0x0008_001F | 0x300 | 0x0300_0000;
    let csr = mxcsr();
    let was = abstract_control(csr);
    let mask = mask & SETTABLE;
    if mask == 0 {
        return was;
    }
    let now = was & !mask | new & mask;
    set_mxcsr(csr & !CONTROL | processor_control(now));
    now
}

#[unsafe(no_mangle)]
pub extern "C" fn _controlfp(new: u32, mask: u32) -> u32 {
    // The same, but the denormal exception's mask is not its to change.
    _control87(new, mask & !0x80000)
}

/// MXCSR's record of what has gone wrong since it was last cleared, in
/// the runtime's bits: inexact 1, underflow 2, overflow 4, divide by zero
/// 8, invalid 0x10, denormal 0x80000.
fn abstract_status(csr: u32) -> u32 {
    let mut word = 0;
    for (bit, flag) in [(0, 0x10), (1, 0x80000), (2, 0x8), (3, 0x4), (4, 0x2), (5, 0x1)] {
        if csr & 1 << bit != 0 {
            word |= flag;
        }
    }
    word
}

/// What has gone wrong in floating point since this was last asked, and
/// the record cleared.
#[unsafe(no_mangle)]
pub extern "C" fn _clearfp() -> u32 {
    let csr = mxcsr();
    set_mxcsr(csr & !0x3F);
    abstract_status(csr)
}

/// The same record, left as it is.
#[unsafe(no_mangle)]
pub extern "C" fn _statusfp() -> u32 {
    abstract_status(mxcsr())
}
