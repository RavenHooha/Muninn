//! `StgCreateDocfileOnILockBytes`: a compound file, which is storages and
//! streams in one file, as a tree in memory that is written to the byte
//! array when it is committed or let go (`write.rs`).
//!
//! It is what dragging and the clipboard give an embedded object or a
//! mail message as. New files are made; an old one is not opened, and
//! Windows' functions for that are not in this library.
//!
//! The rules are Windows' own: a storage or stream is open once at a time,
//! and one whose storage is let go, or that is destroyed or made anew,
//! answers STG_E_REVERTED from then on. Where Windows writes as it goes,
//! the byte array is behind here until the next `Commit` or the last
//! `Release`. What is open transacted is a copy, which `Commit` puts in the
//! place of what it was made from, and `Revert` makes again.
//!
//! One lock holds for all of it, and may be taken again by the thread
//! that has it: `CopyTo` and `Commit` call objects that are the program's.

mod objects;
mod write;

use alloc::rc::{Rc, Weak};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell, UnsafeCell};
use core::cmp::Ordering;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering as Atomic};

use crate::com::{Guid, guid};
use write::{Entry, Kind};

pub const STG_E_INVALIDFUNCTION: i32 = 0x8003_0001u32 as i32;
pub const STG_E_FILENOTFOUND: i32 = 0x8003_0002u32 as i32;
pub const STG_E_ACCESSDENIED: i32 = 0x8003_0005u32 as i32;
pub const STG_E_INSUFFICIENTMEMORY: i32 = 0x8003_0008u32 as i32;
pub const STG_E_INVALIDPOINTER: i32 = 0x8003_0009u32 as i32;
pub const STG_E_FILEALREADYEXISTS: i32 = 0x8003_0050u32 as i32;
pub const STG_E_INVALIDPARAMETER: i32 = 0x8003_0057u32 as i32;
pub const STG_E_MEDIUMFULL: i32 = 0x8003_0070u32 as i32;
pub const STG_E_INVALIDNAME: i32 = 0x8003_00FCu32 as i32;
pub const STG_E_UNIMPLEMENTEDFUNCTION: i32 = 0x8003_00FEu32 as i32;
pub const STG_E_INVALIDFLAG: i32 = 0x8003_00FFu32 as i32;
pub const STG_E_REVERTED: i32 = 0x8003_0102u32 as i32;

/// The longest a name may be.
const LONGEST: usize = 31;
/// How deep storages may be in each other. The tree is walked by calls to
/// oneself, on whatever stack the program has.
const DEEPEST: u32 = 64;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn InitializeCriticalSection(section: *mut [u64; 5]);
    fn EnterCriticalSection(section: *mut [u64; 5]);
    fn LeaveCriticalSection(section: *mut [u64; 5]);
    fn CompareStringOrdinal(a: *const u16, m: i32, b: *const u16, n: i32, ignore_case: i32) -> i32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
    fn Sleep(milliseconds: u32);
}

// ---- the lock ----------------------------------------------------------

struct Section(UnsafeCell<[u64; 5]>);
unsafe impl Sync for Section {}

static SECTION: Section = Section(UnsafeCell::new([0; 5]));
/// 0 before it is made, 1 while it is, 2 after.
static MADE: AtomicU32 = AtomicU32::new(0);

/// Held for as long as this is.
struct Held;

fn hold() -> Held {
    unsafe {
        if MADE.load(Atomic::Acquire) != 2 {
            if MADE.compare_exchange(0, 1, Atomic::AcqRel, Atomic::Acquire).is_ok() {
                InitializeCriticalSection(SECTION.0.get());
                MADE.store(2, Atomic::Release);
            }
            while MADE.load(Atomic::Acquire) != 2 {
                Sleep(0);
            }
        }
        EnterCriticalSection(SECTION.0.get());
    }
    Held
}

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { LeaveCriticalSection(SECTION.0.get()) };
    }
}

// ---- the tree ----------------------------------------------------------

/// Whether what a program holds is still good: one for each time a node
/// is opened, shared by a stream's clones.
type Open = Rc<Cell<bool>>;

/// A storage or a stream.
struct Node {
    kind: Kind,
    depth: u32,
    name: RefCell<Vec<u16>>,
    class: Cell<Guid>,
    state: Cell<u32>,
    created: Cell<u64>,
    modified: Cell<u64>,
    data: RefCell<Vec<u8>>,
    /// In `order`.
    inside: RefCell<Vec<Rc<Node>>>,
    open: RefCell<Weak<Cell<bool>>>,
    /// The copy of it that is open transacted.
    copy: RefCell<Weak<Node>>,
}

fn now() -> u64 {
    let mut now = 0;
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    now
}

/// The order of the format: the shorter name first, and then by the
/// characters in upper case.
fn order(a: &[u16], b: &[u16]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        // 1, 2 or 3, for before, equal and after.
        let answer = unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) };
        answer.cmp(&2)
    })
}

impl Node {
    fn new(kind: Kind, depth: u32, name: Vec<u16>) -> Rc<Node> {
        // A stream has no times, and the root's are the file's.
        let time = if kind == Kind::Storage { now() } else { 0 };
        Rc::new(Node {
            kind,
            depth,
            name: RefCell::new(name),
            class: Cell::new(guid(0, 0, 0, [0; 8])),
            state: Cell::new(0),
            created: Cell::new(time),
            modified: Cell::new(time),
            data: RefCell::new(Vec::new()),
            inside: RefCell::new(Vec::new()),
            open: RefCell::new(Weak::new()),
            copy: RefCell::new(Weak::new()),
        })
    }

    /// Has what another has, of its own.
    fn become_as(&self, other: &Node) {
        self.class.set(other.class.get());
        self.state.set(other.state.get());
        self.created.set(other.created.get());
        self.modified.set(other.modified.get());
        *self.data.borrow_mut() = other.data.borrow().clone();
        *self.inside.borrow_mut() = other.inside.borrow().iter().map(|node| node.copied()).collect();
    }

    fn copied(&self) -> Rc<Node> {
        let new = Node::new(self.kind, self.depth, self.name.borrow().clone());
        new.become_as(self);
        new
    }

    fn is_open(&self) -> bool {
        self.open.borrow().upgrade().is_some()
    }

    fn opened(&self) -> Open {
        let open = Rc::new(Cell::new(true));
        *self.open.borrow_mut() = Rc::downgrade(&open);
        open
    }

    /// What is open of it, and of all in it, is no more.
    fn shut(&self) {
        if let Some(open) = self.open.replace(Weak::new()).upgrade() {
            open.set(false);
        }
        if let Some(copy) = self.copy.replace(Weak::new()).upgrade() {
            copy.shut_inside();
        }
        self.shut_inside();
    }

    fn shut_inside(&self) {
        for node in self.inside.borrow().iter() {
            node.shut();
        }
    }

    /// Where a name is among those inside, or belongs.
    fn place(&self, name: &[u16]) -> Result<usize, usize> {
        self.inside.borrow().binary_search_by(|node| order(&node.name.borrow(), name))
    }

    fn find(&self, name: &[u16]) -> Option<Rc<Node>> {
        self.place(name).ok().map(|at| self.inside.borrow()[at].clone())
    }

    /// A new one in this storage. With `anew`, one of the same kind that has
    /// the name goes.
    fn create(&self, kind: Kind, name: Vec<u16>, anew: bool) -> Result<Rc<Node>, i32> {
        if self.depth + 1 >= DEEPEST {
            return Err(STG_E_INSUFFICIENTMEMORY);
        }
        let node = |name| Node::new(kind, self.depth + 1, name);
        match self.place(&name) {
            Ok(at) => {
                let old = self.inside.borrow()[at].clone();
                if !anew && old.is_open() {
                    return Err(STG_E_ACCESSDENIED);
                }
                if !anew || old.kind != kind {
                    return Err(STG_E_FILEALREADYEXISTS);
                }
                old.shut();
                let new = node(name);
                self.inside.borrow_mut()[at] = new.clone();
                Ok(new)
            }
            Err(at) => {
                let new = node(name);
                self.inside.borrow_mut().insert(at, new.clone());
                Ok(new)
            }
        }
    }

    /// Puts this and all in it in the list the file is written from.
    fn list(&self, entries: &mut Vec<Entry>) -> usize {
        let at = entries.len();
        entries.push(Entry {
            kind: self.kind,
            name: self.name.borrow().clone(),
            class: self.class.get(),
            state: self.state.get(),
            created: self.created.get(),
            modified: self.modified.get(),
            data: self.data.borrow().clone(),
            inside: Vec::new(),
        });
        let inside = self.inside.borrow().iter().map(|node| node.list(entries)).collect();
        entries[at].inside = inside;
        at
    }
}

fn file(root: &Node) -> Vec<u8> {
    let mut entries = Vec::new();
    root.list(&mut entries);
    write::file(&entries)
}

/// A name, if it can be one.
unsafe fn name_of(text: *const u16) -> Result<Vec<u16>, i32> {
    if text.is_null() {
        return Err(STG_E_INVALIDNAME);
    }
    let mut name = Vec::new();
    loop {
        let c = unsafe { text.add(name.len()).read_unaligned() };
        if c == 0 {
            return Ok(name);
        }
        if name.len() == LONGEST || matches!(c, 0x2F | 0x5C | 0x3A | 0x21) {
            return Err(STG_E_INVALIDNAME);
        }
        name.push(c);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StgCreateDocfileOnILockBytes(
    bytes: *mut c_void, mode: u32, reserved: u32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() || bytes.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        out.write_unaligned(core::ptr::null_mut());
        if reserved != 0 {
            return STG_E_INVALIDPARAMETER;
        }
        let _held = hold();
        match objects::root(bytes, mode) {
            Ok(storage) => {
                out.write_unaligned(storage);
                0
            }
            Err(error) => error,
        }
    }
}
