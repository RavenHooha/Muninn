//! What this library stands on: kernel32, a heap, a lock, the log.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
    pub fn SetLastError(code: u32);
    pub fn GetSystemTimeAsFileTime(time: *mut u64);
    pub fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void,
        disposition: u32, flags: u32, template: *mut c_void,
    ) -> *mut c_void;
    pub fn ReadFile(
        file: *mut c_void, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void,
    ) -> i32;
    pub fn SetFilePointerEx(file: *mut c_void, distance: i64, new: *mut i64, method: u32) -> i32;
    pub fn GetFileSizeEx(file: *mut c_void, size: *mut i64) -> i32;
    pub fn CloseHandle(handle: *mut c_void) -> i32;
    pub fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn SwitchToThread() -> i32;
    fn muninn_log(text: *const u8, len: u64);
}

pub fn fail<T>(code: u32, value: T) -> T {
    unsafe { SetLastError(code) };
    value
}

pub fn log(text: &str) {
    unsafe { muninn_log(text.as_ptr(), text.len() as u64) };
}

/// Seconds since 1970, from the machine's clock as Windows reports it.
pub fn now() -> u64 {
    let mut time = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    filetime_to_unix(time)
}

/// FILETIME counts 100 ns from 1601; certificate times are seconds from
/// 1970. Before 1970 is clamped to 0, which no certificate here is valid
/// at.
pub fn filetime_to_unix(time: u64) -> u64 {
    (time / 10_000_000).saturating_sub(11_644_473_600)
}

pub fn unix_to_filetime(seconds: u64) -> u64 {
    (seconds + 11_644_473_600).saturating_mul(10_000_000)
}

// ---- the heap -------------------------------------------------------------

pub struct Heap;

unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // The process heap hands out 16-byte aligned blocks. Anything
        // wanting more gets a larger block, the pointer moved up to the
        // boundary, and the original kept in the word before it.
        if layout.align() <= 16 {
            return unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) as *mut u8 };
        }
        let total = layout.size() + layout.align() + 8;
        let raw = unsafe { HeapAlloc(GetProcessHeap(), 0, total) as *mut u8 };
        if raw.is_null() {
            return raw;
        }
        let aligned = ((raw as usize + 8 + layout.align() - 1) & !(layout.align() - 1)) as *mut u8;
        unsafe { (aligned as *mut usize).sub(1).write(raw as usize) };
        aligned
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: core::alloc::Layout) {
        let raw = if layout.align() <= 16 {
            at
        } else {
            unsafe { (at as *mut usize).sub(1).read() as *mut u8 }
        };
        unsafe { HeapFree(GetProcessHeap(), 0, raw as *mut c_void) };
    }
}

// ---- a lock -----------------------------------------------------------------

/// A spin lock that gives the processor away while it waits. Held for
/// list edits only - never across a file read or a signature check - so
/// a waiter rarely waits at all.
pub struct Lock<T> {
    held: AtomicBool,
    value: core::cell::UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Lock<T> {}
unsafe impl<T: Send> Send for Lock<T> {}

pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Lock<T> {
        Lock { held: AtomicBool::new(false), value: core::cell::UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        while self.held.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { SwitchToThread() };
        }
        Guard { lock: self }
    }
}

impl<T> core::ops::Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> core::ops::DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.held.store(false, Ordering::Release);
    }
}

// ---- small formatting, for the log ---------------------------------------

pub struct Line {
    pub text: alloc::string::String,
}

impl Line {
    pub fn new(start: &str) -> Line {
        Line { text: alloc::string::String::from(start) }
    }
    pub fn s(mut self, part: &str) -> Line {
        self.text.push_str(part);
        self
    }
    pub fn n(mut self, value: u64) -> Line {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        let mut v = value;
        loop {
            at -= 1;
            digits[at] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.text.push_str(core::str::from_utf8(&digits[at..]).unwrap_or("?"));
        self
    }
    pub fn x(mut self, value: u64) -> Line {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.text.push_str("0x");
        let mut started = false;
        for i in (0..16).rev() {
            let d = (value >> (i * 4)) & 0xF;
            if d != 0 || started || i == 0 {
                started = true;
                self.text.push(HEX[d as usize] as char);
            }
        }
        self
    }
    pub fn out(self) {
        log(&self.text);
    }
}
