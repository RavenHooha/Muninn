//! Waiting for any of several things, in one sleep.
//!
//! What a program waits for is a word of its own memory, which it knows
//! how to read, or something of the kernel's by its handle. A thread names
//! all of them at once and sleeps until one may have changed. A word it
//! looks at again itself. What is the kernel's is taken for it here, so
//! that a wait goes on to its end though the handle is closed meanwhile,
//! as on Windows.
//!
//! No change is slept through, for the reason a sleep on one word misses
//! none: the thread is marked as waiting for each thing first, and looks at
//! them after, while whoever changes one does that first and wakes after.

use alloc::vec::Vec;

use crate::handles::Object;
use crate::life::may;
use crate::signals::Took;
use crate::thread::Wait;

/// `wait(list, count, until)`: sleeps until one of the things in the list
/// may have changed, or the clock (`SYS_UPTIME`) says `until`; `u64::MAX`
/// is never. Zero where it is worth looking again, which may be for no
/// reason, 1 where the time is up, and `TOOK` or `TOOK_LEFT_BEHIND` with its
/// place in the list where one was had.
pub const SYS_WAIT: u64 = 115;

const TOOK: u64 = 0x100;
const TOOK_LEFT_BEHIND: u64 = 0x200;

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
    /// `LOOK` or `TAKE` for a handle, or how many bytes a word has.
    what: u64,
    /// The handle, or where the word is.
    at: u64,
    /// What the word held when its owner looked. While it still does,
    /// there is nothing new.
    seen: u64,
}

const LOOK: u64 = 0;
const TAKE: u64 = 16;

impl Object {
    /// Takes what a wait would, if it can be had now.
    pub fn take(&self) -> Took {
        match self {
            Object::Signal(signal) => signal.take(),
            // What has ended stays so.
            _ => if self.waited().is_some_and(|(over, _)| over) { Took::Yes } else { Took::No },
        }
    }

    /// Whether a wait on it is over, and what wakes one that is not. None
    /// for what cannot be waited for.
    pub fn waited(&self) -> Option<(bool, Wait)> {
        match self {
            Object::Console | Object::Token(_) => None,
            Object::Process(body) => Some((body.life.over(), body.life.reason())),
            Object::Thread(strand) => Some((strand.life.over(), strand.life.reason())),
            Object::Signal(signal) => Some(signal.waited()),
            Object::Job(holder) => Some(holder.job.waited()),
        }
    }
}

/// What a handle names, for a wait.
pub fn waitable(h: u64) -> Result<Object, u32> {
    let (object, access) = crate::handles::named(h)?;
    if object.waited().is_none() {
        return Err(ERROR_INVALID_HANDLE);
    }
    if access & may::WAIT == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(object)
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
            LOOK | TAKE => {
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

    // What is new, by the answer for it. To a suspended thread nothing is:
    // what it would take is for whoever is running.
    let news = || {
        if crate::thread::suspended() {
            return None;
        }
        let mut object = objects.iter();
        items.iter().enumerate().find_map(|(i, item)| match item.what {
            TAKE => match object.next()?.take() {
                Took::No => None,
                Took::Yes => Some(TOOK | i as u64),
                Took::LeftBehind => Some(TOOK_LEFT_BEHIND | i as u64),
            },
            LOOK => object.next()?.waited().is_none_or(|(over, _)| over).then_some(0),
            size => {
                // A word that is gone is news too: its owner finds out.
                let mut word = [0u8; 8];
                let mask = if size == 8 { u64::MAX } else { (1 << (size * 8)) - 1 };
                let changed = !crate::vm::copy_from_user(&mut word[..size as usize], item.at)
                    || u64::from_le_bytes(word) != item.seen & mask;
                changed.then_some(0)
            }
        })
    };
    loop {
        crate::thread::arm_any(&reasons[..count]);
        if let Some(answer) = news() {
            crate::thread::disarm();
            return Ok(answer);
        }
        // Being told to end wakes a sleeper once, and that may have been
        // before it was one. So does being sent elsewhere.
        let leaving = crate::thread::leaving() || crate::thread::sent_elsewhere();
        if !leaving {
            let backstop = crate::time::cycles() + crate::time::ms(LOOK_AGAIN_MS);
            crate::thread::sleep_until(until.min(backstop));
        }
        crate::thread::disarm();
        if let Some(answer) = news() {
            return Ok(answer);
        }
        if crate::time::cycles() >= until {
            return Ok(1);
        }
        if leaving || crate::thread::leaving() || crate::thread::sent_elsewhere() {
            return Ok(0);
        }
    }
}
