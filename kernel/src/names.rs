//! The names programs give to what they share.
//!
//! One name is one thing, whatever kind it is: a program that asks for an
//! event by the name of a job is told so. Sections have theirs in `shm`,
//! which is asked as well.
//!
//! A name lives no longer than somebody has a handle on the thing. The
//! table does not keep it alive, and what goes takes its name out (`gone`).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use crate::handles::Object;
use crate::job::Holder;
use crate::lock::Mutex;
use crate::signals::Signal;
use crate::thread::NoPreempt;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;

enum Named {
    Signal(Weak<Signal>),
    Job(Weak<Holder>),
}

impl Named {
    fn of(object: &Object) -> Option<Named> {
        match object {
            Object::Signal(s) => Some(Named::Signal(Arc::downgrade(s))),
            Object::Job(j) => Some(Named::Job(Arc::downgrade(j))),
            _ => None,
        }
    }

    fn object(&self) -> Option<Object> {
        match self {
            Named::Signal(w) => w.upgrade().map(Object::Signal),
            Named::Job(w) => w.upgrade().map(Object::Job),
        }
    }

    fn at(&self) -> *const () {
        match self {
            Named::Signal(w) => w.as_ptr() as *const (),
            Named::Job(w) => w.as_ptr() as *const (),
        }
    }
}

/// Locked before the regions of `shm` are, never after. Nothing is dropped
/// with it locked: what goes comes here.
static NAMES: Mutex<BTreeMap<Vec<u16>, Named>> = Mutex::new(BTreeMap::new());

/// What has the name, or what `make` makes to have it, and whether it was
/// there. With nothing to make it by, it is only looked for.
pub fn find_or(name: &[u16], make: Option<impl FnOnce() -> Object>) -> Result<(Object, bool), u32> {
    let _pinned = NoPreempt::new();
    let mut names = NAMES.lock();
    if let Some(there) = names.get(name).and_then(Named::object) {
        return Ok((there, true));
    }
    if crate::shm::has_name(&String::from_utf16_lossy(name)) {
        return Err(ERROR_INVALID_HANDLE);
    }
    let object = make.ok_or(ERROR_FILE_NOT_FOUND)?();
    if let Some(named) = Named::of(&object) {
        names.insert(name.to_vec(), named);
    }
    Ok((object, false))
}

/// Whether something that is no section has the name.
pub fn taken(name: &str) -> bool {
    let units: Vec<u16> = name.encode_utf16().collect();
    let _pinned = NoPreempt::new();
    let names = NAMES.lock();
    let there = names.get(&units).and_then(Named::object);
    drop(names);
    there.is_some()
}

/// The last handle on what is at `at` has gone, and its name with it. It may
/// be another's by now, made since.
pub fn gone(name: &[u16], at: *const ()) {
    let _pinned = NoPreempt::new();
    let mut names = NAMES.lock();
    if names.get(name).is_some_and(|n| core::ptr::eq(n.at(), at)) {
        names.remove(name);
    }
}

/// A name a program gives, by its address and its length in units.
pub fn from_user(at: u64, length: u32) -> Result<Vec<u16>, u32> {
    // The most a UNICODE_STRING has room for.
    const LONGEST: u32 = 32_767;
    if length > LONGEST {
        return Err(87);
    }
    // At most LONGEST.
    let mut name = alloc::vec![0u16; length as usize];
    let bytes = unsafe { core::slice::from_raw_parts_mut(name.as_mut_ptr() as *mut u8, name.len() * 2) };
    if crate::vm::copy_from_user(bytes, at) { Ok(name) } else { Err(998) }
}
