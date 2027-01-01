//! Keeping an object alive for those outside the process, and the task
//! allocator as an object: `CoLockObjectExternal` and `CoGetMalloc`.
//!
//! Qt locks the object it gives a window to be dropped on, before it
//! registers it and until it revokes it, and asks for the allocator by
//! its interface. Neither was here, and VLC's interface ended at the
//! first.
//!
//! A lock is COM's own hold on an object, so that it is not let go while
//! something outside still refers to it. Nothing outside this process
//! refers to anything here; what is real is the hold. Windows takes one
//! reference on the object at the first lock and gives it back when the
//! last lock goes, however many there were between, and that is what
//! this does. The answers are Windows', asked with an object that counts
//! its own references: a thread with no apartment is CO_E_NOTINITIALIZED
//! and the object is not touched; no object is E_INVALIDARG; an unlock
//! of an object that is not locked is S_OK and changes nothing; and
//! whether the last unlock is said to release makes no difference to the
//! object. (Windows also asks the object for a dozen interfaces as it
//! first locks it, to learn how it would be handed to another process;
//! this does not, having nowhere to hand it.)
//!
//! The allocator is the one `CoTaskMemAlloc` allocates with, as an
//! `IMalloc`: one object, the same each time, that is not counted.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;

use crate::com::*;
use crate::init;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetProcessHeap() -> *mut c_void;
    fn HeapSize(heap: *mut c_void, flags: u32, block: *const c_void) -> usize;
}

const CO_E_NOTINITIALIZED: i32 = 0x8004_01F0u32 as i32;

/// The objects that are locked, each with how many times.
struct Locked {
    lock: UnsafeCell<usize>,
    all: UnsafeCell<Vec<(usize, u32)>>,
}

// Only reached with the lock held.
unsafe impl Sync for Locked {}

static LOCKED: Locked = Locked { lock: UnsafeCell::new(0), all: UnsafeCell::new(Vec::new()) };

fn locked<R>(f: impl FnOnce(&mut Vec<(usize, u32)>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(LOCKED.lock.get());
        let r = f(&mut *LOCKED.all.get());
        ReleaseSRWLockExclusive(LOCKED.lock.get());
        r
    }
}

/// Locks an object, or takes a lock off it. The object is known by its
/// own identity - what it answers for IUnknown - so that two of its
/// interfaces are one object.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CoLockObjectExternal(object: *mut c_void, lock: i32, _last_unlock_releases: i32) -> i32 {
    if object.is_null() {
        return E_INVALIDARG;
    }
    if !init::initialised() {
        return CO_E_NOTINITIALIZED;
    }
    unsafe {
        // The identity, and a reference with it that is kept for a first
        // lock and given back otherwise.
        let mut identity = core::ptr::null_mut();
        if query(object, &IID_IUNKNOWN, &mut identity) != S_OK || identity.is_null() {
            return E_INVALIDARG;
        }
        // Nothing of the object's is called with the table held.
        let keep = locked(|all| {
            let at = all.iter().position(|&(o, _)| o == identity as usize);
            match (at, lock != 0) {
                (Some(i), true) => {
                    all[i].1 += 1;
                    1
                }
                (None, true) => {
                    all.push((identity as usize, 1));
                    // The reference just taken is the lock's.
                    0
                }
                (Some(i), false) => {
                    all[i].1 -= 1;
                    if all[i].1 == 0 {
                        all.swap_remove(i);
                        // The lock's reference, and the one just taken.
                        2
                    } else {
                        1
                    }
                }
                (None, false) => 1,
            }
        });
        for _ in 0..keep {
            release(identity);
        }
        S_OK
    }
}

// ---- the allocator ---------------------------------------------------------

const IID_IMALLOC: Guid = ole(2);
const MEMCTX_TASK: u32 = 1;

/// An object is a pointer to its table; this one is nothing else.
#[repr(C)]
struct Malloc {
    table: *const MallocTable,
}

// The table is never written.
unsafe impl Sync for Malloc {}

#[repr(C)]
struct MallocTable {
    query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    alloc: unsafe extern "system" fn(*mut c_void, usize) -> *mut c_void,
    realloc: unsafe extern "system" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
    free: unsafe extern "system" fn(*mut c_void, *mut c_void),
    size: unsafe extern "system" fn(*mut c_void, *mut c_void) -> usize,
    did_alloc: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    minimize: unsafe extern "system" fn(*mut c_void),
}

static TABLE: MallocTable = MallocTable {
    query: malloc_query,
    add_ref: malloc_counted,
    release: malloc_counted,
    alloc: malloc_alloc,
    realloc: malloc_realloc,
    free: malloc_free,
    size: malloc_size,
    did_alloc: malloc_did_alloc,
    minimize: malloc_minimize,
};

static MALLOC: Malloc = Malloc { table: &TABLE };

unsafe extern "system" fn malloc_query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        if !iid.is_null() && (*iid == IID_IUNKNOWN || *iid == IID_IMALLOC) {
            *out = this;
            return S_OK;
        }
        *out = core::ptr::null_mut();
        E_NOINTERFACE
    }
}

/// It is there for as long as the process is, and is not counted: both
/// AddRef and Release answer one.
unsafe extern "system" fn malloc_counted(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn malloc_alloc(_this: *mut c_void, bytes: usize) -> *mut c_void {
    crate::CoTaskMemAlloc(bytes)
}

unsafe extern "system" fn malloc_realloc(_this: *mut c_void, block: *mut c_void, bytes: usize) -> *mut c_void {
    crate::CoTaskMemRealloc(block, bytes)
}

unsafe extern "system" fn malloc_free(_this: *mut c_void, block: *mut c_void) {
    crate::CoTaskMemFree(block)
}

/// How long a block is; all ones for no block.
unsafe extern "system" fn malloc_size(_this: *mut c_void, block: *mut c_void) -> usize {
    if block.is_null() {
        return usize::MAX;
    }
    unsafe { HeapSize(GetProcessHeap(), 0, block) }
}

/// Whether a block is this allocator's: 1 if it is, 0 if it is not, and
/// -1 for what cannot be told - which is what no block at all is.
unsafe extern "system" fn malloc_did_alloc(_this: *mut c_void, block: *mut c_void) -> i32 {
    if block.is_null() {
        return -1;
    }
    (unsafe { HeapSize(GetProcessHeap(), 0, block) } != usize::MAX) as i32
}

/// Gives back to the system what the heap holds and does not use. The
/// heap here keeps nothing back to give.
unsafe extern "system" fn malloc_minimize(_this: *mut c_void) {}

/// The task allocator as an object. There is one context, the task's;
/// any other is refused and the pointer cleared.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CoGetMalloc(context: u32, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        if context != MEMCTX_TASK {
            *out = core::ptr::null_mut();
            return E_INVALIDARG;
        }
        *out = &raw const MALLOC as *mut c_void;
        S_OK
    }
}
