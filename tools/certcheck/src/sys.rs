//! What crypt32's sys.rs gives the rest of it, on the host: the same
//! names over the host's own Windows, and the Windows directory taken
//! from MUNINN_WINDIR so the root store comes from a test hive.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn SetLastError(code: u32);
    fn GetSystemTimeAsFileTime(time: *mut u64);
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32,
                       flags: u32, template: *mut c_void) -> *mut c_void;
    pub fn ReadFile(file: *mut c_void, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    pub fn SetFilePointerEx(file: *mut c_void, distance: i64, new: *mut i64, method: u32) -> i32;
    pub fn GetFileSizeEx(file: *mut c_void, size: *mut i64) -> i32;
    pub fn CloseHandle(handle: *mut c_void) -> i32;
}

pub unsafe fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32 {
    let dir = std::env::var("MUNINN_WINDIR").unwrap_or_else(|_| "C:\\".into());
    let wide: Vec<u16> = dir.encode_utf16().collect();
    let n = wide.len().min(room as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(wide.as_ptr(), into, n);
        *into.add(n) = 0;
    }
    n as u32
}

pub fn fail<T>(code: u32, value: T) -> T {
    unsafe { SetLastError(code) };
    value
}

pub fn log(text: &str) {
    println!("[log] {text}");
}

pub static OVERRIDE_NOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn now() -> u64 {
    let o = OVERRIDE_NOW.load(Ordering::Relaxed);
    if o != 0 {
        return o;
    }
    let mut time = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    filetime_to_unix(time)
}

pub fn filetime_to_unix(time: u64) -> u64 {
    (time / 10_000_000).saturating_sub(11_644_473_600)
}

pub fn unix_to_filetime(seconds: u64) -> u64 {
    (seconds + 11_644_473_600).saturating_mul(10_000_000)
}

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
            std::thread::yield_now();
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

pub struct Line {
    pub text: String,
}
impl Line {
    pub fn new(start: &str) -> Line {
        Line { text: start.into() }
    }
    pub fn s(mut self, part: &str) -> Line {
        self.text.push_str(part);
        self
    }
    pub fn n(mut self, value: u64) -> Line {
        self.text.push_str(&value.to_string());
        self
    }
    pub fn x(mut self, value: u64) -> Line {
        self.text.push_str(&format!("{value:#x}"));
        self
    }
    pub fn out(self) {
        log(&self.text);
    }
}
