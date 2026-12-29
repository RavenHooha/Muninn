//! `environ`, `getenv` and `_putenv`.
//!
//! An array of pointers to `NAME=VALUE` strings, ending in a null - not a
//! run of strings, which is the *Windows* environment block. It is made
//! from that before the program runs, without the names that begin with a
//! `=`, which are the shell's directories on each drive. It was empty, and
//! a program that handed it to a child gave the child nothing.
//!
//! A program finds the array through these variables, reads it, and may
//! put one of its own there; what is handed to `_spawnve` is what it holds.

use super::*;
use core::sync::atomic::{AtomicU32, Ordering};

static mut NONE: [*mut u8; 1] = [core::ptr::null_mut()];

#[unsafe(no_mangle)]
pub static mut _environ: *mut *mut u8 = unsafe { (&raw const NONE) as *mut *mut u8 };

/// The same array under its POSIX name, which is what a program ported
/// from Unix declares `extern`.
#[unsafe(no_mangle)]
pub static mut environ: *mut *mut u8 = unsafe { (&raw const NONE) as *mut *mut u8 };

/// And the wide one, which a program built for Unicode asks for.
static mut NONE_WIDE: [*mut u16; 1] = [core::ptr::null_mut()];
#[unsafe(no_mangle)]
pub static mut _wenviron: *mut *mut u16 = unsafe { (&raw const NONE_WIDE) as *mut *mut u16 };

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetEnvironmentStringsA() -> *mut u8;
    fn FreeEnvironmentStringsA(block: *mut u8) -> i32;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(block: *mut u16) -> i32;
    fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32;
    fn SwitchToThread() -> i32;
}

static LOCK: AtomicU32 = AtomicU32::new(0);

fn locked<T>(f: impl FnOnce() -> T) -> T {
    while LOCK.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { SwitchToThread() };
    }
    let r = f();
    LOCK.store(0, Ordering::Release);
    r
}

/// The array of a block's strings, both in memory of this library's own:
/// the pointers first and the strings behind them. None if there is no
/// memory.
unsafe fn array<T: Copy + PartialEq + From<u8>>(block: *const T) -> Option<*mut *mut T> {
    unsafe {
        let zero = T::from(0);
        let (mut units, mut count) = (0, 0);
        while *block.add(units) != zero {
            while *block.add(units) != zero {
                units += 1;
            }
            units += 1;
            count += 1;
        }
        let pointers = (count + 1) * 8;
        let all = malloc(pointers + units * core::mem::size_of::<T>()) as *mut *mut T;
        if all.is_null() {
            return None;
        }
        let strings = (all as *mut u8).add(pointers) as *mut T;
        core::ptr::copy_nonoverlapping(block, strings, units);
        let (mut at, mut kept) = (0, 0);
        while at < units {
            if *strings.add(at) != T::from(b'=') {
                *all.add(kept) = strings.add(at);
                kept += 1;
            }
            while *strings.add(at) != zero {
                at += 1;
            }
            at += 1;
        }
        *all.add(kept) = core::ptr::null_mut();
        Some(all)
    }
}

/// Before anything of the program's runs.
pub(super) unsafe fn begin() {
    unsafe {
        let block = GetEnvironmentStringsA();
        if !block.is_null() {
            if let Some(all) = array(block as *const u8) {
                _environ = all;
                environ = all;
            }
            FreeEnvironmentStringsA(block);
        }
        let block = GetEnvironmentStringsW();
        if !block.is_null() {
            if let Some(all) = array(block as *const u16) {
                _wenviron = all;
            }
            FreeEnvironmentStringsW(block);
        }
    }
}

/// Where a name's entry is in the array, and its value: names are the same
/// whatever their case.
unsafe fn find(name: *const u8, n: usize) -> Option<(usize, *mut u8)> {
    unsafe {
        let mut i = 0;
        while !(*_environ.add(i)).is_null() {
            let entry = *_environ.add(i);
            // Each byte looked at only once the one before it matched, so
            // never past the entry's end.
            if (0..n).all(|k| (*entry.add(k)).eq_ignore_ascii_case(&*name.add(k))) && *entry.add(n) == b'=' {
                return Some((i, entry.add(n + 1)));
            }
            i += 1;
        }
        None
    }
}

/// The value is in the array, and stays there until it is changed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const u8) -> *mut u8 {
    unsafe {
        if name.is_null() || _environ.is_null() {
            return core::ptr::null_mut();
        }
        locked(|| find(name, len(name)).map_or(core::ptr::null_mut(), |(_, value)| value))
    }
}

/// `NAME=VALUE` sets one, and `NAME=` takes it away: in the array, and for
/// the process, which is where a child started any other way gets it.
///
/// The old entry and the old array are not freed: the program may have
/// kept either.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _putenv(entry: *const u8) -> i32 {
    unsafe {
        let equals = if entry.is_null() { core::ptr::null_mut() } else { strchr(entry, b'=' as i32) };
        if equals.is_null() || equals as *const u8 == entry {
            return failed(EINVAL, -1);
        }
        let n = equals as usize - entry as usize;
        let whole = len(entry);
        let kept = _strdup(entry);
        let name = _strdup(entry);
        if kept.is_null() || name.is_null() {
            free(kept as *mut c_void);
            free(name as *mut c_void);
            return failed(ENOMEM, -1);
        }
        *name.add(n) = 0;
        let gone = whole == n + 1;
        let done = locked(|| {
            let mut count = 0;
            while !(*_environ.add(count)).is_null() {
                count += 1;
            }
            match (find(entry, n), gone) {
                (Some((i, _)), false) => *_environ.add(i) = kept,
                (Some((i, _)), true) => {
                    for k in i..count {
                        *_environ.add(k) = *_environ.add(k + 1);
                    }
                }
                (None, true) => {}
                (None, false) => {
                    let all = malloc((count + 2) * 8) as *mut *mut u8;
                    if all.is_null() {
                        return false;
                    }
                    core::ptr::copy_nonoverlapping(_environ, all, count);
                    *all.add(count) = kept;
                    *all.add(count + 1) = core::ptr::null_mut();
                    _environ = all;
                    environ = all;
                }
            }
            true
        });
        let set = done && SetEnvironmentVariableA(name, if gone { core::ptr::null() } else { equals.add(1) }) != 0;
        free(name as *mut c_void);
        if gone || !done {
            free(kept as *mut c_void);
        }
        // Taking away one that was not there is no failure.
        if set || gone { 0 } else { failed(ENOMEM, -1) }
    }
}
