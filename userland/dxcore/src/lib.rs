//! `DXCore.dll`: which graphics and compute adapters there are, asked
//! without starting Direct3D.
//!
//! An adapter in one of its lists is a promise: Direct3D 12, or
//! Direct3D 11 or compute on a driver of Windows' kind, on that
//! hardware. There is no such driver here - what draws, draws through
//! Vulkan, and says so to DXGI - so every list is empty, which is what
//! Windows gives for an attribute no adapter has. A program that finds
//! nothing here goes on to ask DXGI, as it does on a Windows too old for
//! this library.
//!
//! The rest follows from that and is real: a list with nothing in it
//! never goes stale, so a program that asks to be told is registered and
//! never called, and no LUID names an adapter.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;

use alloc::boxed::Box;
use alloc::vec::Vec;
use com::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, IID_IUNKNOWN, S_OK, guid};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

type Object = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

const IID_FACTORY: Guid = guid(0x78EE_5945, 0xC36E, 0x4B13, [0xA6, 0x69, 0x00, 0x5D, 0xD1, 0x1C, 0x0F, 0x06]);
const IID_FACTORY1: Guid = guid(0xD568_2E19, 0x6D21, 0x401C, [0x82, 0x7A, 0x9A, 0x51, 0xA4, 0xEA, 0x35, 0xD7]);
const IID_LIST: Guid = guid(0x526C_7776, 0x40E9, 0x459B, [0xB7, 0x11, 0xF3, 0x2A, 0xD7, 0x6D, 0xFC, 0x28]);

const DXGI_ERROR_INVALID_CALL: i32 = 0x887A_0001u32 as i32;

/// DXCoreNotificationType: a list gone stale, and three about an
/// adapter.
const LIST_STALE: u32 = 0;
const NOTIFICATIONS: u32 = 4;
/// DXCoreAdapterPreference: hardware, low power, high performance.
const PREFERENCES: u32 = 3;
/// DXCoreWorkload: graphics, compute, media, machine learning.
const WORKLOADS: u32 = 4;

unsafe fn put<T>(out: *mut T, value: T) {
    unsafe { out.write_unaligned(value) }
}

/// QueryInterface for an object with one table.
unsafe fn answer(this: Object, iid: *const Guid, out: *mut Object, has: &[Guid]) -> i32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        if !has.contains(&iid.read_unaligned()) {
            put(out, core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        com::add_ref(this);
        put(out, this);
    }
    S_OK
}

// ---- who asked to be told ------------------------------------------------

/// The lists somebody asked to be told about, by cookie. A list is kept
/// for as long as it is asked about.
struct Told {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<(u32, Vec<(u32, usize)>)>,
}

// Only touched with the lock held.
unsafe impl Sync for Told {}

static TOLD: Told = Told { lock: UnsafeCell::new(0), inside: UnsafeCell::new((0, Vec::new())) };

fn told<R>(with: impl FnOnce(&mut (u32, Vec<(u32, usize)>)) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(TOLD.lock.get());
        let result = with(&mut *TOLD.inside.get());
        ReleaseSRWLockExclusive(TOLD.lock.get());
        result
    }
}

// ---- IDXCoreAdapterFactory1 ----------------------------------------------

#[repr(C)]
struct FactoryTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    list: unsafe extern "system" fn(Object, u32, *const Guid, *const Guid, *mut Object) -> i32,
    by_luid: unsafe extern "system" fn(Object, *const u64, *const Guid, *mut Object) -> i32,
    tells: unsafe extern "system" fn(Object, u32) -> bool,
    tell: unsafe extern "system" fn(Object, Object, u32, *const c_void, *mut c_void, *mut u32) -> i32,
    stop_telling: unsafe extern "system" fn(Object, u32) -> i32,
    list_for: unsafe extern "system" fn(Object, u32, u32, u32, *const Guid, *mut Object) -> i32,
}

static FACTORY_TABLE: FactoryTable = FactoryTable {
    query: factory_query,
    add_ref: factory_add_ref,
    release: factory_release,
    list: factory_list,
    by_luid: factory_by_luid,
    tells: factory_tells,
    tell: factory_tell,
    stop_telling: factory_stop_telling,
    list_for: factory_list_for,
};

/// There is one factory, always the same, as on Windows.
static FACTORY: &FactoryTable = &FACTORY_TABLE;

fn factory() -> Object {
    &raw const FACTORY as Object
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DXCoreCreateAdapterFactory(iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { factory_query(factory(), iid, out) }
}

unsafe extern "system" fn factory_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_FACTORY, IID_FACTORY1]) }
}

unsafe extern "system" fn factory_add_ref(_this: Object) -> u32 {
    2
}

unsafe extern "system" fn factory_release(_this: Object) -> u32 {
    1
}

/// The adapters that have every one of the attributes.
unsafe extern "system" fn factory_list(
    _this: Object, count: u32, attributes: *const Guid, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if count == 0 || attributes.is_null() {
            return E_INVALIDARG;
        }
        new_list(iid, out)
    }
}

unsafe extern "system" fn factory_list_for(
    _this: Object, workload: u32, _runtime: u32, _hardware: u32, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if workload >= WORKLOADS {
            return E_INVALIDARG;
        }
        new_list(iid, out)
    }
}

unsafe extern "system" fn factory_by_luid(_this: Object, luid: *const u64, _iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || luid.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    E_INVALIDARG
}

unsafe extern "system" fn factory_tells(_this: Object, what: u32) -> bool {
    what < NOTIFICATIONS
}

/// Only a list can be asked about, since nobody holds an adapter.
unsafe extern "system" fn factory_tell(
    _this: Object, about: Object, what: u32, call: *const c_void, _context: *mut c_void, cookie: *mut u32,
) -> i32 {
    if cookie.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(cookie, 0);
        if call.is_null() {
            return E_POINTER;
        }
        if about.is_null() {
            return E_INVALIDARG;
        }
        if what >= NOTIFICATIONS {
            return DXGI_ERROR_INVALID_CALL;
        }
        let mut list = core::ptr::null_mut();
        if what != LIST_STALE || com::query(about, &IID_LIST, &mut list) < 0 || list.is_null() {
            return E_INVALIDARG;
        }
        let number = told(|(last, all)| {
            // Never 0, and never one that is in use.
            loop {
                *last = last.wrapping_add(1).max(1);
                if !all.iter().any(|&(n, _)| n == *last) {
                    break;
                }
            }
            all.push((*last, list as usize));
            *last
        });
        put(cookie, number);
    }
    S_OK
}

unsafe extern "system" fn factory_stop_telling(_this: Object, cookie: u32) -> i32 {
    let list = told(|(_, all)| {
        let at = all.iter().position(|&(n, _)| n == cookie)?;
        Some(all.swap_remove(at).1 as Object)
    });
    match list {
        Some(list) => {
            unsafe { com::release(list) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

// ---- IDXCoreAdapterList --------------------------------------------------

#[repr(C)]
struct ListTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    adapter: unsafe extern "system" fn(Object, u32, *const Guid, *mut Object) -> i32,
    count: unsafe extern "system" fn(Object) -> u32,
    stale: unsafe extern "system" fn(Object) -> bool,
    factory: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    sort: unsafe extern "system" fn(Object, u32, *const u32) -> i32,
    sorts_by: unsafe extern "system" fn(Object, u32) -> bool,
}

static LIST_TABLE: ListTable = ListTable {
    query: list_query,
    add_ref: list_add_ref,
    release: list_release,
    adapter: list_adapter,
    count: list_count,
    stale: list_stale,
    factory: list_factory,
    sort: list_sort,
    sorts_by: list_sorts_by,
};

#[repr(C)]
struct List {
    table: *const ListTable,
    count: AtomicU32,
}

unsafe fn new_list(iid: *const Guid, out: *mut Object) -> i32 {
    let list = Box::into_raw(Box::new(List { table: &LIST_TABLE, count: AtomicU32::new(1) })) as Object;
    unsafe {
        let result = list_query(list, iid, out);
        list_release(list);
        result
    }
}

unsafe extern "system" fn list_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_LIST]) }
}

unsafe extern "system" fn list_add_ref(this: Object) -> u32 {
    unsafe { &*(this as *const List) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn list_release(this: Object) -> u32 {
    let left = unsafe { &*(this as *const List) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this as *mut List) });
    }
    left
}

unsafe extern "system" fn list_adapter(_this: Object, _index: u32, _iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    E_INVALIDARG
}

unsafe extern "system" fn list_count(_this: Object) -> u32 {
    0
}

unsafe extern "system" fn list_stale(_this: Object) -> bool {
    false
}

unsafe extern "system" fn list_factory(_this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { factory_query(factory(), iid, out) }
}

/// In order, whatever the order.
unsafe extern "system" fn list_sort(_this: Object, count: u32, by: *const u32) -> i32 {
    if count == 0 || by.is_null() { E_INVALIDARG } else { S_OK }
}

unsafe extern "system" fn list_sorts_by(_this: Object, what: u32) -> bool {
    what < PREFERENCES
}
