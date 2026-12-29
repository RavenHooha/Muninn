//! The functions a Unity player imports that Muninn did not have, each
//! called with known inputs and its answer checked.
//!
//! `mnm.exe` - a Unity 6 IL2CPP game - names a few hundred functions
//! across the system libraries that nothing here exported, and the first
//! call to one of them ended the program. They went in together, so they
//! are tested together: kernel32's time, version, locale, list, once and
//! timer calls; user32's window, DPI, key and input calls; and the
//! smaller libraries'. Where a function does real work the check is its
//! result against a value worked out by hand. Where the honest answer is
//! a refusal, the check is that it refuses the documented way - the
//! return value and the error code Windows gives for "not here" - rather
//! than succeeding without having done anything.
//!
//! Every check prints one line. The program ends with 0 when every one
//! passed, and with 1 otherwise; the failing lines say which.

#![no_std]
#![no_main]
#![allow(clippy::missing_safety_doc)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

mod appmodel;
mod chromium;
mod pipes;
mod game;
mod dbghelp;
mod desk;
mod text;
mod handles;
mod k32;
mod libs;
mod net;
mod nls;
mod screen;
mod traps;
mod user32;
mod windows;
mod winsock_db;
mod wwise;

pub type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    pub fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

static PASSED: AtomicU32 = AtomicU32::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);

pub fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

pub fn say_dec(v: u64) {
    let mut buf = [0u8; 20];
    let mut k = buf.len();
    let mut v = v;
    loop {
        k -= 1;
        buf[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(&buf[k..]);
}

pub fn say_hex(v: u64) {
    let mut buf = [0u8; 18];
    buf[0] = b'0';
    buf[1] = b'x';
    let mut k = buf.len();
    let mut v = v;
    loop {
        k -= 1;
        let d = (v & 15) as u8;
        buf[k] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    say(&buf[..2]);
    say(&buf[k..]);
}

/// A heading for a group of checks.
pub fn section(name: &[u8]) {
    say(b"apitest: ");
    say(name);
    say(b"\n");
}

/// One check: a line saying what was expected and whether it held.
/// Carries on either way, so one run reports every failure rather than
/// the first.
pub fn check(ok: bool, what: &[u8]) -> bool {
    if ok {
        PASSED.fetch_add(1, Ordering::Relaxed);
        say(b"  ok    ");
    } else {
        FAILED.fetch_add(1, Ordering::Relaxed);
        say(b"  FAIL  ");
    }
    say(what);
    say(b"\n");
    ok
}

/// A check that also prints the number it was about, for when the
/// failure needs the value to be understood.
pub fn check_val(ok: bool, what: &[u8], value: u64) -> bool {
    if !ok {
        say(b"        (the value was ");
        say_hex(value);
        say(b")\n");
    }
    check(ok, what)
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

pub fn set_last_error(code: u32) {
    unsafe { SetLastError(code) }
}

/// Whether a NUL-terminated UTF-16 string is exactly an ASCII one.
pub fn wide_eq(p: *const u16, s: &str) -> bool {
    if p.is_null() {
        return false;
    }
    let b = s.as_bytes();
    unsafe {
        for (i, &c) in b.iter().enumerate() {
            if p.add(i).read_unaligned() != c as u16 {
                return false;
            }
        }
        p.add(b.len()).read_unaligned() == 0
    }
}

/// Whether the processor has a random generator (RDRAND or RDSEED) -
/// QEMU's default model has neither, and every secure source here then
/// refuses rather than handing out guessable bytes.
pub fn hardware_random() -> bool {
    let one = core::arch::x86_64::__cpuid_count(1, 0);
    let seven = core::arch::x86_64::__cpuid_count(7, 0);
    one.ecx & (1 << 30) != 0 || seven.ebx & (1 << 18) != 0
}

/// An ASCII literal as a NUL-terminated UTF-16 array, made at compile
/// time: `w!("en-US")` is `&[u16; 6]`.
#[macro_export]
macro_rules! w {
    ($s:literal) => {{
        const S: &str = $s;
        const N: usize = S.len() + 1;
        const W: [u16; N] = {
            let b = S.as_bytes();
            let mut o = [0u16; N];
            let mut i = 0;
            while i < b.len() {
                o[i] = b[i] as u16;
                i += 1;
            }
            o
        };
        &W
    }};
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"apitest: what a Unity player imports\n");
    traps::child();
    k32::run();
    traps::run();
    chromium::run();
    pipes::run();
    wwise::run();
    handles::run();
    libs::run();
    user32::run();
    windows::run();
    desk::run();
    text::run();
    screen::run();
    nls::run();
    appmodel::run();
    winsock_db::run();
    game::run();
    dbghelp::run();
    net::run();
    let passed = PASSED.load(Ordering::Relaxed);
    let failed = FAILED.load(Ordering::Relaxed);
    if failed == 0 {
        say(b"apitest: all ");
        say_dec(passed as u64);
        say(b" checks passed\n");
        unsafe { ExitProcess(0) }
    }
    say(b"apitest: ");
    say_dec(failed as u64);
    say(b" of ");
    say_dec((passed + failed) as u64);
    say(b" checks did not pass\n");
    unsafe { ExitProcess(1) }
}

/// What the compiler calls for a slice comparison, a copy or a clear,
/// and there is no C runtime here to provide. Written as plain loops of
/// volatile accesses so the compiler cannot turn them back into calls
/// to themselves.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    for i in 0..n {
        unsafe { d.add(i).write_volatile(s.add(i).read_volatile()) };
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    for i in 0..n {
        unsafe { d.add(i).write_volatile(value as u8) };
    }
    dst
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"apitest: panicked\n");
    unsafe { ExitProcess(199) }
}
