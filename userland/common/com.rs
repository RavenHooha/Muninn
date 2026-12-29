//! What every library with COM objects in it needs: GUIDs, the errors,
//! and calls through an object's table. Included by path.

#![allow(dead_code)]

use core::ffi::c_void;

/// A GUID as it sits in memory: one 32-bit and two 16-bit numbers in the
/// machine's order, then eight bytes as written.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
    Guid { data1, data2, data3, data4 }
}

/// The interfaces COM itself defines, which differ in the first number.
pub const fn ole(data1: u32) -> Guid {
    guid(data1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

pub const IID_IUNKNOWN: Guid = ole(0);
pub const IID_IAGILEOBJECT: Guid = guid(0x94EA_2B94, 0xE9CC, 0x49E0, [0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90]);

pub const S_OK: i32 = 0;
pub const S_FALSE: i32 = 1;
pub const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
pub const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
pub const E_POINTER: i32 = 0x8000_4003u32 as i32;
pub const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
pub const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

/// The function at a place in an object's table.
pub unsafe fn slot(object: *mut c_void, index: usize) -> *const c_void {
    unsafe { *(*(object as *const *const *const c_void)).add(index) }
}

pub unsafe fn query(object: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    type Query = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
    unsafe { core::mem::transmute::<*const c_void, Query>(slot(object, 0))(object, iid, out) }
}

pub unsafe fn add_ref(object: *mut c_void) -> u32 {
    type AddRef = unsafe extern "system" fn(*mut c_void) -> u32;
    unsafe { core::mem::transmute::<*const c_void, AddRef>(slot(object, 1))(object) }
}

pub unsafe fn release(object: *mut c_void) -> u32 {
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    unsafe { core::mem::transmute::<*const c_void, Release>(slot(object, 2))(object) }
}
