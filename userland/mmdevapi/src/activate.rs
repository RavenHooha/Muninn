//! `ActivateAudioInterfaceAsync`: the same objects `IMMDevice::Activate`
//! makes, from a string and later. Store apps have no other way; Chromium
//! uses it to record what one program plays, which is refused here.

use alloc::vec::Vec;

use crate::com::{self, E_INVALIDARG, E_POINTER, Guid, IID_IAGILEOBJECT, IID_IUNKNOWN, S_OK, guid};
use crate::errors::E_NOTFOUND;
use crate::object::{self, Head, Lock, Object, answer, give, put, read_wide, wide};
use crate::{device, sound, told};

const IID_OPERATION: Guid = guid(0x72A2_2D78, 0xCDE4, 0x431D, [0xB8, 0xCC, 0x84, 0x3A, 0x71, 0x19, 0x9B, 0x6D]);

/// "Whatever plays at the moment", by the name of the interface.
const DEFAULT_RENDER: &str = "{e6327cad-dcec-4949-ae8a-991e976a79d2}";

#[repr(C)]
struct Operation {
    head: Head,
    /// How it went and what came of it. Null until it has.
    result: Lock<(i32, usize)>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        let made = self.result.with(|r| r.1);
        if made != 0 {
            unsafe { com::release(made as Object) };
        }
    }
}

#[repr(C)]
struct OperationTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    result: unsafe extern "system" fn(Object, *mut i32, *mut Object) -> i32,
}

static OPERATION_TABLE: OperationTable = OperationTable {
    query: operation_query,
    add_ref: object::add_ref,
    release: object::release::<Operation>,
    result: operation_result,
};

unsafe extern "system" fn operation_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_IAGILEOBJECT, IID_OPERATION]) }
}

unsafe extern "system" fn operation_result(this: Object, how: *mut i32, out: *mut Object) -> i32 {
    /// E_ILLEGAL_METHOD_CALL: asked before it was done.
    const TOO_EARLY: i32 = 0x8000_000Eu32 as i32;
    if how.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let (went, made) = (*(this as *const Operation)).result.with(|r| *r);
        if went == TOO_EARLY {
            return TOO_EARLY;
        }
        if made != 0 {
            com::add_ref(made as Object);
        }
        put(how, went);
        put(out, made as Object);
    }
    S_OK
}

fn make(path: &[u16], iid: &Guid) -> (i32, usize) {
    let known = path == &wide(DEFAULT_RENDER)[..] && sound::about().is_some();
    if !known {
        if let Err(e) = device::named(path) {
            sound::log(b"mmdevapi: ActivateAudioInterfaceAsync for something that is not there\0");
            return (if e == E_INVALIDARG { E_NOTFOUND } else { e }, 0);
        }
    }
    let mut out = core::ptr::null_mut();
    let went = unsafe { device::activate(iid, &mut out) };
    (went, out as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ActivateAudioInterfaceAsync(
    path: *const u16, iid: *const Guid, _with: *const u8, handler: Object, operation: *mut Object,
) -> i32 {
    const TOO_EARLY: i32 = 0x8000_000Eu32 as i32;
    if path.is_null() || iid.is_null() || handler.is_null() || operation.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let path: Vec<u16> = read_wide(path);
        let iid = iid.read_unaligned();
        let op = give(Operation { head: Head::new(&OPERATION_TABLE), result: Lock::new((TOO_EARLY, 0)) });
        com::add_ref(op);
        com::add_ref(handler);
        put(operation, op);
        let (op, handler) = (op as usize, handler as usize);
        told::later(move || {
            type Completed = unsafe extern "system" fn(Object, Object) -> i32;
            let (op, handler) = (op as Object, handler as Object);
            let result = make(&path, &iid);
            (*(op as *const Operation)).result.with(|r| *r = result);
            let call = core::mem::transmute::<*const core::ffi::c_void, Completed>(com::slot(handler, 3));
            call(handler, op);
            com::release(handler);
            com::release(op);
        });
    }
    S_OK
}
