//! What the objects here have in common: a table first, a count after it,
//! and a lock around what changes.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::com::{self, E_NOINTERFACE, E_POINTER, Guid, S_OK};

pub type Object = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
}

pub unsafe fn put<T>(out: *mut T, value: T) {
    unsafe { out.write_unaligned(value) }
}

/// QueryInterface for an object with one table.
pub unsafe fn answer(this: Object, iid: *const Guid, out: *mut Object, has: &[Guid]) -> i32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        if !has.contains(&iid.read_unaligned()) {
            put(out, core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        com::add_ref(this);
        put(out, this);
    }
    S_OK
}

/// What an object with one table begins with.
#[repr(C)]
pub struct Head {
    pub table: *const c_void,
    refs: AtomicU32,
}

impl Head {
    pub fn new<T>(table: &'static T) -> Head {
        Head { table: table as *const T as *const c_void, refs: AtomicU32::new(1) }
    }
}

/// `T` is a boxed object that begins with a `Head`.
pub unsafe extern "system" fn add_ref(this: Object) -> u32 {
    unsafe { (*(this as *const Head)).refs.fetch_add(1, Relaxed) + 1 }
}

pub unsafe extern "system" fn release<T>(this: Object) -> u32 {
    unsafe {
        let left = (*(this as *const Head)).refs.fetch_sub(1, AcqRel) - 1;
        if left == 0 {
            drop(Box::from_raw(this as *mut T));
        }
        left
    }
}

/// An object with more tables than its first. An interface of its is the
/// address of one of them, `AT` bytes in, and each of those tables begins
/// with the three functions below.
pub trait Whole {
    unsafe extern "system" fn query(this: Object, iid: *const Guid, out: *mut Object) -> i32;
}

pub unsafe fn whole(part: Object, at: usize) -> Object {
    unsafe { (part as *mut u8).sub(at) as Object }
}

/// Gives the interface at `at`, counted.
pub unsafe fn part(this: Object, at: usize, out: *mut Object) -> i32 {
    unsafe {
        add_ref(this);
        put(out, (this as *mut u8).add(at) as Object);
    }
    S_OK
}

pub unsafe extern "system" fn part_query<T: Whole, const AT: usize>(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { T::query(whole(this, AT), iid, out) }
}

pub unsafe extern "system" fn part_add_ref<const AT: usize>(this: Object) -> u32 {
    unsafe { add_ref(whole(this, AT)) }
}

pub unsafe extern "system" fn part_release<T, const AT: usize>(this: Object) -> u32 {
    unsafe { release::<T>(whole(this, AT)) }
}

/// For an object there is one of for as long as the program runs.
pub unsafe extern "system" fn forever_add_ref(_this: Object) -> u32 {
    2
}

pub unsafe extern "system" fn forever_release(_this: Object) -> u32 {
    1
}

pub fn give<T>(object: T) -> Object {
    Box::into_raw(Box::new(object)) as Object
}

/// A slim lock with what it is for inside.
pub struct Lock<T> {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<T>,
}

// What is inside is only reached with the lock held.
unsafe impl<T> Sync for Lock<T> {}
unsafe impl<T> Send for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(inside: T) -> Lock<T> {
        Lock { lock: UnsafeCell::new(0), inside: UnsafeCell::new(inside) }
    }

    /// Runs `f` with it. Nothing of a program's is called in there.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        unsafe {
            AcquireSRWLockExclusive(self.lock.get());
            let r = f(&mut *self.inside.get());
            ReleaseSRWLockExclusive(self.lock.get());
            r
        }
    }
}

/// Memory the caller frees with `CoTaskMemFree`, which is the process heap
/// here (`ole32`), holding a copy of `bytes`.
pub fn task_bytes(bytes: &[u8]) -> *mut u8 {
    unsafe {
        let at = HeapAlloc(GetProcessHeap(), 0, bytes.len().max(1)) as *mut u8;
        if !at.is_null() {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        }
        at
    }
}

/// The same for a string, with a zero after it.
pub fn task_string(text: &[u16]) -> *mut u16 {
    let mut whole = Vec::with_capacity(text.len() + 1);
    whole.extend_from_slice(text);
    whole.push(0u16);
    let bytes = unsafe { core::slice::from_raw_parts(whole.as_ptr() as *const u8, whole.len() * 2) };
    task_bytes(bytes) as *mut u16
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A string of the caller's, up to its zero.
pub unsafe fn read_wide(at: *const u16) -> Vec<u16> {
    let mut out = Vec::new();
    unsafe {
        while at.add(out.len()).read_unaligned() != 0 {
            out.push(at.add(out.len()).read_unaligned());
        }
    }
    out
}

/// `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`, in small letters.
pub fn guid_text(g: &Guid) -> Vec<u16> {
    let mut out = Vec::with_capacity(38);
    let hex = |v: u64, digits: u32, out: &mut Vec<u16>| {
        for d in (0..digits).rev() {
            out.push(b"0123456789abcdef"[(v >> (d * 4)) as usize & 15] as u16);
        }
    };
    out.push(b'{' as u16);
    hex(g.data1 as u64, 8, &mut out);
    for v in [g.data2, g.data3, u16::from_be_bytes([g.data4[0], g.data4[1]])] {
        out.push(b'-' as u16);
        hex(v as u64, 4, &mut out);
    }
    out.push(b'-' as u16);
    for b in &g.data4[2..] {
        hex(*b as u64, 2, &mut out);
    }
    out.push(b'}' as u16);
    out
}

pub const NOTHING: Guid = com::guid(0, 0, 0, [0; 8]);

/// A GUID a call may leave out.
pub unsafe fn context(at: *const Guid) -> Guid {
    if at.is_null() { NOTHING } else { unsafe { at.read_unaligned() } }
}
