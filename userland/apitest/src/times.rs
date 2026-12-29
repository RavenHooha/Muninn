//! What a wait that need not wait costs, in nanoseconds: what a game does
//! thousands of times a frame. The figures are for comparing one build
//! with the next, and with Windows on the same machine; the checks are
//! only that each did what it was timed doing.

use crate::{check, say, say_dec, section};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicUsize, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: *mut c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn CreateSemaphoreW(security: *mut c_void, first: i32, most: i32, name: *const u16) -> Handle;
    fn CreateMutexW(security: *mut c_void, owned: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn ReleaseSemaphore(h: Handle, add: i32, before: *mut i32) -> i32;
    fn ReleaseMutex(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn WaitForMultipleObjects(n: u32, h: *const Handle, all: i32, ms: u32) -> u32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: extern "system" fn(*mut c_void) -> u32, with: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn QueryPerformanceCounter(into: *mut i64) -> i32;
    fn QueryPerformanceFrequency(into: *mut i64) -> i32;
    fn GetCurrentThreadId() -> u32;
}

const TIMES: u32 = 20_000;

/// The best of five goes at `TIMES` of something, for each one of them.
fn time(what: &[u8], times: u32, mut f: impl FnMut() -> bool) {
    let mut hz = 0i64;
    unsafe { QueryPerformanceFrequency(&mut hz) };
    let mut best = u64::MAX;
    let mut right = true;
    for _ in 0..5 {
        let (mut from, mut to) = (0i64, 0i64);
        unsafe { QueryPerformanceCounter(&mut from) };
        for _ in 0..times {
            right &= f();
        }
        unsafe { QueryPerformanceCounter(&mut to) };
        best = best.min((to - from) as u64 * 1_000_000_000 / hz.max(1) as u64 / times as u64);
    }
    say(b"        ");
    say_dec(best);
    say(b" ns: ");
    say(what);
    say(b"\n");
    check(right, what);
}

static PAIR: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

extern "system" fn answers(_: *mut c_void) -> u32 {
    let (ask, answer) = (PAIR[0].load(Ordering::Relaxed) as Handle, PAIR[1].load(Ordering::Relaxed) as Handle);
    for _ in 0..5 * 500 {
        unsafe {
            WaitForSingleObject(ask, u32::MAX);
            SetEvent(answer);
        }
    }
    0
}

pub fn run() {
    section(b"what waits cost");
    unsafe {
        let auto = CreateEventW(null_mut(), 0, 0, null());
        let manual = CreateEventW(null_mut(), 1, 1, null());
        let count = CreateSemaphoreW(null_mut(), 0, 100, null());
        let lock = CreateMutexW(null_mut(), 0, null());
        time(b"GetCurrentThreadId", TIMES, || GetCurrentThreadId() != 0);
        time(b"a wait for an event that is set", TIMES, || WaitForSingleObject(manual, u32::MAX) == 0);
        time(b"a look at one that is not", TIMES, || WaitForSingleObject(auto, 0) == 0x102);
        time(b"SetEvent, and the wait", TIMES, || SetEvent(auto) == 1 && WaitForSingleObject(auto, u32::MAX) == 0);
        time(b"SetEvent of one that is set", TIMES, || SetEvent(manual) == 1);
        time(b"ReleaseSemaphore, and the wait", TIMES,
             || ReleaseSemaphore(count, 1, null_mut()) == 1 && WaitForSingleObject(count, u32::MAX) == 0);
        time(b"a mutex taken and let go", TIMES, || WaitForSingleObject(lock, u32::MAX) == 0 && ReleaseMutex(lock) == 1);
        let eight = [auto, auto, auto, auto, auto, auto, auto, manual];
        time(b"WaitForMultipleObjects, the last of eight set", TIMES, || WaitForMultipleObjects(8, eight.as_ptr(), 0, u32::MAX) == 7);
        let answer = CreateEventW(null_mut(), 0, 0, null());
        PAIR[0].store(auto as usize, Ordering::Relaxed);
        PAIR[1].store(answer as usize, Ordering::Relaxed);
        let thread = CreateThread(null_mut(), 0, answers, null_mut(), 0, null_mut());
        time(b"another thread asked, and its answer", 500, || SetEvent(auto) == 1 && WaitForSingleObject(answer, 5000) == 0);
        check(WaitForSingleObject(thread, 5000) == 0, b"and it is done");
        for h in [auto, manual, count, lock, answer, thread] {
            CloseHandle(h);
        }
    }
}
