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

mod access;
mod menus;
mod appmodel;
mod audio;
mod chromium;
mod com;
mod pipes;
mod pointer;
mod game;
mod gdi;
#[path = "../../common/com.rs"]
mod common;
mod dbghelp;
mod drawing;
mod desk;
mod dialogs;
mod text;
mod times;
mod devices;
mod explorer;
mod family;
mod setup;
mod version;
mod vlc;
mod handles;
mod jobs;
mod k32;
mod libs;
mod messages;
mod net;
mod nls;
mod screen;
mod sections;
mod shared;
mod security;
mod shell;
mod start;
mod tasks;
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
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetCommandLineA() -> *const i8;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

static PASSED: AtomicU32 = AtomicU32::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);

pub fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if WriteConsoleA(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut()) == 0 {
            // On Windows, with the output going to a file or another
            // program.
            WriteFile(out, text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
        }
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

/// The groups of checks, and their names on the command line.
const GROUPS: &[(&str, fn())] = &[
    ("k32", k32::run),
    ("traps", traps::run),
    ("chromium", chromium::run),
    ("messages", messages::run),
    ("pointer", pointer::run),
    ("start", start::run),
    ("pipes", pipes::run),
    ("wwise", wwise::run),
    ("handles", handles::run),
    ("libs", libs::run),
    ("sections", sections::run),
    ("security", security::run),
    ("shell", shell::run),
    ("com", com::run),
    ("devices", devices::run),
    ("setup", setup::run),
    ("explorer", explorer::run),
    ("access", access::run),
    ("version", version::run),
    ("user32", user32::run),
    ("windows", windows::run),
    ("desk", desk::run),
    ("menus", menus::run),
    ("text", text::run),
    ("screen", screen::run),
    ("nls", nls::run),
    ("appmodel", appmodel::run),
    ("winsock_db", winsock_db::run),
    ("game", game::run),
    ("gdi", gdi::run),
    ("drawing", drawing::run),
    ("dbghelp", dbghelp::run),
    ("net", net::run),
    ("family", family::run),
    ("tasks", tasks::run),
    ("shared", shared::run),
    ("jobs", jobs::run),
    ("times", times::run),
    ("audio", audio::run),
    ("dialogs", dialogs::run),
    ("vlc", vlc::run),
];

/// Whether to run a group: all of them, or after `only` those named.
/// `apitest only security nowrite` runs on Windows too, where most of the
/// other groups are about what is Muninn's own.
fn asked_for(name: &str) -> bool {
    let line = unsafe {
        let line = GetCommandLineA() as *const u8;
        let mut n = 0;
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(line, n)
    };
    let mut named = line.split(|&b| b == b' ').skip_while(|&word| word != b"only").skip(1).peekable();
    named.peek().is_none_or(|&word| word == b"nowrite") || named.any(|word| word == name.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"apitest: what a Unity player imports\n");
    traps::child();
    start::child();
    family::child();
    tasks::child();
    shared::child();
    jobs::child();
    explorer::child();
    for &(name, run) in GROUPS {
        if asked_for(name) {
            run();
        }
    }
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
