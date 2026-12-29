//! `ILockBytes` on an HGLOBAL: its bytes by their place, without one of
//! its own. It is a stream's block and lock (`common/stream.rs`) behind
//! another table.
//!
//! It is what a compound file is kept in, which is not made here yet.
//! Windows says yes to locking a part of it and does nothing; here that
//! is STG_E_INVALIDFUNCTION, as `Stat` says no kind of lock is supported.

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::block_size;
use crate::com::*;
use crate::stream::{self, Manner, Stream};

const IID_ILOCKBYTES: Guid = ole(0xA);
const STG_E_INVALIDFUNCTION: i32 = 0x8003_0001u32 as i32;
const STG_E_MEDIUMFULL: i32 = 0x8003_0070u32 as i32;

#[repr(C)]
struct LockBytes {
    table: *const Table,
    count: AtomicU32,
    /// The one reference to it; nobody else sees it.
    stream: *mut Stream,
}

type This = *mut LockBytes;

#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    read_at: unsafe extern "system" fn(This, u64, *mut u8, u32, *mut u32) -> i32,
    write_at: unsafe extern "system" fn(This, u64, *const u8, u32, *mut u32) -> i32,
    flush: unsafe extern "system" fn(This) -> i32,
    set_size: unsafe extern "system" fn(This, u64) -> i32,
    lock_region: unsafe extern "system" fn(This, u64, u64, u32) -> i32,
    unlock_region: unsafe extern "system" fn(This, u64, u64, u32) -> i32,
    stat: unsafe extern "system" fn(This, *mut [u64; 10], u32) -> i32,
}

static TABLE: Table = Table {
    query: query_interface, add_ref, release, read_at, write_at, flush, set_size, lock_region,
    unlock_region: lock_region, stat,
};

unsafe extern "system" fn query_interface(this: This, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_ILOCKBYTES {
            out.write_unaligned(core::ptr::null_mut());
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
            crate::com::release(Box::from_raw(this).stream as *mut c_void);
        }
        left
    }
}

unsafe fn tell(out: *mut u32, value: u32) {
    if !out.is_null() {
        unsafe { out.write_unaligned(value) };
    }
}

unsafe extern "system" fn read_at(this: This, place: u64, into: *mut u8, count: u32, got: *mut u32) -> i32 {
    unsafe {
        tell(got, 0);
        if into.is_null() && count != 0 {
            return E_INVALIDARG;
        }
        let n = (*(*this).stream).with(|shared, _| {
            let n = (shared.size as u64).saturating_sub(place).min(count as u64) as usize;
            if n != 0 {
                shared.bytes(|at| core::ptr::copy(at.add(place as usize), into, n));
            }
            n as u32
        });
        tell(got, n);
        S_OK
    }
}

unsafe extern "system" fn write_at(this: This, place: u64, from: *const u8, count: u32, put: *mut u32) -> i32 {
    unsafe {
        tell(put, 0);
        if count == 0 {
            return S_OK;
        }
        if from.is_null() {
            return E_INVALIDARG;
        }
        let Some(end) = place.checked_add(count as u64).and_then(|end| u32::try_from(end).ok()) else {
            return STG_E_MEDIUMFULL;
        };
        let fits = (*(*this).stream).with(|shared, _| {
            if end > shared.size && !shared.resize(end) {
                return false;
            }
            shared.bytes(|at| core::ptr::copy(from, at.add(place as usize), count as usize));
            true
        });
        if !fits {
            return STG_E_MEDIUMFULL;
        }
        tell(put, count);
        S_OK
    }
}

/// The bytes are where they belong from the moment they are written.
unsafe extern "system" fn flush(_: This) -> i32 {
    S_OK
}

unsafe extern "system" fn set_size(this: This, size: u64) -> i32 {
    unsafe {
        let Ok(size) = u32::try_from(size) else { return STG_E_MEDIUMFULL };
        if (*(*this).stream).with(|shared, _| shared.resize(size)) { S_OK } else { STG_E_MEDIUMFULL }
    }
}

unsafe extern "system" fn lock_region(_: This, _: u64, _: u64, _: u32) -> i32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "system" fn stat(this: This, out: *mut [u64; 10], _: u32) -> i32 {
    const STGTY_LOCKBYTES: u64 = 3;
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        // STATSTG: no name, the kind, the size, and nothing more to say.
        let mut stat = [0u64; 10];
        stat[1] = STGTY_LOCKBYTES;
        stat[2] = (*(*this).stream).with(|shared, _| shared.size as u64);
        out.write_unaligned(stat);
        S_OK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateILockBytesOnHGlobal(
    block: *mut c_void, delete: i32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(core::ptr::null_mut());
        let Some(size) = block_size(block) else { return E_INVALIDARG };
        let stream = stream::on(Manner::Global, block, size, delete != 0) as *mut Stream;
        if stream.is_null() {
            return E_OUTOFMEMORY;
        }
        let new = Box::new(LockBytes { table: &TABLE, count: AtomicU32::new(1), stream });
        out.write_unaligned(Box::into_raw(new) as *mut c_void);
        S_OK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetHGlobalFromILockBytes(bytes: *mut c_void, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(core::ptr::null_mut());
        let this = bytes as This;
        if this.is_null() || !core::ptr::eq((*this).table, &TABLE) {
            return E_INVALIDARG;
        }
        match stream::block_of((*this).stream as *mut c_void) {
            Some(block) => {
                out.write_unaligned(block);
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
}

/// A compound file: a file system in one file, as old Office documents
/// are. There is no writer of them here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StgCreateDocfileOnILockBytes(
    bytes: *mut c_void, _mode: u32, reserved: u32, out: *mut *mut c_void,
) -> i32 {
    const STG_E_INVALIDPOINTER: i32 = 0x8003_0009u32 as i32;
    const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
    unsafe {
        if out.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        out.write_unaligned(core::ptr::null_mut());
    }
    if bytes.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if reserved != 0 {
        return STG_E_INVALIDPARAMETER;
    }
    E_NOTIMPL
}
