//! What a program holds of the tree: `IStorage`, `IStream` and
//! `IEnumSTATSTG`.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;
use core::ffi::c_void;
use core::mem::transmute;

use super::write::Kind;
use super::*;
use crate::com::*;
use crate::stream::{IID_ISEQUENTIALSTREAM, IID_ISTREAM};
use crate::{CoTaskMemAlloc, CoTaskMemFree};

const IID_ISTORAGE: Guid = ole(0xB);
const IID_IENUMSTATSTG: Guid = ole(0xD);

const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STGM_ACCESS: u32 = 3;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_SHARE_DENY_WRITE: u32 = 0x20;
const STGM_SHARE: u32 = 0x70;
const STGM_CREATE: u32 = 0x1000;
const STGM_TRANSACTED: u32 = 0x1_0000;
const STGM_CONVERT: u32 = 0x2_0000;
const STGM_NOSCRATCH: u32 = 0x10_0000;
const STGM_SIMPLE: u32 = 0x800_0000;
const STGM_DELETEONRELEASE: u32 = 0x400_0000;

/// STATSTG.
#[repr(C)]
#[derive(Clone, Copy)]
struct Stat {
    name: *mut u16,
    kind: u32,
    gap: u32,
    size: u64,
    modified: u64,
    created: u64,
    accessed: u64,
    mode: u32,
    locks: u32,
    class: Guid,
    state: u32,
    reserved: u32,
}

/// What `Stat` and an enumeration say of a node.
unsafe fn describe(node: &Node, mode: u32, named: bool) -> Result<Stat, i32> {
    let mut name = core::ptr::null_mut();
    if named && node.kind != Kind::Root {
        let from = node.name.borrow();
        name = CoTaskMemAlloc((from.len() + 1) * 2) as *mut u16;
        if name.is_null() {
            return Err(STG_E_INSUFFICIENTMEMORY);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(from.as_ptr(), name, from.len());
            name.add(from.len()).write(0);
        }
    }
    Ok(Stat {
        name,
        kind: if node.kind == Kind::Stream { 2 } else { 1 },
        gap: 0,
        size: node.data.borrow().len() as u64,
        modified: node.modified.get(),
        created: node.created.get(),
        accessed: 0,
        mode,
        locks: 0,
        class: node.class.get(),
        state: node.state.get(),
        reserved: 0,
    })
}

unsafe fn give_stat(node: &Node, mode: u32, out: *mut Stat, flags: u32) -> i32 {
    const STATFLAG_NONAME: u32 = 1;
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if flags > STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    match unsafe { describe(node, mode, flags == 0) } {
        Ok(stat) => {
            unsafe { out.write_unaligned(stat) };
            S_OK
        }
        Err(error) => error,
    }
}

/// The mode something inside a storage is made or opened with: for this
/// object alone, and for no more than the storage itself is.
fn mode_inside(of: u32, mode: u32, kind: Kind, creating: bool) -> Result<u32, i32> {
    let transacted = mode & STGM_TRANSACTED != 0 && kind == Kind::Stream;
    // Reading while others may read is a mode there is, but not here.
    if mode & STGM_DELETEONRELEASE != 0 || transacted || mode & (STGM_SHARE | STGM_ACCESS) == STGM_SHARE_DENY_WRITE {
        return Err(STG_E_INVALIDFUNCTION);
    }
    if creating && mode & STGM_CONVERT != 0 {
        return Err(if kind == Kind::Stream { STG_E_INVALIDFUNCTION } else { STG_E_UNIMPLEMENTEDFUNCTION });
    }
    let known = STGM_ACCESS | STGM_SHARE | STGM_TRANSACTED | STGM_SIMPLE | if creating { STGM_CREATE } else { 0 };
    let (access, most) = (mode & STGM_ACCESS, of & STGM_ACCESS);
    if mode & !known != 0
        || mode & STGM_SHARE != STGM_SHARE_EXCLUSIVE
        || access > STGM_READWRITE
        || most != STGM_READWRITE && access != most
    {
        return Err(STG_E_INVALIDFLAG);
    }
    Ok(mode & !STGM_CREATE)
}

fn code(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(S_OK)
}

unsafe fn tell<T>(out: *mut T, value: T) {
    if !out.is_null() {
        unsafe { out.write_unaligned(value) };
    }
}

// ---- IStorage ----------------------------------------------------------

/// The flags of `Commit`: STGC_OVERWRITE, _ONLYIFCURRENT,
/// _DANGEROUSLYCOMMITMERELYTODISKCACHE and _CONSOLIDATE. All is written
/// whole, by the only one who can, so each is the same.
const STGC_ALL: u32 = 0xF;

#[repr(C)]
struct Storage {
    table: *const StorageTable,
    count: Cell<u32>,
    node: Rc<Node>,
    open: Open,
    mode: u32,
    /// What the node is a copy of, when this is transacted.
    committed: Option<Rc<Node>>,
    /// The `ILockBytes` a root is written to, or null.
    bytes: *mut c_void,
}

type ThisStorage = *mut Storage;
type Name = *const u16;

#[repr(C)]
struct StorageTable {
    query: unsafe extern "system" fn(ThisStorage, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(ThisStorage) -> u32,
    release: unsafe extern "system" fn(ThisStorage) -> u32,
    create_stream: unsafe extern "system" fn(ThisStorage, Name, u32, u32, u32, *mut *mut c_void) -> i32,
    open_stream: unsafe extern "system" fn(ThisStorage, Name, *mut c_void, u32, u32, *mut *mut c_void) -> i32,
    create_storage: unsafe extern "system" fn(ThisStorage, Name, u32, u32, u32, *mut *mut c_void) -> i32,
    open_storage:
        unsafe extern "system" fn(ThisStorage, Name, *mut c_void, u32, *const Name, u32, *mut *mut c_void) -> i32,
    copy_to: unsafe extern "system" fn(ThisStorage, u32, *const Guid, *const Name, *mut c_void) -> i32,
    move_element_to: unsafe extern "system" fn(ThisStorage, Name, *mut c_void, Name, u32) -> i32,
    commit: unsafe extern "system" fn(ThisStorage, u32) -> i32,
    revert: unsafe extern "system" fn(ThisStorage) -> i32,
    enum_elements: unsafe extern "system" fn(ThisStorage, u32, *mut c_void, u32, *mut *mut c_void) -> i32,
    destroy_element: unsafe extern "system" fn(ThisStorage, Name) -> i32,
    rename_element: unsafe extern "system" fn(ThisStorage, Name, Name) -> i32,
    set_element_times:
        unsafe extern "system" fn(ThisStorage, Name, *const u64, *const u64, *const u64) -> i32,
    set_class: unsafe extern "system" fn(ThisStorage, *const Guid) -> i32,
    set_state_bits: unsafe extern "system" fn(ThisStorage, u32, u32) -> i32,
    stat: unsafe extern "system" fn(ThisStorage, *mut Stat, u32) -> i32,
}

static STORAGE: StorageTable = StorageTable {
    query: storage_query, add_ref: storage_add_ref, release: storage_release, create_stream, open_stream,
    create_storage, open_storage, copy_to, move_element_to, commit, revert, enum_elements, destroy_element,
    rename_element, set_element_times, set_class, set_state_bits, stat,
};

fn storage(node: Rc<Node>, mode: u32, bytes: *mut c_void) -> *mut c_void {
    let open = node.opened();
    let (node, committed) = if mode & STGM_TRANSACTED != 0 {
        let copy = node.copied();
        *node.copy.borrow_mut() = Rc::downgrade(&copy);
        (copy, Some(node))
    } else {
        (node, None)
    };
    let new = Storage { table: &STORAGE, count: Cell::new(1), node, open, mode, committed, bytes };
    Box::into_raw(Box::new(new)) as *mut c_void
}

/// A new file on a byte array, whatever was in it. To make what was in it
/// a stream of the new file, STGM_CONVERT, is not done; STGM_SIMPLE only
/// promises to ask for less.
pub unsafe fn root(bytes: *mut c_void, mode: u32) -> Result<*mut c_void, i32> {
    if mode & STGM_DELETEONRELEASE != 0 {
        return Err(STG_E_INVALIDFUNCTION);
    }
    if mode & STGM_CONVERT != 0 {
        return Err(STG_E_UNIMPLEMENTEDFUNCTION);
    }
    if mode & STGM_CREATE == 0 {
        // The byte array is there already, which is a file that is.
        return Err(STG_E_FILEALREADYEXISTS);
    }
    let known = STGM_ACCESS | STGM_SHARE | STGM_CREATE | STGM_TRANSACTED | STGM_NOSCRATCH | STGM_SIMPLE;
    if mode & !known != 0 || mode & STGM_SHARE != STGM_SHARE_EXCLUSIVE || mode & STGM_ACCESS > STGM_READWRITE {
        return Err(STG_E_INVALIDFLAG);
    }
    let node = Node::new(Kind::Root, 0, "Root Entry".encode_utf16().collect());
    unsafe {
        save(&node, bytes)?;
        add_ref(bytes);
    }
    Ok(storage(node, mode & !STGM_CREATE, bytes))
}

/// Writes the file to an `ILockBytes`.
unsafe fn save(root: &Node, bytes: *mut c_void) -> Result<(), i32> {
    type WriteAt = unsafe extern "system" fn(*mut c_void, u64, *const u8, u32, *mut u32) -> i32;
    type Flush = unsafe extern "system" fn(*mut c_void) -> i32;
    type SetSize = unsafe extern "system" fn(*mut c_void, u64) -> i32;
    let file = file(root);
    let Ok(size) = u32::try_from(file.len()) else { return Err(STG_E_MEDIUMFULL) };
    let good = |result: i32| if result < 0 { Err(result) } else { Ok(()) };
    unsafe {
        good(transmute::<*const c_void, SetSize>(slot(bytes, 6))(bytes, size as u64))?;
        let mut done = 0;
        good(transmute::<*const c_void, WriteAt>(slot(bytes, 4))(bytes, 0, file.as_ptr(), size, &mut done))?;
        if done != size {
            return Err(STG_E_MEDIUMFULL);
        }
        good(transmute::<*const c_void, Flush>(slot(bytes, 5))(bytes))
    }
}

/// What a call does to a storage.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Any,
    Reads,
    Writes,
}

impl Storage {
    /// The node, if this may be used so.
    fn usable(&self, to: Use) -> Result<&Rc<Node>, i32> {
        let refused = match self.mode & STGM_ACCESS {
            STGM_WRITE => Use::Reads,
            STGM_READWRITE => Use::Any,
            _ => Use::Writes,
        };
        if !self.open.get() {
            Err(STG_E_REVERTED)
        } else if to != Use::Any && to == refused {
            Err(STG_E_ACCESSDENIED)
        } else {
            Ok(&self.node)
        }
    }
}

unsafe extern "system" fn storage_query(this: ThisStorage, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_ISTORAGE {
            out.write_unaligned(core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        storage_add_ref(this);
        out.write_unaligned(this as *mut c_void);
        S_OK
    }
}

unsafe extern "system" fn storage_add_ref(this: ThisStorage) -> u32 {
    let _held = hold();
    unsafe {
        let count = &(*this).count;
        count.set(count.get() + 1);
        count.get()
    }
}

unsafe extern "system" fn storage_release(this: ThisStorage) -> u32 {
    let _held = hold();
    unsafe {
        let left = (*this).count.get() - 1;
        (*this).count.set(left);
        if left == 0 {
            let gone = Box::from_raw(this);
            if gone.open.get() {
                gone.node.shut_inside();
            }
            if !gone.bytes.is_null() {
                if gone.committed.is_none() {
                    // There is nobody left to tell if it fails.
                    let _ = save(&gone.node, gone.bytes);
                }
                release(gone.bytes);
            }
        }
        left
    }
}

/// Makes or opens something, and gives it.
unsafe fn give(out: *mut *mut c_void, what: impl FnOnce() -> Result<*mut c_void, i32>) -> i32 {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let _held = hold();
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    match what() {
        Ok(object) => {
            unsafe { out.write_unaligned(object) };
            S_OK
        }
        Err(error) => error,
    }
}

impl Storage {
    unsafe fn create(&self, kind: Kind, name: Name, mode: u32, reserved: bool) -> Result<(Rc<Node>, u32), i32> {
        let name = unsafe { name_of(name)? };
        if reserved {
            return Err(STG_E_INVALIDPARAMETER);
        }
        let node = self.usable(Use::Writes)?;
        let inner = mode_inside(self.mode, mode, kind, true)?;
        Ok((node.create(kind, name, mode & STGM_CREATE != 0)?, inner))
    }

    unsafe fn find(&self, kind: Kind, name: Name, mode: u32, reserved: bool) -> Result<(Rc<Node>, u32), i32> {
        let name = unsafe { name_of(name)? };
        if reserved {
            return Err(STG_E_INVALIDPARAMETER);
        }
        let own = self.usable(Use::Reads)?;
        let mode = mode_inside(self.mode, mode, kind, false)?;
        let node = own.find(&name).ok_or(STG_E_FILENOTFOUND)?;
        if node.is_open() {
            return Err(STG_E_ACCESSDENIED);
        }
        if node.kind == kind { Ok((node, mode)) } else { Err(STG_E_FILENOTFOUND) }
    }
}

unsafe extern "system" fn create_stream(
    this: ThisStorage, name: Name, mode: u32, reserved: u32, too: u32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        give(out, || {
            let (node, mode) = (*this).create(Kind::Stream, name, mode, reserved | too != 0)?;
            Ok(stream(node.clone(), node.opened(), mode, 0))
        })
    }
}

unsafe extern "system" fn open_stream(
    this: ThisStorage, name: Name, reserved: *mut c_void, mode: u32, too: u32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        give(out, || {
            let (node, mode) = (*this).find(Kind::Stream, name, mode, !reserved.is_null() || too != 0)?;
            Ok(stream(node.clone(), node.opened(), mode, 0))
        })
    }
}

unsafe extern "system" fn create_storage(
    this: ThisStorage, name: Name, mode: u32, reserved: u32, too: u32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        give(out, || {
            let (node, mode) = (*this).create(Kind::Storage, name, mode, reserved | too != 0)?;
            Ok(storage(node, mode, core::ptr::null_mut()))
        })
    }
}

/// `priority`, a storage opened before to be opened again in this one's
/// place, and `exclude`, what to empty while opening, are of a time when
/// files were slow.
unsafe extern "system" fn open_storage(
    this: ThisStorage, name: Name, priority: *mut c_void, mode: u32, exclude: *const Name, reserved: u32,
    out: *mut *mut c_void,
) -> i32 {
    unsafe {
        give(out, || {
            if !priority.is_null() || !exclude.is_null() {
                return Err(STG_E_INVALIDFUNCTION);
            }
            let (node, mode) = (*this).find(Kind::Storage, name, mode, reserved != 0)?;
            Ok(storage(node, mode, core::ptr::null_mut()))
        })
    }
}

/// What not to copy.
#[derive(Clone, Copy)]
struct Without {
    streams: bool,
    storages: bool,
}

/// Puts a node in a storage that may be anybody's, by the calls anybody
/// has. A stream takes the place of one of the name there (`over`), and
/// what is in a storage goes in the one there is.
unsafe fn put(node: &Node, name: &[u16], to: *mut c_void, over: bool) -> Result<(), i32> {
    type Create = unsafe extern "system" fn(*mut c_void, Name, u32, u32, u32, *mut *mut c_void) -> i32;
    type Reopen =
        unsafe extern "system" fn(*mut c_void, Name, *mut c_void, u32, *const Name, u32, *mut *mut c_void) -> i32;
    type Write = unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> i32;
    let mut name = name.to_vec();
    name.push(0);
    let mut made = core::ptr::null_mut();
    let nothing = core::ptr::null_mut();
    let good = |result: i32| if result < 0 { Err(result) } else { Ok(()) };
    unsafe {
        if node.kind == Kind::Stream {
            let data = node.data.borrow().clone();
            let create: Create = transmute(slot(to, 3));
            let mode = STGM_WRITE | STGM_SHARE_EXCLUSIVE | if over { STGM_CREATE } else { 0 };
            good(create(to, name.as_ptr(), mode, 0, 0, &mut made))?;
            let write: Write = transmute(slot(made, 4));
            let mut done = 0;
            let result = write(made, data.as_ptr(), data.len() as u32, &mut done);
            release(made);
            good(result)?;
            return if done as usize == data.len() { Ok(()) } else { Err(STG_E_MEDIUMFULL) };
        }
        // Into a storage that is there already, or a new one.
        let create: Create = transmute(slot(to, 5));
        let reopen: Reopen = transmute(slot(to, 6));
        let mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
        if !over || reopen(to, name.as_ptr(), nothing, mode, core::ptr::null(), 0, &mut made) < 0 {
            good(create(to, name.as_ptr(), mode, 0, 0, &mut made))?;
        }
        let result = put_inside(node, made, Without { streams: false, storages: false }, &[]);
        release(made);
        result
    }
}

unsafe fn put_inside(from: &Node, to: *mut c_void, without: Without, names: &[Vec<u16>]) -> Result<(), i32> {
    type SetClass = unsafe extern "system" fn(*mut c_void, *const Guid) -> i32;
    type SetState = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
    // Its own copy: the calls may be to a storage of this same file.
    let inside: Vec<Rc<Node>> = from.inside.borrow().clone();
    for node in &inside {
        let left_out = match node.kind {
            Kind::Stream => without.streams,
            _ => without.storages,
        };
        let name = node.name.borrow().clone();
        if left_out || names.iter().any(|n| order(n, &name).is_eq()) {
            continue;
        }
        unsafe { put(node, &name, to, true)? };
    }
    unsafe {
        let class = from.class.get();
        transmute::<*const c_void, SetClass>(slot(to, 15))(to, &class);
        transmute::<*const c_void, SetState>(slot(to, 16))(to, from.state.get(), u32::MAX);
    }
    Ok(())
}

/// Whether a storage is this one or in it, when it is one of ours.
unsafe fn within(node: &Rc<Node>, other: *mut c_void) -> bool {
    unsafe {
        let other = other as ThisStorage;
        if !core::ptr::eq((*other).table, &STORAGE) {
            return false;
        }
        fn has(node: &Rc<Node>, wanted: &Rc<Node>) -> bool {
            let copy = node.copy.borrow().upgrade();
            Rc::ptr_eq(node, wanted)
                || copy.is_some_and(|copy| has(&copy, wanted))
                || node.inside.borrow().iter().any(|inner| has(inner, wanted))
        }
        has(node, &(*other).node)
    }
}

unsafe extern "system" fn copy_to(
    this: ThisStorage, count: u32, interfaces: *const Guid, exclude: *const Name, to: *mut c_void,
) -> i32 {
    unsafe {
        if to.is_null() || count != 0 && interfaces.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let _held = hold();
        code((|| {
            let node = (*this).usable(Use::Reads)?.clone();
            if within(&node, to) {
                return Err(STG_E_ACCESSDENIED);
            }
            let mut without = Without { streams: false, storages: false };
            for i in 0..count as usize {
                let iid = interfaces.add(i).read_unaligned();
                without.streams |= iid == IID_ISTREAM;
                without.storages |= iid == IID_ISTORAGE;
            }
            let mut names = Vec::new();
            if !exclude.is_null() {
                loop {
                    let name = exclude.add(names.len()).read_unaligned();
                    if name.is_null() {
                        break;
                    }
                    names.push(name_of(name)?);
                }
            }
            put_inside(&node, to, without, &names)
        })())
    }
}

unsafe extern "system" fn move_element_to(
    this: ThisStorage, name: Name, to: *mut c_void, new_name: Name, flags: u32,
) -> i32 {
    const STGMOVE_COPY: u32 = 1;
    unsafe {
        if to.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        if flags > STGMOVE_COPY {
            return STG_E_INVALIDFLAG;
        }
        let _held = hold();
        code((|| {
            let (name, new_name) = (name_of(name)?, name_of(new_name)?);
            let node = (*this).usable(if flags == STGMOVE_COPY { Use::Reads } else { Use::Writes })?.clone();
            let element = node.find(&name).ok_or(STG_E_FILENOTFOUND)?;
            if element.is_open() || within(&element, to) {
                return Err(STG_E_ACCESSDENIED);
            }
            // Open while it is read, so that it is not made its own copy.
            let _open = element.opened();
            put(&element, &new_name, to, false)?;
            if flags != STGMOVE_COPY {
                if let Ok(at) = node.place(&name) {
                    node.inside.borrow_mut().remove(at);
                }
            }
            Ok(())
        })())
    }
}

unsafe extern "system" fn commit(this: ThisStorage, flags: u32) -> i32 {
    let _held = hold();
    unsafe {
        if flags & !STGC_ALL != 0 {
            return STG_E_INVALIDFLAG;
        }
        code((*this).usable(Use::Writes).and_then(|node| {
            if !(*this).bytes.is_null() {
                save(node, (*this).bytes)?;
            }
            if let Some(committed) = &(*this).committed {
                committed.become_as(node);
            }
            Ok(())
        }))
    }
}

/// Back to what was committed. Where nothing waits to be, that is what
/// there is.
unsafe extern "system" fn revert(this: ThisStorage) -> i32 {
    let _held = hold();
    unsafe {
        code((*this).usable(Use::Any).map(|node| {
            if let Some(committed) = &(*this).committed {
                node.shut_inside();
                node.become_as(committed);
            }
        }))
    }
}

unsafe extern "system" fn enum_elements(
    this: ThisStorage, reserved: u32, too: *mut c_void, three: u32, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        give(out, || {
            if reserved | three != 0 || !too.is_null() {
                return Err(STG_E_INVALIDPARAMETER);
            }
            let nodes = (*this).usable(Use::Reads)?.inside.borrow().clone();
            Ok(elements(nodes, 0))
        })
    }
}

unsafe extern "system" fn destroy_element(this: ThisStorage, name: Name) -> i32 {
    let _held = hold();
    unsafe {
        code((|| {
            let name = name_of(name)?;
            let node = (*this).usable(Use::Writes)?;
            let at = node.place(&name).map_err(|_| STG_E_FILENOTFOUND)?;
            let gone = node.inside.borrow_mut().remove(at);
            gone.shut();
            Ok(())
        })())
    }
}

unsafe extern "system" fn rename_element(this: ThisStorage, name: Name, new_name: Name) -> i32 {
    let _held = hold();
    unsafe {
        code((|| {
            let (name, new_name) = (name_of(name)?, name_of(new_name)?);
            let node = (*this).usable(Use::Writes)?;
            let at = node.place(&name);
            // Another that has the name; itself may, in other case.
            if node.place(&new_name).is_ok_and(|other| at != Ok(other)) {
                return Err(STG_E_ACCESSDENIED);
            }
            let at = at.map_err(|_| STG_E_FILENOTFOUND)?;
            if node.inside.borrow()[at].is_open() {
                return Err(STG_E_ACCESSDENIED);
            }
            let element = node.inside.borrow_mut().remove(at);
            *element.name.borrow_mut() = new_name;
            let place = node.place(&element.name.borrow()).unwrap_or_else(|place| place);
            node.inside.borrow_mut().insert(place, element);
            Ok(())
        })())
    }
}

/// Of a storage. The format has no times for a stream, nor for when
/// anything was last read; the root's are the file's own.
unsafe extern "system" fn set_element_times(
    this: ThisStorage, name: Name, created: *const u64, _accessed: *const u64, modified: *const u64,
) -> i32 {
    let _held = hold();
    unsafe {
        code((|| {
            let own = (*this).usable(Use::Writes)?;
            let node = if name.is_null() {
                own.clone()
            } else {
                let node = own.find(&name_of(name)?).ok_or(STG_E_FILENOTFOUND)?;
                if node.is_open() {
                    return Err(STG_E_ACCESSDENIED);
                }
                node
            };
            if node.kind == Kind::Storage {
                if !created.is_null() {
                    node.created.set(created.read_unaligned());
                }
                if !modified.is_null() {
                    node.modified.set(modified.read_unaligned());
                }
            }
            Ok(())
        })())
    }
}

unsafe extern "system" fn set_class(this: ThisStorage, class: *const Guid) -> i32 {
    let _held = hold();
    unsafe {
        if class.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        code((*this).usable(Use::Writes).map(|node| node.class.set(class.read_unaligned())))
    }
}

unsafe extern "system" fn set_state_bits(this: ThisStorage, bits: u32, mask: u32) -> i32 {
    let _held = hold();
    unsafe { code((*this).usable(Use::Writes).map(|node| node.state.set(node.state.get() & !mask | bits & mask))) }
}

unsafe extern "system" fn stat(this: ThisStorage, out: *mut Stat, flags: u32) -> i32 {
    let _held = hold();
    unsafe {
        match (*this).usable(Use::Any) {
            Ok(node) => give_stat(node, (*this).mode, out, flags),
            Err(error) => error,
        }
    }
}

// ---- IStream -----------------------------------------------------------

#[repr(C)]
struct Stream {
    table: *const StreamTable,
    count: Cell<u32>,
    node: Rc<Node>,
    open: Open,
    mode: u32,
    place: Cell<u64>,
}

type ThisStream = *mut Stream;

#[repr(C)]
struct StreamTable {
    query: unsafe extern "system" fn(ThisStream, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(ThisStream) -> u32,
    release: unsafe extern "system" fn(ThisStream) -> u32,
    read: unsafe extern "system" fn(ThisStream, *mut u8, u32, *mut u32) -> i32,
    write: unsafe extern "system" fn(ThisStream, *const u8, u32, *mut u32) -> i32,
    seek: unsafe extern "system" fn(ThisStream, i64, u32, *mut u64) -> i32,
    set_size: unsafe extern "system" fn(ThisStream, u64) -> i32,
    copy_to: unsafe extern "system" fn(ThisStream, *mut c_void, u64, *mut u64, *mut u64) -> i32,
    commit: unsafe extern "system" fn(ThisStream, u32) -> i32,
    revert: unsafe extern "system" fn(ThisStream) -> i32,
    lock_region: unsafe extern "system" fn(ThisStream, u64, u64, u32) -> i32,
    unlock_region: unsafe extern "system" fn(ThisStream, u64, u64, u32) -> i32,
    stat: unsafe extern "system" fn(ThisStream, *mut Stat, u32) -> i32,
    clone: unsafe extern "system" fn(ThisStream, *mut *mut c_void) -> i32,
}

static STREAM: StreamTable = StreamTable {
    query: stream_query, add_ref: stream_add_ref, release: stream_release, read, write, seek, set_size,
    copy_to: stream_copy_to, commit: stream_commit, revert: stream_revert, lock_region, unlock_region: lock_region,
    stat: stream_stat, clone: stream_clone,
};

fn stream(node: Rc<Node>, open: Open, mode: u32, place: u64) -> *mut c_void {
    let new = Stream { table: &STREAM, count: Cell::new(1), node, open, mode, place: Cell::new(place) };
    Box::into_raw(Box::new(new)) as *mut c_void
}

impl Stream {
    fn usable(&self) -> Result<&Node, i32> {
        if self.open.get() { Ok(&self.node) } else { Err(STG_E_REVERTED) }
    }

    fn writable(&self) -> Result<&Node, i32> {
        if self.mode & STGM_ACCESS == 0 { Err(STG_E_ACCESSDENIED) } else { self.usable() }
    }

    fn readable(&self) -> Result<&Node, i32> {
        if self.mode & STGM_ACCESS == STGM_WRITE { Err(STG_E_ACCESSDENIED) } else { self.usable() }
    }

    /// The bytes from the place on, up to so many, and past them.
    fn take(&self, count: usize) -> Result<Vec<u8>, i32> {
        let data = self.readable()?.data.borrow();
        let from = self.place.get().min(data.len() as u64) as usize;
        let bytes = data[from..][..count.min(data.len() - from)].to_vec();
        self.place.set(self.place.get() + bytes.len() as u64);
        Ok(bytes)
    }
}

/// Makes the bytes longer, the new ones zero, or shorter.
fn resize(data: &mut Vec<u8>, size: usize) -> Result<(), i32> {
    if size > data.len() && data.try_reserve(size - data.len()).is_err() {
        return Err(STG_E_MEDIUMFULL);
    }
    data.resize(size, 0);
    Ok(())
}

unsafe extern "system" fn stream_query(this: ThisStream, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_ISEQUENTIALSTREAM && iid != IID_ISTREAM {
            out.write_unaligned(core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        stream_add_ref(this);
        out.write_unaligned(this as *mut c_void);
        S_OK
    }
}

unsafe extern "system" fn stream_add_ref(this: ThisStream) -> u32 {
    let _held = hold();
    unsafe {
        let count = &(*this).count;
        count.set(count.get() + 1);
        count.get()
    }
}

unsafe extern "system" fn stream_release(this: ThisStream) -> u32 {
    let _held = hold();
    unsafe {
        let left = (*this).count.get() - 1;
        (*this).count.set(left);
        if left == 0 {
            drop(Box::from_raw(this));
        }
        left
    }
}

unsafe extern "system" fn read(this: ThisStream, into: *mut u8, count: u32, got: *mut u32) -> i32 {
    unsafe {
        tell(got, 0);
        if into.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let _held = hold();
        code((*this).take(count as usize).map(|bytes| {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), into, bytes.len());
            tell(got, bytes.len() as u32);
        }))
    }
}

unsafe extern "system" fn write(this: ThisStream, from: *const u8, count: u32, put: *mut u32) -> i32 {
    unsafe {
        tell(put, 0);
        if from.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let _held = hold();
        code((*this).writable().and_then(|node| {
            if count == 0 {
                return Ok(());
            }
            let place = (*this).place.get();
            // No longer than a stream of a file of this version can be.
            let end = place.checked_add(count as u64).filter(|&end| end <= i32::MAX as u64).ok_or(STG_E_MEDIUMFULL)?;
            let mut data = node.data.borrow_mut();
            if end as usize > data.len() {
                resize(&mut data, end as usize)?;
            }
            let to = &mut data[place as usize..end as usize];
            core::ptr::copy_nonoverlapping(from, to.as_mut_ptr(), to.len());
            (*this).place.set(end);
            tell(put, count);
            Ok(())
        }))
    }
}

unsafe extern "system" fn seek(this: ThisStream, by: i64, from: u32, now: *mut u64) -> i32 {
    unsafe {
        tell(now, 0);
        let _held = hold();
        code((*this).usable().and_then(|node| {
            let start = match from {
                0 => 0,
                1 => (*this).place.get() as i128,
                2 => node.data.borrow().len() as i128,
                _ => return Err(STG_E_INVALIDFUNCTION),
            };
            let to = u64::try_from(start + by as i128).map_err(|_| STG_E_INVALIDFUNCTION)?;
            (*this).place.set(to);
            tell(now, to);
            Ok(())
        }))
    }
}

unsafe extern "system" fn set_size(this: ThisStream, size: u64) -> i32 {
    unsafe {
        let _held = hold();
        code((*this).writable().and_then(|node| {
            let size = i32::try_from(size).map_err(|_| STG_E_MEDIUMFULL)?;
            resize(&mut node.data.borrow_mut(), size as usize)
        }))
    }
}

unsafe extern "system" fn stream_copy_to(
    this: ThisStream, to: *mut c_void, count: u64, got: *mut u64, put: *mut u64,
) -> i32 {
    type Write = unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> i32;
    unsafe {
        tell(got, 0);
        tell(put, 0);
        if to.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let _held = hold();
        code((|| {
            let bytes = (*this).take(count.min(u32::MAX as u64) as usize)?;
            tell(got, bytes.len() as u64);
            if bytes.is_empty() {
                return Ok(());
            }
            let mut done = 0;
            let write: Write = transmute(slot(to, 4));
            let result = write(to, bytes.as_ptr(), bytes.len() as u32, &mut done);
            tell(put, done as u64);
            if result < 0 { Err(result) } else { Ok(()) }
        })())
    }
}

/// What is written is in the storage already.
unsafe extern "system" fn stream_commit(this: ThisStream, flags: u32) -> i32 {
    if flags & !STGC_ALL != 0 { STG_E_INVALIDFLAG } else { unsafe { stream_revert(this) } }
}

unsafe extern "system" fn stream_revert(this: ThisStream) -> i32 {
    let _held = hold();
    unsafe { code((*this).usable().map(|_| ())) }
}

unsafe extern "system" fn lock_region(_: ThisStream, _: u64, _: u64, _: u32) -> i32 {
    STG_E_INVALIDFUNCTION
}

unsafe extern "system" fn stream_stat(this: ThisStream, out: *mut Stat, flags: u32) -> i32 {
    let _held = hold();
    unsafe {
        match (*this).usable() {
            Ok(node) => give_stat(node, (*this).mode, out, flags),
            Err(error) => error,
        }
    }
}

unsafe extern "system" fn stream_clone(this: ThisStream, out: *mut *mut c_void) -> i32 {
    unsafe {
        give(out, || {
            (*this).usable()?;
            Ok(stream((*this).node.clone(), (*this).open.clone(), (*this).mode, (*this).place.get()))
        })
    }
}

// ---- IEnumSTATSTG ------------------------------------------------------

/// What was in a storage when it was asked.
#[repr(C)]
struct Elements {
    table: *const ElementsTable,
    count: Cell<u32>,
    nodes: Vec<Rc<Node>>,
    place: Cell<usize>,
}

type ThisElements = *mut Elements;

#[repr(C)]
struct ElementsTable {
    query: unsafe extern "system" fn(ThisElements, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(ThisElements) -> u32,
    release: unsafe extern "system" fn(ThisElements) -> u32,
    next: unsafe extern "system" fn(ThisElements, u32, *mut Stat, *mut u32) -> i32,
    skip: unsafe extern "system" fn(ThisElements, u32) -> i32,
    reset: unsafe extern "system" fn(ThisElements) -> i32,
    clone: unsafe extern "system" fn(ThisElements, *mut *mut c_void) -> i32,
}

static ELEMENTS: ElementsTable = ElementsTable {
    query: elements_query, add_ref: elements_add_ref, release: elements_release, next, skip, reset,
    clone: elements_clone,
};

fn elements(nodes: Vec<Rc<Node>>, place: usize) -> *mut c_void {
    let new = Elements { table: &ELEMENTS, count: Cell::new(1), nodes, place: Cell::new(place) };
    Box::into_raw(Box::new(new)) as *mut c_void
}

unsafe extern "system" fn elements_query(this: ThisElements, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_IENUMSTATSTG {
            out.write_unaligned(core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        elements_add_ref(this);
        out.write_unaligned(this as *mut c_void);
        S_OK
    }
}

unsafe extern "system" fn elements_add_ref(this: ThisElements) -> u32 {
    let _held = hold();
    unsafe {
        let count = &(*this).count;
        count.set(count.get() + 1);
        count.get()
    }
}

unsafe extern "system" fn elements_release(this: ThisElements) -> u32 {
    let _held = hold();
    unsafe {
        let left = (*this).count.get() - 1;
        (*this).count.set(left);
        if left == 0 {
            drop(Box::from_raw(this));
        }
        left
    }
}

unsafe extern "system" fn next(this: ThisElements, count: u32, out: *mut Stat, got: *mut u32) -> i32 {
    unsafe {
        tell(got, 0);
        if out.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        if got.is_null() && count != 1 {
            return STG_E_INVALIDPARAMETER;
        }
        let _held = hold();
        let mut n = 0;
        while n < count {
            let Some(node) = (&(*this).nodes).get((*this).place.get()) else { break };
            match describe(node, 0, true) {
                Ok(stat) => out.add(n as usize).write_unaligned(stat),
                Err(error) => {
                    // Those given so far are taken back with their names.
                    for i in 0..n {
                        CoTaskMemFree((*out.add(i as usize)).name as *mut c_void);
                    }
                    (*this).place.set((*this).place.get() - n as usize);
                    return error;
                }
            }
            (*this).place.set((*this).place.get() + 1);
            n += 1;
        }
        tell(got, n);
        if n == count { S_OK } else { S_FALSE }
    }
}

unsafe extern "system" fn skip(this: ThisElements, count: u32) -> i32 {
    let _held = hold();
    unsafe {
        let left = (*this).nodes.len() - (*this).place.get();
        (*this).place.set((*this).place.get() + left.min(count as usize));
        if count as usize <= left { S_OK } else { S_FALSE }
    }
}

unsafe extern "system" fn reset(this: ThisElements) -> i32 {
    let _held = hold();
    unsafe { (*this).place.set(0) };
    S_OK
}

unsafe extern "system" fn elements_clone(this: ThisElements, out: *mut *mut c_void) -> i32 {
    unsafe { give(out, || Ok(elements((*this).nodes.clone(), (*this).place.get()))) }
}
