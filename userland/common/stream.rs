//! `IStream` on a block of memory: ole32's `CreateStreamOnHGlobal` and
//! shlwapi's `SHCreateMemStream`. Included by path, beside `com.rs`.
//!
//! The two are one thing in two manners. An HGLOBAL's stream keeps its
//! bytes in a global block of exactly their size, which the program may
//! have given and may ask for; a memory stream keeps them to itself. They
//! refuse in different words, and at the end of the bytes one says S_OK
//! with nothing read and the other S_FALSE - each as Windows 11 does.
//!
//! A clone shares the bytes and has a place of its own in them. One lock
//! per block of bytes, so a stream may be used from any thread.
//!
//! Sizes and places are 32 bits, as Windows' are. Windows drops the upper
//! half of a larger one, so that a size of 8 GB is the size 0 and a
//! success; that is refused here.

use super::com::*;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalReAlloc(block: *mut c_void, bytes: usize, flags: u32) -> *mut c_void;
    fn GlobalFree(block: *mut c_void) -> *mut c_void;
    fn GlobalLock(block: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(block: *mut c_void) -> i32;
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

const GMEM_MOVEABLE: u32 = 2;

pub const IID_ISEQUENTIALSTREAM: Guid =
    guid(0x0C73_3A30, 0x2A1C, 0x11CE, [0xAD, 0xE5, 0, 0xAA, 0, 0x44, 0x77, 0x3D]);
pub const IID_ISTREAM: Guid = ole(0xC);

const STG_E_INVALIDFUNCTION: i32 = 0x8003_0001u32 as i32;
const STG_E_INVALIDPOINTER: i32 = 0x8003_0009u32 as i32;
const STG_E_SEEKERROR: i32 = 0x8003_0019u32 as i32;
const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
const STG_E_MEDIUMFULL: i32 = 0x8003_0070u32 as i32;

#[derive(Clone, Copy, PartialEq)]
pub enum Manner {
    /// `CreateStreamOnHGlobal`'s.
    Global,
    /// `SHCreateMemStream`'s.
    Memory,
}

/// The bytes, and everything that is about them and not about a place in
/// them.
pub struct Shared {
    streams: AtomicU32,
    lock: usize,
    manner: Manner,
    block: *mut c_void,
    pub size: u32,
    /// How much the block holds; for an HGLOBAL, `size`.
    room: u32,
    /// Whether the block goes when the last stream does.
    owned: bool,
}

#[repr(C)]
pub struct Stream {
    table: *const Table,
    count: AtomicU32,
    shared: *mut Shared,
    /// Under the shared lock.
    place: u32,
}

type This = *mut Stream;

#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    read: unsafe extern "system" fn(This, *mut u8, u32, *mut u32) -> i32,
    write: unsafe extern "system" fn(This, *const u8, u32, *mut u32) -> i32,
    seek: unsafe extern "system" fn(This, i64, u32, *mut u64) -> i32,
    set_size: unsafe extern "system" fn(This, u64) -> i32,
    copy_to: unsafe extern "system" fn(This, *mut c_void, u64, *mut u64, *mut u64) -> i32,
    commit: unsafe extern "system" fn(This, u32) -> i32,
    revert: unsafe extern "system" fn(This) -> i32,
    lock_region: unsafe extern "system" fn(This, u64, u64, u32) -> i32,
    unlock_region: unsafe extern "system" fn(This, u64, u64, u32) -> i32,
    stat: unsafe extern "system" fn(This, *mut Stat, u32) -> i32,
    clone: unsafe extern "system" fn(This, *mut *mut c_void) -> i32,
}

static TABLE: Table = Table {
    query: stream_query, add_ref: stream_add_ref, release: stream_release, read, write, seek, set_size, copy_to, commit,
    revert, lock_region, unlock_region: lock_region, stat, clone,
};

/// STATSTG.
#[repr(C)]
struct Stat {
    name: *mut u16,
    kind: u32,
    /// Written, so that nothing of ours is read through the gap.
    gap: u32,
    size: u64,
    times: [u64; 3],
    mode: u32,
    locks: u32,
    class: Guid,
    state: u32,
    reserved: u32,
}

/// A stream on `block`, which holds `size` bytes, or on a new and empty
/// one. Null when there is no memory, and the block is then still the
/// caller's.
pub unsafe fn on(manner: Manner, block: *mut c_void, size: u32, owned: bool) -> *mut c_void {
    unsafe {
        let new = block.is_null();
        let block = if new { GlobalAlloc(GMEM_MOVEABLE, size as usize) } else { block };
        let shared = GlobalAlloc(0, size_of::<Shared>()) as *mut Shared;
        if !block.is_null() && !shared.is_null() {
            shared.write(Shared { streams: AtomicU32::new(0), lock: 0, manner, block, size, room: size, owned });
            let stream = made(shared, 0);
            if !stream.is_null() {
                return stream as *mut c_void;
            }
        }
        if new && !block.is_null() {
            GlobalFree(block);
        }
        if !shared.is_null() {
            GlobalFree(shared as *mut c_void);
        }
        core::ptr::null_mut()
    }
}

unsafe fn made(shared: *mut Shared, place: u32) -> This {
    unsafe {
        let stream = GlobalAlloc(0, size_of::<Stream>()) as This;
        if !stream.is_null() {
            (*shared).streams.fetch_add(1, Ordering::Relaxed);
            stream.write(Stream { table: &TABLE, count: AtomicU32::new(1), shared, place });
        }
        stream
    }
}

/// Puts bytes in a new stream, whose place stays at the start.
#[allow(dead_code)]
pub unsafe fn fill(stream: *mut c_void, bytes: *const u8, count: u32) -> bool {
    unsafe {
        let stream = stream as This;
        let filled = write(stream, bytes, count, core::ptr::null_mut()) == S_OK;
        (*stream).with(|_, place| *place = 0);
        filled
    }
}

/// The block behind a stream this library made on an HGLOBAL, as it is
/// now: growing may have moved it.
#[allow(dead_code)]
pub unsafe fn block_of(stream: *mut c_void) -> Option<*mut c_void> {
    unsafe {
        let stream = stream as This;
        if stream.is_null() || !core::ptr::eq((*stream).table, &TABLE) || (*(*stream).shared).manner != Manner::Global {
            return None;
        }
        Some((*stream).with(|shared, _| shared.block))
    }
}

impl Stream {
    /// Runs `f` on the bytes and the place in them, under their lock.
    pub unsafe fn with<T>(&mut self, f: impl FnOnce(&mut Shared, &mut u32) -> T) -> T {
        unsafe {
            let shared = self.shared;
            AcquireSRWLockExclusive(&raw mut (*shared).lock);
            let result = f(&mut *shared, &mut self.place);
            ReleaseSRWLockExclusive(&raw mut (*shared).lock);
            result
        }
    }
}

impl Shared {
    /// Runs `f` on where the bytes are.
    pub unsafe fn bytes(&self, f: impl FnOnce(*mut u8)) {
        unsafe {
            f(GlobalLock(self.block) as *mut u8);
            GlobalUnlock(self.block);
        }
    }

    /// Makes it `size` bytes, new ones zero.
    pub unsafe fn resize(&mut self, size: u32) -> bool {
        unsafe {
            // A memory stream's block nobody else sees, so it can be ahead
            // of what is written to it; an HGLOBAL's is asked its size.
            let room = match self.manner {
                Manner::Global => size,
                Manner::Memory if size <= self.room => self.room,
                Manner::Memory => size.max(self.room.saturating_mul(2)).max(64),
            };
            if room != self.room {
                let block = GlobalReAlloc(self.block, room as usize, GMEM_MOVEABLE);
                if block.is_null() {
                    return false;
                }
                self.block = block;
                self.room = room;
            }
            if size > self.size {
                self.bytes(|at| at.add(self.size as usize).write_bytes(0, (size - self.size) as usize));
            }
            self.size = size;
            true
        }
    }
}

unsafe extern "system" fn stream_query(this: This, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let wanted = iid.read_unaligned();
        let known = wanted == IID_IUNKNOWN || wanted == IID_ISEQUENTIALSTREAM || wanted == IID_ISTREAM
            || wanted == IID_IAGILEOBJECT && (*(*this).shared).manner == Manner::Memory;
        out.write_unaligned(if known { this as *mut c_void } else { core::ptr::null_mut() });
        if !known {
            return E_NOINTERFACE;
        }
        stream_add_ref(this);
        S_OK
    }
}

unsafe extern "system" fn stream_add_ref(this: This) -> u32 {
    unsafe { (*this).count.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn stream_release(this: This) -> u32 {
    unsafe {
        let left = (*this).count.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let shared = (*this).shared;
            GlobalFree(this as *mut c_void);
            if (*shared).streams.fetch_sub(1, Ordering::AcqRel) == 1 {
                if (*shared).owned {
                    GlobalFree((*shared).block);
                }
                GlobalFree(shared as *mut c_void);
            }
        }
        left
    }
}

unsafe fn tell<T>(out: *mut T, value: T) {
    if !out.is_null() {
        unsafe { out.write_unaligned(value) };
    }
}

unsafe extern "system" fn read(this: This, into: *mut u8, count: u32, got: *mut u32) -> i32 {
    unsafe {
        if into.is_null() && count != 0 {
            tell(got, 0);
            return E_INVALIDARG;
        }
        let (n, manner) = (*this).with(|shared, place| {
            let n = count.min(shared.size.saturating_sub(*place));
            shared.bytes(|at| core::ptr::copy(at.add(*place as usize), into, n as usize));
            *place += n;
            (n, shared.manner)
        });
        tell(got, n);
        if n == 0 && count != 0 && manner == Manner::Memory { S_FALSE } else { S_OK }
    }
}

unsafe extern "system" fn write(this: This, from: *const u8, count: u32, put: *mut u32) -> i32 {
    unsafe {
        tell(put, 0);
        if from.is_null() && count != 0 {
            return STG_E_INVALIDPOINTER;
        }
        if count == 0 {
            return S_OK;
        }
        let fits = (*this).with(|shared, place| {
            let Some(end) = place.checked_add(count) else { return false };
            if end > shared.size && !shared.resize(end) {
                return false;
            }
            shared.bytes(|at| core::ptr::copy(from, at.add(*place as usize), count as usize));
            *place = end;
            true
        });
        if !fits {
            return STG_E_MEDIUMFULL;
        }
        tell(put, count);
        S_OK
    }
}

unsafe extern "system" fn seek(this: This, by: i64, from: u32, now: *mut u64) -> i32 {
    unsafe {
        let (result, place, manner) = (*this).with(|shared, place| {
            let start = match from {
                0 => 0,
                1 => *place,
                2 => shared.size,
                _ => return (STG_E_INVALIDPARAMETER, *place, shared.manner),
            };
            match (start as i64).checked_add(by).and_then(|to| u32::try_from(to).ok()) {
                Some(to) => {
                    *place = to;
                    (S_OK, to, shared.manner)
                }
                None => (STG_E_INVALIDFUNCTION, *place, shared.manner),
            }
        });
        // An HGLOBAL's has one error for all of it, and says where it still
        // is.
        if manner == Manner::Global || result == S_OK {
            tell(now, place as u64);
        }
        if manner == Manner::Global && result != S_OK { STG_E_SEEKERROR } else { result }
    }
}

unsafe extern "system" fn set_size(this: This, size: u64) -> i32 {
    unsafe {
        let Ok(size) = u32::try_from(size) else { return STG_E_MEDIUMFULL };
        if (*this).with(|shared, _| shared.resize(size)) { S_OK } else { STG_E_MEDIUMFULL }
    }
}

/// Through the other stream's own `Write`, a piece at a time and with no
/// lock held: it may be this one's clone, or this one.
unsafe extern "system" fn copy_to(this: This, to: *mut c_void, count: u64, got: *mut u64, put: *mut u64) -> i32 {
    type Write = unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> i32;
    let (mut taken, mut given) = (0u64, 0u64);
    let mut piece = [0u8; 1024];
    let result = loop {
        let want = (count - taken).min(piece.len() as u64) as u32;
        let mut n = 0;
        unsafe { read(this, piece.as_mut_ptr(), want, &mut n) };
        if n == 0 {
            break S_OK;
        }
        if to.is_null() {
            break STG_E_INVALIDPOINTER;
        }
        taken += n as u64;
        let mut w = 0;
        let r = unsafe { core::mem::transmute::<*const c_void, Write>(slot(to, 4))(to, piece.as_ptr(), n, &mut w) };
        given += w as u64;
        if r < 0 || w != n {
            break if r < 0 { r } else { STG_E_MEDIUMFULL };
        }
    };
    unsafe {
        tell(got, taken);
        tell(put, given);
    }
    result
}

/// Every write is made at once, so there is nothing to commit.
unsafe extern "system" fn commit(_: This, _: u32) -> i32 {
    S_OK
}

/// And nothing to go back on.
unsafe extern "system" fn revert(this: This) -> i32 {
    if unsafe { (*(*this).shared).manner } == Manner::Global { S_OK } else { E_NOTIMPL }
}

unsafe extern "system" fn lock_region(this: This, _: u64, _: u64, _: u32) -> i32 {
    if unsafe { (*(*this).shared).manner } == Manner::Global { STG_E_INVALIDFUNCTION } else { E_NOTIMPL }
}

unsafe extern "system" fn stat(this: This, out: *mut Stat, _: u32) -> i32 {
    const STGTY_STREAM: u32 = 2;
    const STGM_READWRITE: u32 = 2;
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let (size, manner) = (*this).with(|shared, _| (shared.size, shared.manner));
        out.write_unaligned(Stat {
            name: core::ptr::null_mut(), kind: STGTY_STREAM, gap: 0, size: size as u64, times: [0; 3],
            mode: if manner == Manner::Memory { STGM_READWRITE } else { 0 }, locks: 0,
            class: guid(0, 0, 0, [0; 8]), state: 0, reserved: 0,
        });
        S_OK
    }
}

unsafe extern "system" fn clone(this: This, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let shared = (*this).shared;
        let place = (*this).with(|_, place| *place);
        let new = made(shared, place);
        out.write_unaligned(new as *mut c_void);
        if new.is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}
