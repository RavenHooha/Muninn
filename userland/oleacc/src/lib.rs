//! `oleacc.dll`: Microsoft Active Accessibility, what a screen reader
//! asks a window what is in it through.
//!
//! A program that draws its own controls answers `WM_GETOBJECT` with an
//! `IAccessible` object of its own, wrapped into a number with
//! `LresultFromObject`; whoever asked turns the number back into the
//! object. For a window that does not answer, and for the parts of a
//! window its program never draws, there is a standard object made from
//! what the window system knows (`standard`).
//!
//! An object is only handed over inside the program it belongs to:
//! there is no marshalling between processes here, so a window of
//! another program is always described by its standard object. Inside
//! one program the object itself is handed over, whatever thread asks.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;
mod standard;
mod variant;

use alloc::vec::Vec;
use com::{E_INVALIDARG, Guid, S_FALSE, S_OK, guid, ole};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use variant::Variant;

type Object = *mut c_void;
type Window = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(window: Window) -> i32;
    fn GetWindowThreadProcessId(window: Window, process: *mut u32) -> u32;
    fn SendMessageTimeoutW(window: Window, message: u32, w: usize, l: isize, how: u32, ms: u32,
                           result: *mut usize) -> isize;
}

pub const E_FAIL: i32 = 0x8000_4005u32 as i32;

pub const IID_IDISPATCH: Guid = ole(0x0002_0400);
pub const IID_IENUMVARIANT: Guid = ole(0x0002_0404);
pub const IID_IOLEWINDOW: Guid = ole(0x0000_0114);
pub const IID_IACCESSIBLE: Guid = guid(0x6187_36E0, 0x3C3D, 0x11CF, [0x81, 0x0C, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);

pub unsafe fn put<T>(out: *mut T, value: T) {
    unsafe { out.write_unaligned(value) }
}

// ---- objects as numbers --------------------------------------------------

/// Objects on their way from a window procedure to whoever sent the
/// message, by number.
struct Waiting {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<(u32, Vec<(u32, usize)>)>,
}

// Only touched with the lock held.
unsafe impl Sync for Waiting {}

static WAITING: Waiting = Waiting { lock: UnsafeCell::new(0), inside: UnsafeCell::new((0, Vec::new())) };

fn waiting<R>(with: impl FnOnce(&mut (u32, Vec<(u32, usize)>)) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(WAITING.lock.get());
        let result = with(&mut *WAITING.inside.get());
        ReleaseSRWLockExclusive(WAITING.lock.get());
        result
    }
}

/// The number for an object: which program it is in, above, and which
/// object that was, below. Never negative, since a negative result is
/// how a window procedure passes an error on.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LresultFromObject(iid: *const Guid, _w: usize, object: Object) -> isize {
    if iid.is_null() || object.is_null() {
        return E_INVALIDARG as isize;
    }
    let mut held = core::ptr::null_mut();
    let result = unsafe { com::query(object, iid, &mut held) };
    if result < 0 {
        return result as isize;
    }
    if held.is_null() {
        return E_FAIL as isize;
    }
    let number = waiting(|(last, all)| {
        *last = if *last == i32::MAX as u32 { 1 } else { *last + 1 };
        all.push((*last, held as usize));
        *last
    });
    let process = unsafe { GetCurrentProcessId() } & i32::MAX as u32;
    ((process as u64) << 32 | number as u64) as isize
}

/// The object behind a number, once: the number is spent whether or not
/// the object has the interface asked for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ObjectFromLresult(number: isize, iid: *const Guid, _w: usize, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() || number < 0 {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    if (number as u64 >> 32) as u32 != unsafe { GetCurrentProcessId() } & i32::MAX as u32 {
        return E_FAIL;
    }
    let held = waiting(|(_, all)| {
        let at = all.iter().position(|&(n, _)| n == number as u32)?;
        Some(all.swap_remove(at).1 as Object)
    });
    match held {
        None => E_FAIL,
        Some(object) => unsafe {
            let result = com::query(object, iid, out);
            com::release(object);
            result
        },
    }
}

// ---- windows and their objects -------------------------------------------

/// The standard object for a window, or for a part of it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateStdAccessibleObject(
    window: Window, part: i32, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if window.is_null() || IsWindow(window) == 0 {
            return E_FAIL;
        }
        let Some(object) = standard::new(window, part) else { return E_FAIL };
        let result = com::query(object, iid, out);
        com::release(object);
        result
    }
}

/// The object for a window or a part of it: the window's own if it has
/// one, and the standard one if not. A window that does not answer in
/// time has none of its own.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AccessibleObjectFromWindow(
    window: Window, part: u32, iid: *const Guid, out: *mut Object,
) -> i32 {
    const WM_GETOBJECT: u32 = 0x3D;
    const SMTO_ABORTIFHUNG: u32 = 2;
    const PATIENCE_MS: u32 = 5000;
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if window.is_null() || IsWindow(window) == 0 {
            return E_FAIL;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        if process == GetCurrentProcessId() {
            let mut answer = 0usize;
            // The part goes as the signed number it is.
            let l = part as i32 as isize;
            let sent = SendMessageTimeoutW(window, WM_GETOBJECT, 0, l, SMTO_ABORTIFHUNG, PATIENCE_MS, &mut answer);
            if sent != 0 && answer as isize > 0 && ObjectFromLresult(answer as isize, iid, 0, out) == S_OK {
                return S_OK;
            }
        }
        CreateStdAccessibleObject(window, part as i32, iid, out)
    }
}

/// The window an object belongs to. An object that knows says so
/// itself; one that does not is in the window of what it is part of.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WindowFromAccessibleObject(object: Object, out: *mut Window) -> i32 {
    type GetWindow = unsafe extern "system" fn(Object, *mut Window) -> i32;
    type Parent = unsafe extern "system" fn(Object, *mut Object) -> i32;
    /// More parents than this is a tree that goes round.
    const DEEPEST: usize = 1024;
    if object.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        com::add_ref(object);
        let mut at = object;
        for _ in 0..DEEPEST {
            let mut knows = core::ptr::null_mut();
            if com::query(at, &IID_IOLEWINDOW, &mut knows) >= 0 && !knows.is_null() {
                let ask = core::mem::transmute::<*const c_void, GetWindow>(com::slot(knows, 3));
                let result = ask(knows, out);
                com::release(knows);
                com::release(at);
                return result;
            }
            let ask = core::mem::transmute::<*const c_void, Parent>(com::slot(at, 7));
            let mut above = core::ptr::null_mut();
            let result = ask(at, &mut above);
            com::release(at);
            if result != S_OK || above.is_null() {
                return result;
            }
            // What comes back is an IDispatch, whose table ends before
            // the parent does.
            let mut accessible = core::ptr::null_mut();
            let result = com::query(above, &IID_IACCESSIBLE, &mut accessible);
            com::release(above);
            if result < 0 || accessible.is_null() {
                return result;
            }
            at = accessible;
        }
        com::release(at);
        E_FAIL
    }
}

/// The children of an object, from the one at `start` on: each one an
/// object, or a number to ask its parent about when it is too simple to
/// be one. S_FALSE if there were fewer than asked for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AccessibleChildren(
    object: Object, start: i32, count: i32, children: *mut Variant, got: *mut i32,
) -> i32 {
    type Next = unsafe extern "system" fn(Object, u32, *mut Variant, *mut u32) -> i32;
    type Skip = unsafe extern "system" fn(Object, u32) -> i32;
    type Reset = unsafe extern "system" fn(Object) -> i32;
    type Count = unsafe extern "system" fn(Object, *mut i32) -> i32;
    type Child = unsafe extern "system" fn(Object, *const Variant, *mut Object) -> i32;
    if object.is_null() || children.is_null() || got.is_null() || start < 0 || count < 0 {
        return E_INVALIDARG;
    }
    unsafe {
        for i in 0..count as usize {
            put(children.add(i), Variant::EMPTY);
        }
        put(got, 0);
        let mut filled = 0u32;
        // A number becomes the object it stands for, if there is one.
        let child = core::mem::transmute::<*const c_void, Child>(com::slot(object, 9));
        let whole = |id: i32| {
            let mut whole = core::ptr::null_mut();
            let result = child(object, &Variant::number(id), &mut whole);
            if result == S_OK && !whole.is_null() { Variant::object(whole) } else { Variant::number(id) }
        };
        let mut list = core::ptr::null_mut();
        if com::query(object, &IID_IENUMVARIANT, &mut list) >= 0 && !list.is_null() {
            core::mem::transmute::<*const c_void, Reset>(com::slot(list, 5))(list);
            if start > 0 {
                core::mem::transmute::<*const c_void, Skip>(com::slot(list, 4))(list, start as u32);
            }
            let next = core::mem::transmute::<*const c_void, Next>(com::slot(list, 3));
            let result = next(list, count as u32, children, &mut filled);
            com::release(list);
            if result < 0 {
                return result;
            }
            // Its own count is not taken past the room there is.
            filled = filled.min(count as u32);
            for i in 0..filled as usize {
                if let Some(id) = children.add(i).read_unaligned().as_number() {
                    put(children.add(i), whole(id));
                }
            }
        } else {
            let mut all = 0;
            let result = core::mem::transmute::<*const c_void, Count>(com::slot(object, 8))(object, &mut all);
            if result < 0 {
                return S_FALSE;
            }
            while (filled as i32) < count && start.saturating_add(filled as i32) < all {
                let id = start + filled as i32 + 1;
                put(children.add(filled as usize), whole(id));
                filled += 1;
            }
        }
        put(got, filled as i32);
        if filled as i32 == count { S_OK } else { S_FALSE }
    }
}
