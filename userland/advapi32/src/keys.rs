//! Open registry keys.
//!
//! The registry is the kernel's and knows keys by their paths; an `HKEY`
//! is this library's, and stands for one. A key that is opened takes the
//! first free place in a list that grows, and the handle is the place -
//! so there are as many as there is memory for, as on Windows, and a
//! handle that was closed or never opened is refused.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn AcquireSRWLockShared(lock: *mut usize);
    fn ReleaseSRWLockShared(lock: *mut usize);
}

/// Handles are multiples of four, as every handle on Windows is, and
/// start clear of the small numbers programs pass by mistake.
const FIRST: usize = 0x100;
const STEP: usize = 4;
/// How many handles a Windows process can have. Far below the roots'
/// numbers, which start at 0x80000000.
const MOST: usize = 1 << 24;

struct Table {
    /// Each a key's whole path, or none for a place that is free.
    keys: Vec<Option<Box<[u8]>>>,
    /// Free places, the last freed on top.
    free: Vec<u32>,
}

struct Keys {
    lock: UnsafeCell<usize>,
    table: UnsafeCell<Table>,
}

// The table is only reached through `read` and `write`, which hold the lock.
unsafe impl Sync for Keys {}

static KEYS: Keys =
    Keys { lock: UnsafeCell::new(0), table: UnsafeCell::new(Table { keys: Vec::new(), free: Vec::new() }) };

fn read<R>(with: impl FnOnce(&Table) -> R) -> R {
    unsafe {
        AcquireSRWLockShared(KEYS.lock.get());
        let r = with(&*KEYS.table.get());
        ReleaseSRWLockShared(KEYS.lock.get());
        r
    }
}

fn write<R>(with: impl FnOnce(&mut Table) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(KEYS.lock.get());
        let r = with(&mut *KEYS.table.get());
        ReleaseSRWLockExclusive(KEYS.lock.get());
        r
    }
}

fn place(key: usize) -> Option<usize> {
    let from = key.checked_sub(FIRST)?;
    (from % STEP == 0).then_some(from / STEP)
}

/// A new handle on the key at `path`, or none when memory is out.
pub fn open(path: &[u8]) -> Option<usize> {
    let mut held = Vec::new();
    held.try_reserve_exact(path.len()).ok()?;
    held.extend_from_slice(path);
    let held = held.into_boxed_slice();
    write(|t| {
        let at = match t.free.pop() {
            Some(at) => at as usize,
            None => {
                let at = t.keys.len();
                if at == MOST {
                    return None;
                }
                // Room to free it again too, so that closing cannot fail.
                t.keys.try_reserve(1).ok()?;
                let want = t.keys.capacity() - t.free.len();
                t.free.try_reserve(want).ok()?;
                t.keys.push(None);
                at
            }
        };
        t.keys[at] = Some(held);
        Some(FIRST + at * STEP)
    })
}

/// Closes a handle; false for one that is not open.
pub fn close(key: usize) -> bool {
    let Some(at) = place(key) else { return false };
    let gone = write(|t| {
        let gone = t.keys.get_mut(at)?.take()?;
        t.free.push(at as u32);
        Some(gone)
    });
    gone.is_some()
}

/// Gives `with` the path a handle stands for.
pub fn path<R>(key: usize, with: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let at = place(key)?;
    read(|t| Some(with(t.keys.get(at)?.as_deref()?)))
}

/// Whether this is a root or an open key.
pub fn is_key(key: usize) -> bool {
    crate::root_of(key).is_some() || path(key, |_| ()).is_some()
}
