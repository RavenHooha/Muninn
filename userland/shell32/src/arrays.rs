//! `IShellItemArray`: several shell items as one list, which is how a
//! dialog hands back the files a person chose and how a program names
//! the files an operation is on.
//!
//! The items may be any program's objects, so each is kept as it was
//! given and asked through its own table. What a list can say is how
//! many there are, each of them, and the attributes they have in common
//! or between them; it has no property store and no handlers
//! (E_NOTIMPL).

use crate::com::{self, E_INVALIDARG, E_NOTIMPL, Guid, IID_IUNKNOWN, S_FALSE, S_OK, guid};
use crate::items::{IID_ISHELLITEM, answer, handed, put};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

type Object = *mut c_void;

const IID_ISHELLITEMARRAY: Guid = guid(0xB63E_A76D, 0x1F85, 0x456F, [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B]);
const IID_IENUMSHELLITEMS: Guid = guid(0x7062_9033, 0xE363, 0x4A28, [0xA5, 0x67, 0x0D, 0xB7, 0x80, 0x06, 0xE6, 0xD7]);
const E_FAIL: i32 = 0x8000_4005u32 as i32;

#[repr(C)]
struct Array {
    table: *const ArrayTable,
    count: AtomicU32,
    items: Vec<Object>,
}

#[repr(C)]
struct ArrayTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    bind: unsafe extern "system" fn(Object, Object, *const Guid, *const Guid, *mut Object) -> i32,
    store: unsafe extern "system" fn(Object, u32, *const Guid, *mut Object) -> i32,
    descriptions: unsafe extern "system" fn(Object, *const c_void, *const Guid, *mut Object) -> i32,
    attributes: unsafe extern "system" fn(Object, u32, u32, *mut u32) -> i32,
    how_many: unsafe extern "system" fn(Object, *mut u32) -> i32,
    item_at: unsafe extern "system" fn(Object, u32, *mut Object) -> i32,
    each: unsafe extern "system" fn(Object, *mut Object) -> i32,
}

static ARRAY: ArrayTable = ArrayTable {
    query: array_query,
    add_ref: array_add_ref,
    release: array_release,
    bind: array_bind,
    store: array_store,
    descriptions: array_descriptions,
    attributes: array_attributes,
    how_many: array_how_many,
    item_at: array_item_at,
    each: array_each,
};

/// A list of these items, each held by it.
fn new_array(items: &[Object]) -> Object {
    for &item in items {
        unsafe { com::add_ref(item) };
    }
    Box::into_raw(Box::new(Array { table: &ARRAY, count: AtomicU32::new(1), items: items.to_vec() })) as Object
}

unsafe fn array<'a>(object: Object) -> &'a Array {
    unsafe { &*(object as *const Array) }
}

unsafe extern "system" fn array_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_ISHELLITEMARRAY]) }
}

unsafe extern "system" fn array_add_ref(this: Object) -> u32 {
    unsafe { array(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn array_release(this: Object) -> u32 {
    let left = unsafe { array(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        let gone = unsafe { Box::from_raw(this as *mut Array) };
        for &item in &gone.items {
            unsafe { com::release(item) };
        }
    }
    left
}

unsafe fn nothing(out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    E_NOTIMPL
}

unsafe extern "system" fn array_bind(
    _this: Object, _context: Object, _handler: *const Guid, _iid: *const Guid, out: *mut Object,
) -> i32 {
    unsafe { nothing(out) }
}

unsafe extern "system" fn array_store(_this: Object, _flags: u32, _iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { nothing(out) }
}

unsafe extern "system" fn array_descriptions(
    _this: Object, _key: *const c_void, _iid: *const Guid, out: *mut Object,
) -> i32 {
    unsafe { nothing(out) }
}

/// The attributes asked about that every item has (SIATTRIBFLAGS_AND,
/// 1) or that any has (SIATTRIBFLAGS_OR, 2). S_OK when that is all of
/// those asked about, S_FALSE when it is not.
unsafe extern "system" fn array_attributes(this: Object, how: u32, asked: u32, out: *mut u32) -> i32 {
    type Attributes = unsafe extern "system" fn(Object, u32, *mut u32) -> i32;
    const OR: u32 = 2;
    if out.is_null() {
        return E_INVALIDARG;
    }
    let any = how & 3 == OR;
    let mut all = if any { 0 } else { asked };
    for &item in &unsafe { array(this) }.items {
        let mut has = 0;
        let r = unsafe { core::mem::transmute::<*const c_void, Attributes>(com::slot(item, 6))(item, asked, &mut has) };
        if r < 0 {
            return r;
        }
        if any { all |= has } else { all &= has }
    }
    unsafe { put(out, all) };
    if all == asked { S_OK } else { S_FALSE }
}

unsafe extern "system" fn array_how_many(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, array(this).items.len() as u32) };
    S_OK
}

unsafe extern "system" fn array_item_at(this: Object, index: u32, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match array(this).items.get(index as usize) {
            Some(&item) => {
                com::add_ref(item);
                put(out, item);
                S_OK
            }
            None => E_FAIL,
        }
    }
}

unsafe extern "system" fn array_each(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, new_walk(&array(this).items, 0)) };
    S_OK
}

// ---- IEnumShellItems -----------------------------------------------------

/// A list's items, and how far through them a reader has got.
#[repr(C)]
struct Walk {
    table: *const WalkTable,
    count: AtomicU32,
    at: AtomicUsize,
    items: Vec<Object>,
}

#[repr(C)]
struct WalkTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    next: unsafe extern "system" fn(Object, u32, *mut Object, *mut u32) -> i32,
    skip: unsafe extern "system" fn(Object, u32) -> i32,
    reset: unsafe extern "system" fn(Object) -> i32,
    copy: unsafe extern "system" fn(Object, *mut Object) -> i32,
}

static WALK: WalkTable = WalkTable {
    query: walk_query,
    add_ref: walk_add_ref,
    release: walk_release,
    next: walk_next,
    skip: walk_skip,
    reset: walk_reset,
    copy: walk_copy,
};

fn new_walk(items: &[Object], at: usize) -> Object {
    for &item in items {
        unsafe { com::add_ref(item) };
    }
    Box::into_raw(Box::new(Walk { table: &WALK, count: AtomicU32::new(1), at: AtomicUsize::new(at), items: items.to_vec() }))
        as Object
}

unsafe fn walk<'a>(object: Object) -> &'a Walk {
    unsafe { &*(object as *const Walk) }
}

impl Walk {
    /// Takes up to `wanted` items, and says where they begin and end.
    fn take(&self, wanted: usize) -> (usize, usize) {
        let end = |at: usize| at.saturating_add(wanted).min(self.items.len());
        let from = self.at.try_update(AcqRel, Acquire, |at| Some(end(at))).unwrap_or(0);
        (from, end(from))
    }
}

unsafe extern "system" fn walk_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_IENUMSHELLITEMS]) }
}

unsafe extern "system" fn walk_add_ref(this: Object) -> u32 {
    unsafe { walk(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn walk_release(this: Object) -> u32 {
    let left = unsafe { walk(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        let gone = unsafe { Box::from_raw(this as *mut Walk) };
        for &item in &gone.items {
            unsafe { com::release(item) };
        }
    }
    left
}

/// S_OK if there were as many as asked for, and S_FALSE with what there
/// was if not.
unsafe extern "system" fn walk_next(this: Object, wanted: u32, out: *mut Object, got: *mut u32) -> i32 {
    if out.is_null() || (got.is_null() && wanted != 1) {
        return E_INVALIDARG;
    }
    unsafe {
        let all = walk(this);
        let (from, to) = all.take(wanted as usize);
        for i in 0..to - from {
            com::add_ref(all.items[from + i]);
            put(out.add(i), all.items[from + i]);
        }
        if from == to && wanted != 0 {
            put(out, core::ptr::null_mut());
        }
        if !got.is_null() {
            put(got, (to - from) as u32);
        }
        if to - from == wanted as usize { S_OK } else { S_FALSE }
    }
}

unsafe extern "system" fn walk_skip(this: Object, wanted: u32) -> i32 {
    let (from, to) = unsafe { walk(this) }.take(wanted as usize);
    if to - from == wanted as usize { S_OK } else { S_FALSE }
}

unsafe extern "system" fn walk_reset(this: Object) -> i32 {
    unsafe { walk(this) }.at.store(0, Release);
    S_OK
}

unsafe extern "system" fn walk_copy(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let all = walk(this);
        put(out, new_walk(&all.items, all.at.load(Acquire)));
    }
    S_OK
}

// ---- making one ----------------------------------------------------------

/// A list of one item.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHCreateShellItemArrayFromShellItem(item: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if item.is_null() || iid.is_null() {
            return E_INVALIDARG;
        }
        // Whatever it is, it is held as the item it says it is.
        let mut as_item = core::ptr::null_mut();
        let r = com::query(item, &IID_ISHELLITEM, &mut as_item);
        if r < 0 {
            return r;
        }
        let list = new_array(&[as_item]);
        com::release(as_item);
        handed(list, iid, out)
    }
}

/// A list of these items, for this system's own libraries: what a dialog
/// hands back when several files were chosen. Not a Windows function;
/// the Windows ways of making a list start from item lists or data
/// objects, which the caller here does not have.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_items(items: *const Object, count: u32, out: *mut Object) -> i32 {
    if out.is_null() || (items.is_null() && count != 0) {
        return E_INVALIDARG;
    }
    unsafe {
        let items = if count == 0 { &[] } else { core::slice::from_raw_parts(items, count as usize) };
        put(out, new_array(items));
    }
    S_OK
}
