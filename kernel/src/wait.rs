//! Waiting for any of several things, in one sleep.
//!
//! What a program waits for is a word of its own memory, which it knows
//! how to read, or something of the kernel's by its handle. A thread names
//! all of them at once, sleeps until one may have changed, and then looks
//! again itself: nothing here takes anything, so nothing here can take it
//! wrongly. `SYS_SYNC` does the taking.
//!
//! No change is slept through, for the reason a sleep on one word misses
//! none: the thread is marked as waiting for each thing first, and looks at
//! them after, while whoever changes one does that first and wakes after.

use alloc::vec::Vec;

use crate::handles::Object;
use crate::life::may;
use crate::thread::Wait;

/// `wait(list, count, until)`: sleeps until one of the things in the list
/// may have changed, or the clock (`SYS_UPTIME`) says `until`; `u64::MAX`
/// is never. Zero where it is worth looking again, which may be for no
/// reason, and 1 where the time is up.
pub const SYS_WAIT: u64 = 115;

/// `sync(op, handle)`. By `op`:
///
/// 0. takes what a wait on `handle` would, if it can be had now: 0 where
///    it was, 1 where a wait would go on;
/// 1. nothing, but says whether it may be waited on.
pub const SYS_SYNC: u64 = 114;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOACCESS: u32 = 998;

/// Sixty-four things, as `WaitForMultipleObjects` has it, and the word a
/// thread is told of its own calls by (kernel32's apc.rs).
pub const MOST: usize = 65;

/// One thing to be waited for.
#[repr(C)]
#[derive(Clone, Copy)]
struct Item {
    /// 0 for a handle, or how many bytes a word has.
    what: u64,
    /// The handle, or where the word is.
    at: u64,
    /// What the word held when its owner looked. While it still does,
    /// there is nothing new.
    seen: u64,
}

impl Object {
    /// Whether a wait on it is over, and what wakes one that is not. None
    /// for what cannot be waited for.
    fn waited(&self) -> Option<(bool, Wait)> {
        match self {
            Object::Console => None,
            Object::Process(body) => Some((body.life.over(), body.life.reason())),
            Object::Thread(strand) => Some((strand.life.over(), strand.life.reason())),
        }
    }
}

/// What a handle names, for a wait.
fn waitable(h: u64) -> Result<Object, u32> {
    let (object, access) = crate::handles::named(h)?;
    if object.waited().is_none() {
        return Err(ERROR_INVALID_HANDLE);
    }
    if access & may::WAIT == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(object)
}

/// `SYS_SYNC`.
pub fn sync(op: u64, h: u64) -> Result<u64, u32> {
    match op {
        0 => {
            let object = waitable(h)?;
            Ok(!object.waited().is_some_and(|(over, _)| over) as u64)
        }
        1 => waitable(h).map(|_| 0),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// How long a thread sleeps at most before it looks again on its own.
/// Nothing is known to need it: it is there so that a wake that is lost
/// after all is a stumble and not a program that stands still for good.
const LOOK_AGAIN_MS: u64 = 100;

/// `SYS_WAIT`.
pub fn wait(list: u64, count: u64, until: u64) -> Result<u64, u32> {
    let count = count as usize;
    if count == 0 || count > MOST {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut items = [Item { what: 0, at: 0, seen: 0 }; MOST];
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(items.as_mut_ptr() as *mut u8, count * core::mem::size_of::<Item>())
    };
    if !crate::vm::copy_from_user(bytes, list) {
        return Err(ERROR_NOACCESS);
    }
    let items = &items[..count];
    // Held until this is over: what wakes a sleeper is known by its place
    // in memory, which must not become another's meanwhile.
    let mut objects: Vec<Object> = Vec::new();
    let mut reasons = [0u64; MOST];
    for (item, reason) in items.iter().zip(&mut reasons) {
        *reason = match item.what {
            0 => {
                let object = waitable(item.at)?;
                let Some((_, why)) = object.waited() else { return Err(ERROR_INVALID_HANDLE) };
                objects.push(object);
                why.pack()
            }
            1 | 2 | 4 | 8 if item.at % item.what == 0 && crate::user::readable(item.at, item.what) => {
                crate::thread::word_of_ours(item.at).pack()
            }
            _ => return Err(ERROR_NOACCESS),
        };
    }

    crate::thread::arm_any(&reasons[..count]);
    let mut object = objects.iter();
    let news = items.iter().any(|item| match item.what {
        0 => object.next().and_then(|o| o.waited()).is_none_or(|(over, _)| over),
        size => {
            // A word that is gone is news too: its owner finds out.
            let mut word = [0u8; 8];
            let mask = if size == 8 { u64::MAX } else { (1 << (size * 8)) - 1 };
            !crate::vm::copy_from_user(&mut word[..size as usize], item.at)
                || u64::from_le_bytes(word) != item.seen & mask
        }
    });
    // Being told to end wakes a sleeper once, and that may have been before
    // it was one.
    if !news && !crate::thread::leaving() {
        let backstop = crate::time::cycles() + crate::time::ms(LOOK_AGAIN_MS);
        crate::thread::sleep_until(until.min(backstop));
    }
    crate::thread::disarm();
    Ok((crate::time::cycles() >= until) as u64)
}
