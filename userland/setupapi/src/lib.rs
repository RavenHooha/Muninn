//! `setupapi.dll`: sets of devices, over a device tree that is a root
//! with nothing under it (`cfgmgr32`).
//!
//! DXVK walks the monitor interface class through these to find each
//! monitor's registry key and read its EDID out of it; Unity and Chromium
//! look for gamepads among the HID interfaces, and Chromium for serial
//! ports and USB devices. Muninn's drivers are the kernel's own and no
//! program is shown them, so every class is empty: a state Windows itself
//! produces, on a machine whose monitors are all unplugged, and a caller
//! takes a path its author already wrote.
//!
//! A set is real: it is made, holds what is put in it, and is gone when
//! it is destroyed. What can be in one is the root, `HTREE\ROOT\0`, which
//! is also what all devices of all classes are, and it answers with the
//! properties cfgmgr32 has for it. No other device can be opened
//! (SPAPI_E_NO_SUCH_DEVINST), and no interface
//! (SPAPI_E_NO_SUCH_DEVICE_INTERFACE). The errors are Windows 11's.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;

use com::{Guid, guid};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
}

#[link(name = "cfgmgr32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CM_Locate_DevNodeW(out: *mut u32, id: *const u16, flags: u32) -> u32;
    fn CM_Get_Device_ID_List_SizeW(size: *mut u32, filter: *const u16, flags: u32) -> u32;
    fn CM_Get_DevNode_PropertyW(
        node: u32, key: *const u8, kind: *mut u32, buffer: *mut u8, size: *mut u32, flags: u32,
    ) -> u32;
}

const CR_SUCCESS: u32 = 0;
const CR_NO_SUCH_DEVNODE: u32 = 0x0D;
const CR_BUFFER_SMALL: u32 = 0x1A;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const SPAPI_E_CLASS_MISMATCH: u32 = 0xE000_0201;
const SPAPI_E_KEY_DOES_NOT_EXIST: u32 = 0xE000_0204;
const SPAPI_E_INVALID_DEVINST_NAME: u32 = 0xE000_0205;
const SPAPI_E_NO_SUCH_DEVINST: u32 = 0xE000_020B;
const SPAPI_E_NO_SUCH_DEVICE_INTERFACE: u32 = 0xE000_0225;

const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;
const ROOT: u32 = 1;
/// The root's class, which is none.
const NO_CLASS: Guid = guid(0, 0, 0, [0; 8]);

/// SP_DEVINFO_DATA.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Device {
    size: u32,
    class: Guid,
    node: u32,
    reserved: usize,
}

const DEVICE_SIZE: u32 = size_of::<Device>() as u32;

// ---- the sets ----------------------------------------------------------

#[derive(Clone, Copy)]
struct Set {
    /// What its handle is: never one that was given out before.
    handle: usize,
    /// The only class a device in it may be of.
    class: Guid,
    root: bool,
}

struct Sets {
    lock: UnsafeCell<usize>,
    all: UnsafeCell<Vec<Set>>,
    last: UnsafeCell<usize>,
}

unsafe impl Sync for Sets {}

static SETS: Sets =
    Sets { lock: UnsafeCell::new(0), all: UnsafeCell::new(Vec::new()), last: UnsafeCell::new(0x5D10_0000) };

fn with<T>(f: impl FnOnce(&mut Vec<Set>, &mut usize) -> T) -> T {
    unsafe {
        AcquireSRWLockExclusive(SETS.lock.get());
        let result = f(&mut *SETS.all.get(), &mut *SETS.last.get());
        ReleaseSRWLockExclusive(SETS.lock.get());
        result
    }
}

fn new_set(class: Guid, root: bool) -> Handle {
    with(|sets, last| {
        *last += 8;
        sets.push(Set { handle: *last, class, root });
        *last as Handle
    })
}

fn set_of(handle: Handle) -> Result<Set, u32> {
    with(|sets, _| sets.iter().find(|s| s.handle == handle as usize).copied()).ok_or(ERROR_INVALID_HANDLE)
}

/// TRUE, or FALSE and why.
fn answer(result: Result<(), u32>) -> i32 {
    unsafe { SetLastError(result.err().unwrap_or(0)) };
    result.is_ok() as i32
}

/// A set's handle, or INVALID_HANDLE_VALUE and why.
fn answer_set(result: Result<Handle, u32>) -> Handle {
    unsafe { SetLastError(result.err().unwrap_or(0)) };
    result.unwrap_or(INVALID_HANDLE_VALUE)
}

/// Fails unless this is the root as a set that has it describes it.
unsafe fn known(set: &Set, device: *const Device) -> Result<(), u32> {
    if device.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Its size first: what says another is not read as one.
    let good = unsafe {
        (device as *const u32).read_unaligned() == DEVICE_SIZE && (&raw const (*device).node).read_unaligned() == ROOT
    };
    if good && set.root { Ok(()) } else { Err(ERROR_INVALID_PARAMETER) }
}

unsafe fn describe(device: *mut Device) -> Result<(), u32> {
    unsafe {
        if (device as *const u32).read_unaligned() != DEVICE_SIZE {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        device.write_unaligned(Device { size: DEVICE_SIZE, class: NO_CLASS, node: ROOT, reserved: 0 });
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiCreateDeviceInfoList(class: *const Guid, _parent: Handle) -> Handle {
    let class = if class.is_null() { NO_CLASS } else { unsafe { class.read_unaligned() } };
    answer_set(Ok(new_set(class, false)))
}

/// The devices of a class, or with an interface of one; `enumerator` is
/// the bus to look on or, for interfaces, the device.
unsafe fn class_devices(class: *const Guid, enumerator: *const u16, flags: u32) -> Result<Handle, u32> {
    const DIGCF_ALLCLASSES: u32 = 0x4;
    const DIGCF_DEVICEINTERFACE: u32 = 0x10;
    const CM_GETIDLIST_FILTER_ENUMERATOR: u32 = 1;
    let all = flags & DIGCF_ALLCLASSES != 0;
    if class.is_null() && !all {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let of = if all { NO_CLASS } else { unsafe { class.read_unaligned() } };
    if flags & DIGCF_DEVICEINTERFACE != 0 {
        let mut node = 0;
        let found = enumerator.is_null()
            || matches!(unsafe { CM_Locate_DevNodeW(&mut node, enumerator, 0) }, CR_SUCCESS | CR_NO_SUCH_DEVNODE);
        // The root has no interface.
        return if found { Ok(new_set(of, false)) } else { Err(ERROR_INVALID_DATA) };
    }
    if !all {
        return Ok(new_set(of, false));
    }
    let filter = if enumerator.is_null() { 0 } else { CM_GETIDLIST_FILTER_ENUMERATOR };
    let mut size = 0;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, enumerator, filter) } != CR_SUCCESS {
        return Err(ERROR_INVALID_DATA);
    }
    // The end of the list alone is one character.
    Ok(new_set(of, size > 1))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiGetClassDevsW(
    class: *const Guid, enumerator: *const u16, _parent: Handle, flags: u32,
) -> Handle {
    answer_set(unsafe { class_devices(class, enumerator, flags) })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiGetClassDevsA(
    class: *const Guid, enumerator: *const u8, _parent: Handle, flags: u32,
) -> Handle {
    // As long as a device's id may be; a longer name is of nothing.
    let mut wide = [0u16; 200];
    let mut name = core::ptr::null();
    if !enumerator.is_null() {
        if unsafe { MultiByteToWideChar(0, 0, enumerator, -1, wide.as_mut_ptr(), wide.len() as i32) } == 0 {
            return answer_set(Err(ERROR_INVALID_DATA));
        }
        name = wide.as_ptr();
    }
    answer_set(unsafe { class_devices(class, name, flags) })
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiDestroyDeviceInfoList(set: Handle) -> i32 {
    answer(with(|sets, _| match sets.iter().position(|s| s.handle == set as usize) {
        Some(at) => {
            sets.swap_remove(at);
            Ok(())
        }
        None => Err(ERROR_INVALID_HANDLE),
    }))
}

// ---- devices -----------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiEnumDeviceInfo(set: Handle, index: u32, device: *mut Device) -> i32 {
    answer(set_of(set).and_then(|set| {
        if index != 0 || !set.root {
            return Err(ERROR_NO_MORE_ITEMS);
        }
        if device.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        unsafe { describe(device) }
    }))
}

/// Puts a device in a set, by its id. No id, or an empty one, is the
/// root's.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiOpenDeviceInfoW(
    set: Handle, id: *const u16, _parent: Handle, flags: u32, device: *mut Device,
) -> i32 {
    /// DIOD_INHERIT_CLASSDRVS and DIOD_CANCEL_REMOVE.
    const DIOD_BITS: u32 = 6;
    answer(set_of(set).and_then(|found| {
        if flags & !DIOD_BITS != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        let mut node = 0;
        match unsafe { CM_Locate_DevNodeW(&mut node, id, 0) } {
            CR_SUCCESS => {}
            CR_NO_SUCH_DEVNODE => return Err(SPAPI_E_NO_SUCH_DEVINST),
            _ => return Err(SPAPI_E_INVALID_DEVINST_NAME),
        }
        if found.class != NO_CLASS {
            return Err(SPAPI_E_CLASS_MISMATCH);
        }
        with(|sets, _| {
            if let Some(s) = sets.iter_mut().find(|s| s.handle == set as usize) {
                s.root = true;
            }
        });
        if device.is_null() { Ok(()) } else { unsafe { describe(device) } }
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiGetDevicePropertyW(
    set: Handle, device: *const Device, key: *const u8, kind: *mut u32, buffer: *mut u8, room: u32,
    required: *mut u32, flags: u32,
) -> i32 {
    answer(set_of(set).and_then(|set| unsafe {
        known(&set, device)?;
        if flags != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        if key.is_null() {
            return Err(ERROR_INVALID_DATA);
        }
        if kind.is_null() || buffer.is_null() && room != 0 {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let (mut is, mut size) = (0, room);
        let result = match CM_Get_DevNode_PropertyW(ROOT, key, &mut is, buffer, &mut size, 0) {
            CR_SUCCESS => Ok(()),
            CR_BUFFER_SMALL => Err(ERROR_INSUFFICIENT_BUFFER),
            _ => return Err(ERROR_NOT_FOUND),
        };
        kind.write_unaligned(is);
        if !required.is_null() {
            required.write_unaligned(size);
        }
        result
    }))
}

/// The root has no key, for itself or its driver.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiOpenDevRegKey(
    set: Handle, device: *const Device, scope: u32, _profile: u32, kind: u32, _access: u32,
) -> Handle {
    /// For the machine, and for one configuration of it.
    const DICS_FLAG_SCOPES: core::ops::RangeInclusive<u32> = 1..=2;
    /// The device's and its driver's.
    const DIREG_KINDS: core::ops::RangeInclusive<u32> = 1..=2;
    answer_set(set_of(set).and_then(|set| {
        unsafe { known(&set, device)? };
        if !DICS_FLAG_SCOPES.contains(&scope) || !DIREG_KINDS.contains(&kind) {
            return Err(ERROR_INVALID_FLAGS);
        }
        Err(SPAPI_E_KEY_DOES_NOT_EXIST)
    }))
}

// ---- interfaces: none --------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetupDiEnumDeviceInterfaces(
    set: Handle, device: *const Device, _class: *const Guid, _index: u32, _interface: *mut c_void,
) -> i32 {
    answer(set_of(set).and_then(|set| {
        if !device.is_null() {
            unsafe { known(&set, device)? };
        }
        Err(ERROR_NO_MORE_ITEMS)
    }))
}

/// No set has an interface in it, so what is passed is not of one.
#[unsafe(no_mangle)]
pub extern "system" fn SetupDiGetDeviceInterfaceDetailW(
    set: Handle, _interface: *mut c_void, _detail: *mut c_void, _size: u32, _required: *mut u32, _device: *mut Device,
) -> i32 {
    answer(set_of(set).and(Err(ERROR_INVALID_PARAMETER)))
}

#[unsafe(no_mangle)]
pub extern "system" fn SetupDiOpenDeviceInterfaceW(
    set: Handle, path: *const u16, flags: u32, _interface: *mut c_void,
) -> i32 {
    /// Not to put it in the set.
    const DIODI_NO_ADD: u32 = 1;
    answer(set_of(set).and_then(|_| {
        if path.is_null() {
            Err(ERROR_INVALID_PARAMETER)
        } else if flags & !DIODI_NO_ADD != 0 {
            Err(ERROR_INVALID_FLAGS)
        } else {
            Err(SPAPI_E_NO_SUCH_DEVICE_INTERFACE)
        }
    }))
}
