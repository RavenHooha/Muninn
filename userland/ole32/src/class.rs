//! Making objects: from a class to the library it is in.
//!
//! Muninn's own classes are in a table here, since they are there whatever
//! the registry says; a program's are where its installer or
//! `DllRegisterServer` wrote them, `CLSID\{...}\InprocServer32` under
//! HKEY_CLASSES_ROOT. Either way the library is loaded and asked for the
//! class by `DllGetClassObject`. Only libraries: a class that is a program
//! of its own, or on another machine, would need calls to go from one
//! process to another, and there is no such thing here.

use alloc::vec::Vec;
use core::ffi::c_void;

use crate::com::*;
use crate::{GetProcAddress, init, root_text};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn OutputDebugStringA(text: *const u8);
}

const REGDB_E_CLASSNOTREG: i32 = 0x8004_0154u32 as i32;
const CO_E_NOTINITIALIZED: i32 = 0x8004_01F0u32 as i32;
const CO_E_DLLNOTFOUND: i32 = 0x8004_01F8u32 as i32;
const CO_E_ERRORINDLL: i32 = 0x8004_01F9u32 as i32;
const CLSCTX_INPROC_SERVER: u32 = 1;
const IID_ICLASSFACTORY: Guid = ole(1);

/// The classes that come with the system, and where each is.
const OURS: [(Guid, &str); 4] = [
    // MMDeviceEnumerator: the sound devices.
    (guid(0xBCDE_0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]), "mmdevapi.dll"),
    // FileOpenDialog and FileSaveDialog: asking the person for a file,
    // which is the desktop's picker behind either.
    (guid(0xDC1C_5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]), "comdlg32.dll"),
    (guid(0xC0B4_E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]), "comdlg32.dll"),
    // FileOperation: the shell asked to move, copy, rename or delete.
    (guid(0x3AD0_5575, 0x8857, 0x4850, [0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09]), "shell32.dll"),
];

/// Which library has a class.
unsafe fn library(class: &Guid) -> Option<Vec<u16>> {
    if let Some((_, name)) = OURS.iter().find(|(c, _)| c == class) {
        return Some(name.encode_utf16().chain([0]).collect());
    }
    let mut key: Vec<u16> = "CLSID\\".encode_utf16().collect();
    let mut text = [0u16; 39];
    unsafe { crate::StringFromGUID2(class, text.as_mut_ptr(), 39) };
    key.extend_from_slice(&text[..38]);
    key.extend("\\InprocServer32\0".encode_utf16());
    unsafe { root_text(&key) }
}

fn say(class: &Guid, what: &str) {
    let last = u64::from_be_bytes(class.data4);
    let line = alloc::format!(
        "ole32: class {:08x}-{:04x}-{:04x}-{:04x}-{:012x} {}\0",
        class.data1, class.data2, class.data3, last >> 48, last & 0xFFFF_FFFF_FFFF, what
    );
    unsafe { OutputDebugStringA(line.as_ptr()) };
}

/// The class itself, as one of its interfaces.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoGetClassObject(
    class: *const Guid, context: u32, _server: *const c_void, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    type Get = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32;
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        out.write_unaligned(core::ptr::null_mut());
        if !init::initialised() {
            return CO_E_NOTINITIALIZED;
        }
        let class = class.read_unaligned();
        if context & CLSCTX_INPROC_SERVER == 0 {
            say(&class, "is wanted from another process, and there are none that serve any");
            return REGDB_E_CLASSNOTREG;
        }
        let Some(name) = library(&class) else {
            say(&class, "is not registered");
            return REGDB_E_CLASSNOTREG;
        };
        // Kept: nobody counts what of it is still in use.
        let module = LoadLibraryW(name.as_ptr());
        if module.is_null() {
            say(&class, "is in a library that is not there");
            return CO_E_DLLNOTFOUND;
        }
        let get = GetProcAddress(module, c"DllGetClassObject".as_ptr() as *const u8);
        if get.is_null() {
            say(&class, "is in a library that has no classes");
            return CO_E_ERRORINDLL;
        }
        core::mem::transmute::<*mut c_void, Get>(get)(&class, iid, out)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoCreateInstance(
    class: *const Guid, outer: *mut c_void, context: u32, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    type Make = unsafe extern "system" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> i32;
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        out.write_unaligned(core::ptr::null_mut());
        let mut factory = core::ptr::null_mut();
        let r = CoGetClassObject(class, context, core::ptr::null(), &IID_ICLASSFACTORY, &mut factory);
        if r < 0 {
            return r;
        }
        if factory.is_null() {
            return E_NOINTERFACE;
        }
        let r = core::mem::transmute::<*const c_void, Make>(slot(factory, 3))(factory, outer, iid, out);
        release(factory);
        r
    }
}

/// MULTI_QI: an interface to ask for, and what came of it.
#[repr(C)]
pub struct Asked {
    iid: *const Guid,
    object: *mut c_void,
    result: i32,
}

/// The same for several interfaces at once. `server` names another
/// machine, which there is no asking.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoCreateInstanceEx(
    class: *const Guid, outer: *mut c_void, context: u32, server: *const c_void, count: u32, asked: *mut Asked,
) -> i32 {
    /// S_FALSE's place here: some of them were not to be had.
    const CO_S_NOTALLINTERFACES: i32 = 0x0008_0012;
    if count == 0 || asked.is_null() || class.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let asked = core::slice::from_raw_parts_mut(asked, count as usize);
        for a in asked.iter_mut() {
            a.object = core::ptr::null_mut();
            a.result = E_NOINTERFACE;
        }
        if !server.is_null() {
            say(&*class, "is wanted from another machine");
            return REGDB_E_CLASSNOTREG;
        }
        let mut object = core::ptr::null_mut();
        let r = CoCreateInstance(class, outer, context, &IID_IUNKNOWN, &mut object);
        if r < 0 {
            return r;
        }
        let mut had = 0;
        for a in asked.iter_mut() {
            a.result = query(object, a.iid, &mut a.object);
            had += (a.result >= 0) as u32;
        }
        release(object);
        if had == count { S_OK } else if had == 0 { E_NOINTERFACE } else { CO_S_NOTALLINTERFACES }
    }
}
