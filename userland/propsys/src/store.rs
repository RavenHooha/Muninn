//! `PSCreateMemoryPropertyStore`: an `IPropertyStore` that keeps its
//! values in memory, in the order they were first set.
//!
//! As on Windows, asking for a key that is not there is a success and
//! VT_EMPTY, and setting one to VT_EMPTY keeps its place. The values are
//! copied in and out with ole32's `PropVariantCopy`, which also says
//! which types can be held.
//!
//! Windows' object has more interfaces - named properties, a stream form,
//! a property bag. A program that asks for one of those is told
//! E_NOINTERFACE.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;

const IID_IPROPERTYSTORE: Guid =
    guid(0x886D_8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);

/// PROPERTYKEY: whose property, and which of them.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Key {
    format: Guid,
    id: u32,
}

/// PROPVARIANT. What is in it is ole32's business.
type Value = [u64; 3];
const EMPTY: Value = [0; 3];

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn PropVariantCopy(to: *mut Value, from: *const Value) -> i32;
    fn PropVariantClear(value: *mut Value) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

#[repr(C)]
pub struct Store {
    table: *const Table,
    count: AtomicU32,
    lock: UnsafeCell<usize>,
    /// Under the lock.
    values: UnsafeCell<Vec<(Key, Value)>>,
}

type This = *mut Store;

#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    get_count: unsafe extern "system" fn(This, *mut u32) -> i32,
    get_at: unsafe extern "system" fn(This, u32, *mut Key) -> i32,
    get_value: unsafe extern "system" fn(This, *const Key, *mut Value) -> i32,
    set_value: unsafe extern "system" fn(This, *const Key, *const Value) -> i32,
    commit: unsafe extern "system" fn(This) -> i32,
}

static TABLE: Table = Table { query: query_interface, add_ref, release, get_count, get_at, get_value, set_value, commit };

impl Store {
    fn with<R>(&self, what: impl FnOnce(&mut Vec<(Key, Value)>) -> R) -> R {
        unsafe {
            AcquireSRWLockExclusive(self.lock.get());
            let result = what(&mut *self.values.get());
            ReleaseSRWLockExclusive(self.lock.get());
            result
        }
    }
}

unsafe extern "system" fn query_interface(this: This, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(core::ptr::null_mut());
        if iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_IPROPERTYSTORE && iid != IID_IAGILEOBJECT {
            return E_NOINTERFACE;
        }
        add_ref(this);
        out.write_unaligned(this as *mut c_void);
        S_OK
    }
}

unsafe extern "system" fn add_ref(this: This) -> u32 {
    unsafe { (*this).count.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: This) -> u32 {
    unsafe {
        let left = (*this).count.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let mut store = Box::from_raw(this);
            for (_, value) in store.values.get_mut() {
                PropVariantClear(value);
            }
        }
        left
    }
}

unsafe extern "system" fn get_count(this: This, out: *mut u32) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned((*this).with(|values| values.len() as u32));
        S_OK
    }
}

unsafe extern "system" fn get_at(this: This, index: u32, out: *mut Key) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        let key = (*this).with(|values| values.get(index as usize).map(|v| v.0));
        out.write_unaligned(key.unwrap_or(Key { format: guid(0, 0, 0, [0; 8]), id: 0 }));
        if key.is_some() { S_OK } else { E_INVALIDARG }
    }
}

unsafe extern "system" fn get_value(this: This, key: *const Key, out: *mut Value) -> i32 {
    unsafe {
        if key.is_null() || out.is_null() {
            return E_POINTER;
        }
        let key = key.read_unaligned();
        out.write_unaligned(EMPTY);
        (*this).with(|values| match values.iter().find(|v| v.0 == key) {
            Some((_, value)) => PropVariantCopy(out, value),
            None => S_OK,
        })
    }
}

unsafe extern "system" fn set_value(this: This, key: *const Key, value: *const Value) -> i32 {
    unsafe {
        if key.is_null() || value.is_null() {
            return E_POINTER;
        }
        let key = key.read_unaligned();
        let mut new = EMPTY;
        let copied = PropVariantCopy(&mut new, value);
        if copied < 0 {
            return copied;
        }
        // The old value is cleared outside the lock: it may be an object,
        // whose last release is somebody else's code.
        let old = (*this).with(|values| {
            if let Some(at) = values.iter_mut().find(|v| v.0 == key) {
                return Ok(core::mem::replace(&mut at.1, new));
            }
            if values.try_reserve(1).is_err() {
                return Err(E_OUTOFMEMORY);
            }
            values.push((key, new));
            Ok(EMPTY)
        });
        let (mut gone, result) = match old {
            Ok(old) => (old, S_OK),
            Err(error) => (new, error),
        };
        PropVariantClear(&mut gone);
        result
    }
}

/// Everything set is there already.
unsafe extern "system" fn commit(_: This) -> i32 {
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PSCreateMemoryPropertyStore(iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        let store = Box::into_raw(Box::new(Store {
            table: &TABLE,
            count: AtomicU32::new(1),
            lock: UnsafeCell::new(0),
            values: UnsafeCell::new(Vec::new()),
        }));
        let result = query_interface(store, iid, out);
        release(store);
        result
    }
}
