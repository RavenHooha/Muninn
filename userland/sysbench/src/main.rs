//! What the small acts of a program cost: asking the kernel something,
//! waking another thread, being woken.
//!
//! ```text
//! SYSBENCH.EXE            what can be asked of Windows as well
//! SYSBENCH.EXE muninn     and Muninn's own system calls, by number
//! ```
//!
//! In cycles, the best of several goes. It runs on Windows unchanged, but
//! for the second form, whose numbers are other calls there: there it
//! refuses.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(file: Handle, from: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetCommandLineA() -> *const u8;
    fn CreateThread(security: *mut c_void, stack: usize, start: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(object: Handle, ms: u32) -> u32;
    fn CloseHandle(object: Handle) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetSystemInfo(out: *mut SystemInfo);
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetProcAddress(library: Handle, name: *const u8) -> *const c_void;
}

#[repr(C)]
struct SystemInfo {
    what: [u32; 8],
    processors: u32,
    rest: [u32; 3],
}

fn now() -> u64 {
    unsafe {
        core::arch::x86_64::_mm_lfence();
        core::arch::x86_64::_rdtsc()
    }
}

/// `text` and a number, on a line.
fn say(text: &str, n: u64) {
    let mut line = [b' '; 80];
    line[..2].copy_from_slice(b"  ");
    for (to, b) in line[2..].iter_mut().zip(text.bytes()) {
        *to = b;
    }
    let (mut n, mut at) = (n, 72);
    loop {
        line[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
        at -= 1;
    }
    line[73] = b'\n';
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), line.as_ptr(), 74, &mut 0, null_mut()) };
}

fn best(times: u32, each: u64, mut f: impl FnMut()) -> u64 {
    let mut least = u64::MAX;
    for _ in 0..times {
        let began = now();
        f();
        least = least.min(now() - began);
    }
    least / each
}

/// One of Muninn's own calls, that does nothing but come back.
#[inline(always)]
fn nothing() {
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") 4u64 => _, in("rdi") 0u64, out("rcx") _, out("r11") _, options(nostack))
    };
}

static GO: AtomicU32 = AtomicU32::new(0);
static SUM: AtomicU64 = AtomicU64::new(0);
static LEFT: AtomicU32 = AtomicU32::new(0);
const EACH: u64 = 20_000;

unsafe extern "system" fn asker(_: *mut c_void) -> u32 {
    LEFT.fetch_add(1, Ordering::AcqRel);
    while GO.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    let began = now();
    for _ in 0..EACH {
        nothing();
    }
    SUM.fetch_add(now() - began, Ordering::AcqRel);
    LEFT.fetch_sub(1, Ordering::AcqRel);
    0
}

struct Pair {
    to: Handle,
    from: Handle,
}

unsafe extern "system" fn echo(p: *mut c_void) -> u32 {
    let p = unsafe { &*(p as *const Pair) };
    for _ in 0..ROUNDS * GOES {
        unsafe {
            WaitForSingleObject(p.to, u32::MAX);
            SetEvent(p.from);
        }
    }
    0
}
const ROUNDS: u64 = 2_000;
const GOES: u64 = 5;

/// There and back between two threads, each asleep until the other wakes it.
fn round_trip() -> u64 {
    unsafe {
        let p = Pair { to: CreateEventW(null_mut(), 0, 0, null_mut()), from: CreateEventW(null_mut(), 0, 0, null_mut()) };
        let t = CreateThread(null_mut(), 0, echo, &raw const p as *mut c_void, 0, null_mut());
        if t.is_null() {
            say("NO THREAD FOR THE OTHER END", 0);
            return 0;
        }
        let n = best(GOES as u32, ROUNDS, || for _ in 0..ROUNDS {
            SetEvent(p.to);
            WaitForSingleObject(p.from, u32::MAX);
        });
        WaitForSingleObject(t, u32::MAX);
        CloseHandle(t);
        CloseHandle(p.to);
        CloseHandle(p.from);
        n
    }
}

unsafe extern "system" fn sleeper(until: *mut c_void) -> u32 {
    LEFT.fetch_add(1, Ordering::AcqRel);
    unsafe { WaitForSingleObject(until, u32::MAX) };
    LEFT.fetch_sub(1, Ordering::AcqRel);
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    let ours = unsafe {
        let line = GetCommandLineA();
        let mut n = 0;
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        n > 6 && (0..6).all(|i| *line.add(n - 6 + i) == b"muninn"[i])
    };
    let mut info: SystemInfo = unsafe { core::mem::zeroed() };
    unsafe { GetSystemInfo(&mut info) };
    let cores = info.processors.min(64);
    if ours {
        if !this_is_muninn() {
            unsafe { ExitProcess(2) };
        }
        say("a call that does nothing", best(20, 5_000, || for _ in 0..5_000 { nothing() }));
        say("processors", cores as u64);
        for n in [2, 4, 8, 16] {
            if n > cores {
                break;
            }
            GO.store(0, Ordering::Release);
            SUM.store(0, Ordering::Release);
            for _ in 0..n {
                unsafe { CloseHandle(CreateThread(null_mut(), 0, asker, null_mut(), 0, null_mut())) };
            }
            while LEFT.load(Ordering::Acquire) < n {
                core::hint::spin_loop();
            }
            GO.store(1, Ordering::Release);
            while LEFT.load(Ordering::Acquire) > 0 {
                core::hint::spin_loop();
            }
            say(match n { 2 => "the same from two threads at once", 4 => "from four", 8 => "from eight", _ => "from sixteen" },
                SUM.load(Ordering::Acquire) / (EACH * n as u64));
        }
    }
    unsafe {
        let mut lock = 0usize;
        say("a lock taken and let go", best(20, 10_000, || for _ in 0..10_000 {
            AcquireSRWLockExclusive(&mut lock);
            ReleaseSRWLockExclusive(&mut lock);
        }));
        let e = CreateEventW(null_mut(), 1, 0, null_mut());
        say("an event set that nobody waits for", best(20, 1_000, || for _ in 0..1_000 { SetEvent(e); }));
        say("a wait that is over already", best(20, 1_000, || for _ in 0..1_000 { WaitForSingleObject(e, 0); }));
        let name = [b'C' as u16, b':' as u16, b'\\' as u16, 0];
        say("the attributes of C:\\", best(20, 100, || for _ in 0..100 { GetFileAttributesW(name.as_ptr()); }));
        say("there and back between two threads", round_trip());
        // As in a browser: hundreds more that wait for something else.
        let never = CreateEventW(null_mut(), 1, 0, null_mut());
        LEFT.store(0, Ordering::Release);
        let mut made = 0;
        for _ in 0..200 {
            let t = CreateThread(null_mut(), 0x10000, sleeper, never, 0x0001_0000, null_mut());
            if !t.is_null() {
                made += 1;
                CloseHandle(t);
            }
        }
        while LEFT.load(Ordering::Acquire) < made {
            WaitForSingleObject(e, 0);
        }
        say("threads asleep beside them now", made as u64);
        say("an event set that nobody waits for", best(20, 1_000, || for _ in 0..1_000 { SetEvent(e); }));
        say("there and back between two threads", round_trip());
        SetEvent(never);
        while LEFT.load(Ordering::Acquire) > 0 {
            WaitForSingleObject(e, 0);
        }
        ExitProcess(0)
    }
}

/// Its kernel32 has a name in it that no other has.
fn this_is_muninn() -> bool {
    unsafe {
        !GetProcAddress(GetModuleHandleA(b"kernel32.dll\0".as_ptr()), b"muninn_start\0".as_ptr()).is_null()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(3) }
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// The compiler asks for these by name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(to: *mut u8, v: i32, n: usize) -> *mut u8 {
    unsafe { core::arch::asm!("rep stosb", inout("rcx") n => _, inout("rdi") to => _, in("al") v as u8, options(nostack)) };
    to
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    unsafe { core::arch::asm!("rep movsb", inout("rcx") n => _, inout("rdi") to => _, inout("rsi") from => _, options(nostack)) };
    to
}
