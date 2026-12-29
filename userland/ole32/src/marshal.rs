//! Handing an object to another thread of this process, by way of a
//! stream.
//!
//! Windows writes down where the object is and makes a proxy when it is
//! read on a thread of another apartment. There is one apartment here,
//! so what comes out is the object itself, and calls to it run on the
//! thread that makes them.
//!
//! The stream holds only a number, and the object is kept here under it.
//! What a program could put in a stream itself is then never taken for an
//! address. As on Windows, a stream that is released without being read
//! leaves its object held.

use alloc::vec::Vec;
use core::ffi::c_void;

use crate::com::*;
use crate::stream::{self, Manner};

const STG_E_READFAULT: i32 = 0x8003_001Eu32 as i32;
const RPC_E_INVALID_OBJREF: i32 = 0x8001_011Du32 as i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

/// What is written: what it is, and the number.
#[repr(C)]
#[derive(Clone, Copy)]
struct Note {
    what: Guid,
    number: u64,
}

const NOTE: Guid = guid(0x6E75_6E4D, 0x6E69, 0x4F2D, [0x92, 0x5B, 0x17, 0xC3, 0x0E, 0x64, 0xA8, 0x71]);

struct Waiting {
    next: u64,
    objects: Vec<(u64, usize)>,
}

static mut LOCK: usize = 0;
static mut WAITING: Waiting = Waiting { next: 1, objects: Vec::new() };

fn with<R>(f: impl FnOnce(&mut Waiting) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(&raw mut LOCK);
        let result = f(&mut *&raw mut WAITING);
        ReleaseSRWLockExclusive(&raw mut LOCK);
        result
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoMarshalInterThreadInterfaceInStream(
    iid: *const Guid, object: *mut c_void, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(core::ptr::null_mut());
        if iid.is_null() || object.is_null() {
            return E_INVALIDARG;
        }
        let mut held = core::ptr::null_mut();
        let found = query(object, iid, &mut held);
        if found < 0 || held.is_null() {
            return if found < 0 { found } else { E_NOINTERFACE };
        }
        let new = stream::on(Manner::Global, core::ptr::null_mut(), 0, true);
        let number = if new.is_null() {
            None
        } else {
            with(|waiting| {
                waiting.objects.try_reserve(1).ok()?;
                let number = waiting.next;
                waiting.next += 1;
                waiting.objects.push((number, held as usize));
                Some(number)
            })
        };
        if let Some(number) = number {
            let note = Note { what: NOTE, number };
            if stream::fill(new, &raw const note as *const u8, size_of::<Note>() as u32) {
                out.write_unaligned(new);
                return S_OK;
            }
            with(|waiting| waiting.objects.retain(|entry| entry.0 != number));
        }
        if !new.is_null() {
            release(new);
        }
        release(held);
        E_OUTOFMEMORY
    }
}

/// Releases the stream whether or not there was an object in it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CoGetInterfaceAndReleaseStream(
    stream: *mut c_void, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    type Read = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32;
    unsafe {
        if stream.is_null() || iid.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(core::ptr::null_mut());
        let mut note = Note { what: guid(0, 0, 0, [0; 8]), number: 0 };
        let mut got = 0;
        let size = size_of::<Note>() as u32;
        let read: Read = core::mem::transmute(slot(stream, 3));
        let result = read(stream, &raw mut note as *mut c_void, size, &mut got);
        release(stream);
        if result < 0 {
            return result;
        }
        if got < size {
            return STG_E_READFAULT;
        }
        let object = if note.what != NOTE {
            None
        } else {
            with(|waiting| {
                let at = waiting.objects.iter().position(|entry| entry.0 == note.number)?;
                Some(waiting.objects.swap_remove(at).1 as *mut c_void)
            })
        };
        let Some(object) = object else { return RPC_E_INVALID_OBJREF };
        let found = query(object, iid, out);
        release(object);
        found
    }
}
