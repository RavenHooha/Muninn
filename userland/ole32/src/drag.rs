//! Dragging, and the rest of what Chromium's browser asks of OLE as it
//! makes its window.
//!
//! A window is made a place to drop on by giving OLE an object for it
//! (`RegisterDragDrop`); OLE holds the object and calls it as something
//! is dragged over the window. That is kept as Windows keeps it - one
//! object to a window, held until it is revoked - and the object is
//! never called, because nothing is ever dragged: `DoDragDrop`, which
//! runs a drag from the pointer's button going down to its coming up,
//! follows no pointer here and says the drag was cancelled.
//!
//! The answers, and which is refused when, are Windows 11's, asked.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::com::*;
use crate::init;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(window: *mut c_void) -> i32;
}

const DRAGDROP_E_NOTREGISTERED: i32 = 0x8004_0100u32 as i32;
const DRAGDROP_E_ALREADYREGISTERED: i32 = 0x8004_0101u32 as i32;
const DRAGDROP_E_INVALIDHWND: i32 = 0x8004_0102u32 as i32;
const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
const CO_E_NOT_SUPPORTED: i32 = 0x8000_4021u32 as i32;

/// The windows that can be dropped on, each with its object.
struct Targets {
    lock: UnsafeCell<usize>,
    all: UnsafeCell<Vec<(usize, usize)>>,
}

// Only reached with the lock held.
unsafe impl Sync for Targets {}

static TARGETS: Targets = Targets { lock: UnsafeCell::new(0), all: UnsafeCell::new(Vec::new()) };

fn targets<R>(f: impl FnOnce(&mut Vec<(usize, usize)>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(TARGETS.lock.get());
        let r = f(&mut *TARGETS.all.get());
        ReleaseSRWLockExclusive(TARGETS.lock.get());
        r
    }
}

/// Makes a window a place to drop on. The thread has to have set OLE
/// up. Windows' word for one that has not, in a program that has not
/// used OLE yet, is that there is no memory; once another thread has,
/// it says other things and may keep the object all the same. Here it
/// is the first answer always, and nothing is kept.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterDragDrop(window: *mut c_void, target: *mut c_void) -> i32 {
    if !init::ole_is_up() {
        return E_OUTOFMEMORY;
    }
    if target.is_null() {
        return E_INVALIDARG;
    }
    if unsafe { IsWindow(window) } == 0 {
        return DRAGDROP_E_INVALIDHWND;
    }
    let taken = targets(|all| {
        // A window that has gone took its registration with it, and its
        // number may be another's by now.
        let gone: Vec<usize> = all.iter().filter(|(w, _)| unsafe { IsWindow(*w as *mut c_void) } == 0).map(|(_, t)| *t).collect();
        all.retain(|(w, _)| unsafe { IsWindow(*w as *mut c_void) } != 0);
        if all.iter().any(|(w, _)| *w == window as usize) {
            return Err(gone);
        }
        all.push((window as usize, target as usize));
        Ok(gone)
    });
    let (gone, answer) = match taken {
        Ok(gone) => {
            unsafe { add_ref(target) };
            (gone, S_OK)
        }
        Err(gone) => (gone, DRAGDROP_E_ALREADYREGISTERED),
    };
    for object in gone {
        unsafe { release(object as *mut c_void) };
    }
    answer
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RevokeDragDrop(window: *mut c_void) -> i32 {
    let found = targets(|all| {
        let at = all.iter().position(|(w, _)| *w == window as usize)?;
        Some(all.remove(at).1)
    });
    match found {
        Some(object) => {
            unsafe { release(object as *mut c_void) };
            S_OK
        }
        None if init::ole_is_up() && unsafe { IsWindow(window) } == 0 => DRAGDROP_E_INVALIDHWND,
        None => DRAGDROP_E_NOTREGISTERED,
    }
}

/// Runs a drag of `data`, asking `source` as it goes, until the button
/// comes up over somewhere that takes it. No pointer is followed, so it
/// is over as it begins: cancelled, with nothing done to the data.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DoDragDrop(data: *mut c_void, source: *mut c_void, _allowed: u32, effect: *mut u32) -> i32 {
    const DROPEFFECT_NONE: u32 = 0;
    if data.is_null() || source.is_null() || effect.is_null() {
        return E_INVALIDARG;
    }
    unsafe { effect.write_unaligned(DROPEFFECT_NONE) };
    DRAGDROP_S_CANCEL
}

/// Lets the program an object lives in bring its window to the front.
/// Every object here lives in the program that has it, which may
/// already: Windows' answer for an object that is not another program's
/// is that it has no such interface.
#[unsafe(no_mangle)]
pub extern "win64" fn CoAllowSetForegroundWindow(object: *mut c_void, _reserved: *mut c_void) -> i32 {
    if object.is_null() { E_INVALIDARG } else { E_NOINTERFACE }
}

/// Gives a thread's apartment an object to ask how to treat calls that
/// arrive while it is busy, and those it makes that are kept waiting.
/// No call arrives from elsewhere, so it is kept and never asked. Only a
/// thread with an apartment of its own may have one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoRegisterMessageFilter(filter: *mut c_void, old: *mut *mut c_void) -> i32 {
    let Some(was) = init::swap_filter(filter) else { return CO_E_NOT_SUPPORTED };
    unsafe {
        if !filter.is_null() {
            add_ref(filter);
        }
        // The reference kept for the old one goes with it: to the caller,
        // or nowhere.
        if !old.is_null() {
            old.write_unaligned(was);
        } else if !was.is_null() {
            release(was);
        }
    }
    S_OK
}

/// Keeps the multithreaded apartment there, though no thread has made
/// it, until the cookie is given back.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoIncrementMTAUsage(cookie: *mut *mut c_void) -> i32 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    init::hold_free(true);
    let made = 0x4D54_0000 + 16 * (NEXT.fetch_add(1, Ordering::Relaxed) + 1);
    unsafe { cookie.write_unaligned(made as *mut c_void) };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "win64" fn CoDecrementMTAUsage(cookie: *mut c_void) -> i32 {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    init::hold_free(false);
    S_OK
}
