//! A lock, a bell and a thread, for libraries that play. Included by path,
//! beside `sound.rs`.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn CreateThread(security: *const c_void, stack: usize, run: extern "system" fn(*mut c_void) -> u32,
                    with: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
}
#[link(name = "api-ms-win-core-synch-l1-2-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn WaitOnAddress(at: *const c_void, was: *const c_void, size: usize, ms: u32) -> i32;
    fn WakeByAddressAll(at: *const c_void);
}

/// A slim lock with what it is for inside.
pub struct Lock<T> {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<T>,
}

// What is inside is only reached with the lock held.
unsafe impl<T> Sync for Lock<T> {}
unsafe impl<T> Send for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(inside: T) -> Lock<T> {
        Lock { lock: UnsafeCell::new(0), inside: UnsafeCell::new(inside) }
    }

    /// Runs `f` with it.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        unsafe {
            AcquireSRWLockExclusive(self.lock.get());
            let r = f(&mut *self.inside.get());
            ReleaseSRWLockExclusive(self.lock.get());
            r
        }
    }
}

pub const INFINITE: u32 = u32::MAX;

/// Something a thread sleeps on until it is called.
pub struct Bell(AtomicU32);

impl Bell {
    pub const fn new() -> Bell {
        Bell(AtomicU32::new(0))
    }
    /// What it reads before the thread looks at whether there is work.
    pub fn read(&self) -> u32 {
        self.0.load(Acquire)
    }
    pub fn wait(&self, was: u32, ms: u32) {
        unsafe { WaitOnAddress(self.0.as_ptr() as *const c_void, &raw const was as *const c_void, 4, ms) };
    }
    pub fn ring(&self) {
        self.0.fetch_add(1, AcqRel);
        unsafe { WakeByAddressAll(self.0.as_ptr() as *const c_void) };
    }
}

/// Starts a thread of the library's own.
pub fn begin(run: extern "system" fn(*mut c_void) -> u32, with: *mut c_void) -> bool {
    const STACK_SIZE_PARAM_IS_A_RESERVATION: u32 = 0x1_0000;
    unsafe {
        let thread = CreateThread(core::ptr::null(), 64 << 10, run, with,
            STACK_SIZE_PARAM_IS_A_RESERVATION, core::ptr::null_mut());
        if thread.is_null() {
            return false;
        }
        CloseHandle(thread);
        true
    }
}
