//! The shell's tree as COM objects: `IShellItem`, one place in it, and
//! `IShellFolder`, a place that has others in it, with the desktop at
//! the top (`SHGetDesktopFolder`).
//!
//! An item list, the older way of naming a place, is a run of records
//! that only the folder that made them can read. Ours are: the record's
//! length, a mark, whether it is a folder, and the name. A list comes
//! back from the program that was given it, so every length, mark and
//! name is checked before it is used, and one that is not ours is
//! E_INVALIDARG.
//!
//! What a place can say here is its names, its path, its attributes and
//! what is in it. There are no icons, menus, previews or drop targets
//! behind it (`GetUIObjectOf`, `CreateViewObject`: E_NOTIMPL), nothing
//! is renamed or opened through it, and the attributes that promise
//! those (SFGAO_CANCOPY, SFGAO_CANRENAME and the like) are not set.

use crate::com::{self, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, Guid, IID_IUNKNOWN, S_FALSE, S_OK, guid, ole};
use crate::places::{self, NOT_FOUND, Place, wide};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
    fn CoTaskMemFree(at: *mut c_void);
}

type Object = *mut c_void;

pub(crate) const IID_ISHELLITEM: Guid = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
const IID_ISHELLFOLDER: Guid = ole(0x0002_14E6);
const IID_IENUMIDLIST: Guid = ole(0x0002_14F2);
const BHID_SFOBJECT: Guid = guid(0x3981_E224, 0xF559, 0x11D3, [0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5]);

const E_FAIL: i32 = 0x8000_4005u32 as i32;
/// There is nothing of that kind behind the place.
const MK_E_NOOBJECT: i32 = 0x8004_01E5u32 as i32;

const SFGAO_HIDDEN: u32 = 0x0008_0000;
const SFGAO_READONLY: u32 = 0x0004_0000;
const SFGAO_FILESYSANCESTOR: u32 = 0x1000_0000;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
const SFGAO_HASSUBFOLDER: u32 = 0x8000_0000;

/// Those of the attributes asked for that a place has. Whether there is
/// a folder in it takes a look inside, so that is only done if asked.
pub(crate) fn attributes(of: &Place, asked: u32) -> u32 {
    let mut has = 0;
    if !of.is_desktop() {
        has |= SFGAO_FILESYSTEM;
        // The root of a volume is marked hidden on some disks; the drive
        // is not.
        if of.parts.len() > 1 {
            has |= if of.attributes & places::HIDDEN != 0 { SFGAO_HIDDEN } else { 0 };
            has |= if of.attributes & places::READ_ONLY != 0 { SFGAO_READONLY } else { 0 };
        }
    }
    if of.is_folder() {
        has |= SFGAO_FOLDER | SFGAO_FILESYSANCESTOR;
        if asked & SFGAO_HASSUBFOLDER != 0 && of.has_folders() {
            has |= SFGAO_HASSUBFOLDER;
        }
    }
    has & asked
}

/// A string in memory the caller frees with CoTaskMemFree.
fn given_away(text: &[u16]) -> *mut u16 {
    let at = unsafe { CoTaskMemAlloc((text.len() + 1) * 2) } as *mut u16;
    if !at.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), at, text.len());
            at.add(text.len()).write(0);
        }
    }
    at
}

pub(crate) unsafe fn put<T>(out: *mut T, value: T) {
    unsafe { out.write_unaligned(value) }
}

// ---- item lists ----------------------------------------------------------

/// Before the name in a record: its length, the mark, folder or not.
const RECORD: usize = 6;
const MARK: u16 = 0x6E4D;
/// No list here is longer: the longest path, a record to every letter.
const LONGEST_LIST: usize = 0x4_0000;

fn record(name: &[u16], folder: bool) -> Vec<u8> {
    let mut r = Vec::with_capacity(RECORD + name.len() * 2);
    for u in [(RECORD + name.len() * 2) as u16, MARK, folder as u16].iter().chain(name) {
        r.extend_from_slice(&u.to_le_bytes());
    }
    r
}

/// The list for what is below `above` parts of a place.
fn list(place: &Place, above: usize) -> Vec<u8> {
    let last = place.parts.len();
    let mut all = Vec::new();
    for (i, part) in place.parts.iter().enumerate().skip(above) {
        all.extend(record(part, i + 1 < last || place.is_folder()));
    }
    all
}

fn list_given_away(records: &[u8]) -> *mut u8 {
    let at = unsafe { CoTaskMemAlloc(records.len() + 2) } as *mut u8;
    if !at.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(records.as_ptr(), at, records.len());
            (at.add(records.len()) as *mut u16).write_unaligned(0);
        }
    }
    at
}

/// A place's whole list, from the desktop down, for the caller to free;
/// null when there is no memory for it.
pub(crate) fn whole_list(place: &Place) -> *mut u8 {
    list_given_away(&list(place, 0))
}

/// The place a whole list means.
pub(crate) unsafe fn place_of(list: *const u8) -> Result<Place, i32> {
    unsafe { below(&Place::DESKTOP, list) }
}

/// The place a list means below a folder, from the list alone: the disk
/// is not asked, so the attributes say folder or file and no more.
unsafe fn below(folder: &Place, mut at: *const u8) -> Result<Place, i32> {
    if at.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut place = folder.clone();
    let mut total = 0;
    loop {
        let size = unsafe { (at as *const u16).read_unaligned() } as usize;
        if size == 0 {
            return Ok(place);
        }
        total += size;
        if size <= RECORD || size % 2 != 0 || total > LONGEST_LIST || !place.is_folder() {
            return Err(E_INVALIDARG);
        }
        let unit = |i: usize| unsafe { (at.add(i * 2) as *const u16).read_unaligned() };
        if unit(1) != MARK || unit(2) > 1 {
            return Err(E_INVALIDARG);
        }
        let name: Vec<u16> = (RECORD / 2..size / 2).map(unit).collect();
        let drive = name.len() == 2 && name[1] == b':' as u16 && name[0] < 0x80 && (name[0] as u8).is_ascii_uppercase();
        let plain = !name.iter().any(|&c| c < 0x20 || (c < 0x80 && b"\\/:*?\"<>|".contains(&(c as u8))))
            && !(name.len() <= 2 && name.iter().all(|&c| c == b'.' as u16));
        if !(if place.is_desktop() { drive && unit(2) == 1 } else { plain }) {
            return Err(E_INVALIDARG);
        }
        place.attributes = if unit(2) == 1 { places::DIRECTORY } else { 0 };
        place.parts.push(name);
        at = unsafe { at.add(size) };
    }
}

// ---- IShellItem ----------------------------------------------------------

#[repr(C)]
struct Item {
    table: *const ItemTable,
    count: AtomicU32,
    place: Place,
}

#[repr(C)]
struct ItemTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    bind: unsafe extern "system" fn(Object, Object, *const Guid, *const Guid, *mut Object) -> i32,
    parent: unsafe extern "system" fn(Object, *mut Object) -> i32,
    name: unsafe extern "system" fn(Object, u32, *mut *mut u16) -> i32,
    attributes: unsafe extern "system" fn(Object, u32, *mut u32) -> i32,
    compare: unsafe extern "system" fn(Object, Object, u32, *mut i32) -> i32,
}

static ITEM: ItemTable = ItemTable {
    query: item_query,
    add_ref: item_add_ref,
    release: item_release,
    bind: item_bind,
    parent: item_parent,
    name: item_name,
    attributes: item_attributes,
    compare: item_compare,
};

pub(crate) fn new_item(place: Place) -> Object {
    Box::into_raw(Box::new(Item { table: &ITEM, count: AtomicU32::new(1), place })) as Object
}

unsafe fn item<'a>(object: Object) -> &'a Item {
    unsafe { &*(object as *const Item) }
}

unsafe extern "system" fn item_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_ISHELLITEM]) }
}

/// QueryInterface for an object with one table.
pub(crate) unsafe fn answer(this: Object, iid: *const Guid, out: *mut Object, has: &[Guid]) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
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

unsafe extern "system" fn item_add_ref(this: Object) -> u32 {
    unsafe { item(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn item_release(this: Object) -> u32 {
    let left = unsafe { item(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this as *mut Item) });
    }
    left
}

/// What is behind the place. The folder object is; a stream, a property
/// store and the rest of the shell's handlers are not.
unsafe extern "system" fn item_bind(
    this: Object, _context: Object, handler: *const Guid, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() || handler.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if handler.read_unaligned() != BHID_SFOBJECT {
            return MK_E_NOOBJECT;
        }
        let place = &item(this).place;
        if !place.is_folder() {
            return E_FAIL;
        }
        handed(new_folder(place.clone()), iid, out)
    }
}

/// A new object as the interface asked for, or not at all.
pub(crate) unsafe fn handed(object: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe {
        let result = com::query(object, iid, out);
        com::release(object);
        result
    }
}

unsafe extern "system" fn item_parent(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let (object, result) = match unsafe { item(this) }.place.parent() {
        Some(parent) => (new_item(parent), S_OK),
        None => (core::ptr::null_mut(), MK_E_NOOBJECT),
    };
    unsafe { put(out, object) };
    result
}

/// SIGDN: what the name is for decides which name it is. One that is no
/// form at all is the ordinary name, as on Windows.
const SIGDN_DESKTOPABSOLUTEPARSING: u32 = 0x8002_8000;
const SIGDN_DESKTOPABSOLUTEEDITING: u32 = 0x8004_C000;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const SIGDN_URL: u32 = 0x8006_8000;

unsafe extern "system" fn item_name(this: Object, form: u32, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let place = &unsafe { item(this) }.place;
    unsafe { put(out, core::ptr::null_mut()) };
    let text = match form {
        // The desktop is no file, and has no address.
        SIGDN_FILESYSPATH if place.is_desktop() => return E_INVALIDARG,
        SIGDN_URL if place.is_desktop() => return E_NOTIMPL,
        SIGDN_DESKTOPABSOLUTEPARSING | SIGDN_DESKTOPABSOLUTEEDITING if place.is_desktop() => place.name(),
        SIGDN_DESKTOPABSOLUTEPARSING | SIGDN_DESKTOPABSOLUTEEDITING | SIGDN_FILESYSPATH => place.path(),
        SIGDN_URL => place.address(),
        _ => place.name(),
    };
    let text = given_away(&text);
    unsafe { put(out, text) };
    if text.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "system" fn item_attributes(this: Object, asked: u32, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let has = attributes(&unsafe { item(this) }.place, asked);
    unsafe { put(out, has) };
    if has == asked { S_OK } else { S_FALSE }
}

/// Which of two items comes first. The other one may be any program's,
/// so it is asked for its path and looked up.
unsafe extern "system" fn item_compare(this: Object, other: Object, _hint: u32, out: *mut i32) -> i32 {
    if out.is_null() || other.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, 0);
        let mine = &item(this).place;
        let order = if *(other as *const *const ItemTable) == &raw const ITEM {
            mine.order(&item(other).place)
        } else {
            type Name = unsafe extern "system" fn(Object, u32, *mut *mut u16) -> i32;
            let ask = core::mem::transmute::<*const c_void, Name>(com::slot(other, 5));
            let mut text = core::ptr::null_mut();
            let result = ask(other, SIGDN_FILESYSPATH, &mut text);
            if result < 0 {
                return result;
            }
            let theirs = Place::parse(wide(text));
            CoTaskMemFree(text as Object);
            match theirs {
                Ok(theirs) => mine.order(&theirs),
                Err(why) => return why,
            }
        };
        put(out, order as i32);
        if order == Ordering::Equal { S_OK } else { S_FALSE }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHCreateItemFromParsingName(
    name: *const u16, _context: Object, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if name.is_null() || iid.is_null() {
            return E_INVALIDARG;
        }
        match Place::parse(wide(name)) {
            Ok(place) => handed(new_item(place), iid, out),
            Err(why) => why,
        }
    }
}

/// An item for a path whether or not anything is there yet, for this
/// system's own libraries: the file a save dialog was given a name for
/// is an item before it is a file. Not a Windows function - there a
/// program that wants such an item hands the parser a description of the
/// file that is to be.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_item(path: *const u16, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        match Place::named(wide(path)) {
            Ok(place) => {
                put(out, new_item(place));
                S_OK
            }
            Err(why) => why,
        }
    }
}

// ---- IShellFolder --------------------------------------------------------

#[repr(C)]
struct Folder {
    table: *const FolderTable,
    count: AtomicU32,
    place: Place,
}

type Lists = *const *const u8;

#[repr(C)]
struct FolderTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    parse: unsafe extern "system" fn(Object, Object, Object, *const u16, *mut u32, *mut *mut u8, *mut u32) -> i32,
    contents: unsafe extern "system" fn(Object, Object, u32, *mut Object) -> i32,
    bind: unsafe extern "system" fn(Object, *const u8, Object, *const Guid, *mut Object) -> i32,
    storage: unsafe extern "system" fn(Object, *const u8, Object, *const Guid, *mut Object) -> i32,
    compare: unsafe extern "system" fn(Object, isize, *const u8, *const u8) -> i32,
    view: unsafe extern "system" fn(Object, Object, *const Guid, *mut Object) -> i32,
    attributes: unsafe extern "system" fn(Object, u32, Lists, *mut u32) -> i32,
    interface: unsafe extern "system" fn(Object, Object, u32, Lists, *const Guid, *mut u32, *mut Object) -> i32,
    name: unsafe extern "system" fn(Object, *const u8, u32, *mut Text) -> i32,
    rename: unsafe extern "system" fn(Object, Object, *const u8, *const u16, u32, *mut *mut u8) -> i32,
}

static FOLDER: FolderTable = FolderTable {
    query: folder_query,
    add_ref: folder_add_ref,
    release: folder_release,
    parse: folder_parse,
    contents: folder_contents,
    bind: folder_bind,
    storage: folder_storage,
    compare: folder_compare,
    view: folder_view,
    attributes: folder_attributes,
    interface: folder_interface,
    name: folder_name,
    rename: folder_rename,
};

/// STRRET, in the form that is a pointer: the form's number, then the
/// pointer. The structure has room for 260 characters behind them.
#[repr(C)]
struct Text {
    form: u32,
    wide: *mut u16,
}

// The table is never written and the count is atomic.
unsafe impl Sync for Folder {}

/// The desktop's folder is one object that is always there, so what
/// counts its users has nothing to do.
static DESKTOP: Folder = Folder { table: &FOLDER, count: AtomicU32::new(1), place: Place::DESKTOP };

fn desktop() -> Object {
    &raw const DESKTOP as Object
}

fn new_folder(place: Place) -> Object {
    if place.is_desktop() {
        return desktop();
    }
    Box::into_raw(Box::new(Folder { table: &FOLDER, count: AtomicU32::new(1), place })) as Object
}

unsafe fn folder<'a>(object: Object) -> &'a Folder {
    unsafe { &*(object as *const Folder) }
}

unsafe extern "system" fn folder_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_ISHELLFOLDER]) }
}

unsafe extern "system" fn folder_add_ref(this: Object) -> u32 {
    if this == desktop() {
        return 2;
    }
    unsafe { folder(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn folder_release(this: Object) -> u32 {
    if this == desktop() {
        return 1;
    }
    let left = unsafe { folder(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this as *mut Folder) });
    }
    left
}

/// A name as an item list: a full path on the desktop, a path from here
/// in any other folder.
unsafe extern "system" fn folder_parse(
    this: Object, _window: Object, _context: Object, name: *const u16, eaten: *mut u32, out: *mut *mut u8,
    asked: *mut u32,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if !eaten.is_null() {
            put(eaten, 0);
        }
        let from = &folder(this).place;
        let text = wide(name);
        if text.is_empty() {
            return E_INVALIDARG;
        }
        let place = match if from.is_desktop() { Place::parse(text) } else { from.down(text) } {
            Ok(place) => place,
            Err(why) => return why,
        };
        let records = list_given_away(&list(&place, from.parts.len()));
        if records.is_null() {
            return E_OUTOFMEMORY;
        }
        if !asked.is_null() {
            put(asked, attributes(&place, asked.read_unaligned()));
        }
        put(out, records);
    }
    S_OK
}

/// What is in the folder, as it is now. SHCONTF: folders, files, and
/// whether the hidden ones come too - those the system hides for itself
/// only if asked for by their own flag.
unsafe extern "system" fn folder_contents(this: Object, _window: Object, wanted: u32, out: *mut Object) -> i32 {
    const FOLDERS: u32 = 0x20;
    const FILES: u32 = 0x40;
    const WITH_HIDDEN: u32 = 0x80;
    const WITH_SYSTEM: u32 = 0x1_0000;
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut lists = Vec::new();
    let place = &unsafe { folder(this) }.place;
    for e in place.entries() {
        let is_folder = e.attributes & places::DIRECTORY != 0;
        let hidden = e.attributes & places::HIDDEN != 0;
        let system = hidden && e.attributes & places::SYSTEM != 0;
        if wanted & if is_folder { FOLDERS } else { FILES } != 0
            && (!hidden || wanted & WITH_HIDDEN != 0)
            && (!system || wanted & WITH_SYSTEM != 0)
        {
            lists.push(record(&e.name, is_folder));
        }
    }
    unsafe { put(out, new_contents(lists, 0)) };
    S_OK
}

unsafe extern "system" fn folder_bind(
    this: Object, which: *const u8, _context: Object, iid: *const Guid, out: *mut Object,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        let place = match below(&folder(this).place, which) {
            Ok(place) if place.parts.len() == folder(this).place.parts.len() => return E_INVALIDARG,
            Ok(place) => place,
            Err(why) => return why,
        };
        if !place.is_folder() {
            return E_FAIL;
        }
        match handed(new_folder(place), iid, out) {
            // Asked of a folder here, this is about what it can be bound
            // to and not about an object that is already there.
            E_NOINTERFACE => E_NOTIMPL,
            other => other,
        }
    }
}

unsafe fn nothing(out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, core::ptr::null_mut()) };
    E_NOTIMPL
}

unsafe extern "system" fn folder_storage(
    _this: Object, _which: *const u8, _context: Object, _iid: *const Guid, out: *mut Object,
) -> i32 {
    unsafe { nothing(out) }
}

unsafe extern "system" fn folder_view(_this: Object, _window: Object, _iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { nothing(out) }
}

unsafe extern "system" fn folder_interface(
    _this: Object, _window: Object, _count: u32, _which: Lists, _iid: *const Guid, _reserved: *mut u32,
    out: *mut Object,
) -> i32 {
    unsafe { nothing(out) }
}

unsafe extern "system" fn folder_rename(
    _this: Object, _window: Object, _which: *const u8, _name: *const u16, _form: u32, out: *mut *mut u8,
) -> i32 {
    if !out.is_null() {
        unsafe { put(out, core::ptr::null_mut()) };
    }
    E_NOTIMPL
}

/// Less, equal or greater, as a signed number in the low half of a
/// success.
unsafe extern "system" fn folder_compare(this: Object, _by: isize, a: *const u8, b: *const u8) -> i32 {
    let from = &unsafe { folder(this) }.place;
    match unsafe { (below(from, a), below(from, b)) } {
        (Ok(a), Ok(b)) => (a.order(&b) as i32 as u16) as i32,
        (Err(why), _) | (_, Err(why)) => why,
    }
}

/// The attributes all of the places have, of those asked for. With no
/// places it is about the folder itself.
unsafe extern "system" fn folder_attributes(this: Object, count: u32, which: Lists, asked: *mut u32) -> i32 {
    if asked.is_null() || (count != 0 && which.is_null()) {
        return E_INVALIDARG;
    }
    unsafe {
        let from = &folder(this).place;
        let mut has = asked.read_unaligned();
        if count == 0 {
            has = attributes(from, has);
        }
        for i in 0..count as usize {
            let mut place = match below(from, which.add(i).read_unaligned()) {
                Ok(place) => place,
                Err(why) => return why,
            };
            match place.attributes_now() {
                Some(now) => place.attributes = now,
                None => return NOT_FOUND,
            }
            has = attributes(&place, has);
        }
        put(asked, has);
    }
    S_OK
}

/// SHGDNF: the whole path when it is to be parsed and is not said to be
/// relative to the folder, and the name otherwise.
unsafe extern "system" fn folder_name(this: Object, which: *const u8, form: u32, out: *mut Text) -> i32 {
    const IN_FOLDER: u32 = 0x1;
    const FOR_PARSING: u32 = 0x8000;
    const STRRET_WSTR: u32 = 0;
    if out.is_null() {
        return E_INVALIDARG;
    }
    let place = match unsafe { below(&folder(this).place, which) } {
        Ok(place) => place,
        Err(why) => return why,
    };
    let whole = form & FOR_PARSING != 0 && form & IN_FOLDER == 0 && !place.is_desktop();
    let text = given_away(&if whole { place.path() } else { place.name() });
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe { put(out, Text { form: STRRET_WSTR, wide: text }) };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetDesktopFolder(out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { put(out, desktop()) };
    S_OK
}

// ---- IEnumIDList ---------------------------------------------------------

/// A folder's contents, one record each, and how far they were read.
#[repr(C)]
struct Contents {
    table: *const ContentsTable,
    count: AtomicU32,
    at: AtomicUsize,
    lists: Vec<Vec<u8>>,
}

#[repr(C)]
struct ContentsTable {
    query: unsafe extern "system" fn(Object, *const Guid, *mut Object) -> i32,
    add_ref: unsafe extern "system" fn(Object) -> u32,
    release: unsafe extern "system" fn(Object) -> u32,
    next: unsafe extern "system" fn(Object, u32, *mut *mut u8, *mut u32) -> i32,
    skip: unsafe extern "system" fn(Object, u32) -> i32,
    reset: unsafe extern "system" fn(Object) -> i32,
    copy: unsafe extern "system" fn(Object, *mut Object) -> i32,
}

static CONTENTS: ContentsTable = ContentsTable {
    query: contents_query,
    add_ref: contents_add_ref,
    release: contents_release,
    next: contents_next,
    skip: contents_skip,
    reset: contents_reset,
    copy: contents_copy,
};

fn new_contents(lists: Vec<Vec<u8>>, at: usize) -> Object {
    Box::into_raw(Box::new(Contents {
        table: &CONTENTS,
        count: AtomicU32::new(1),
        at: AtomicUsize::new(at),
        lists,
    })) as Object
}

unsafe fn contents<'a>(object: Object) -> &'a Contents {
    unsafe { &*(object as *const Contents) }
}

unsafe extern "system" fn contents_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe { answer(this, iid, out, &[IID_IUNKNOWN, IID_IENUMIDLIST]) }
}

unsafe extern "system" fn contents_add_ref(this: Object) -> u32 {
    unsafe { contents(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn contents_release(this: Object) -> u32 {
    let left = unsafe { contents(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this as *mut Contents) });
    }
    left
}

impl Contents {
    /// Takes up to `wanted` places, and says where they begin.
    fn take(&self, wanted: usize) -> (usize, usize) {
        let end = |at: usize| at.saturating_add(wanted).min(self.lists.len());
        let from = self.at.try_update(AcqRel, Acquire, |at| Some(end(at))).unwrap_or(0);
        (from, end(from))
    }
}

/// S_OK if there were as many as asked for, and S_FALSE with what there
/// was if not.
unsafe extern "system" fn contents_next(this: Object, wanted: u32, out: *mut *mut u8, got: *mut u32) -> i32 {
    if out.is_null() || (got.is_null() && wanted != 1) {
        return E_INVALIDARG;
    }
    unsafe {
        let all = contents(this);
        let (from, to) = all.take(wanted as usize);
        for i in 0..to - from {
            let copy = list_given_away(&all.lists[from + i]);
            if copy.is_null() {
                for j in 0..i {
                    CoTaskMemFree(out.add(j).read_unaligned() as Object);
                }
                return E_OUTOFMEMORY;
            }
            put(out.add(i), copy);
        }
        // One asked for alone is null when there is none, so that a loop
        // that looks at the list and not at the count ends too.
        if from == to && wanted != 0 {
            put(out, core::ptr::null_mut());
        }
        if !got.is_null() {
            put(got, (to - from) as u32);
        }
        if to - from == wanted as usize { S_OK } else { S_FALSE }
    }
}

unsafe extern "system" fn contents_skip(this: Object, wanted: u32) -> i32 {
    let (from, to) = unsafe { contents(this) }.take(wanted as usize);
    if to - from == wanted as usize { S_OK } else { S_FALSE }
}

unsafe extern "system" fn contents_reset(this: Object) -> i32 {
    unsafe { contents(this) }.at.store(0, Release);
    S_OK
}

unsafe extern "system" fn contents_copy(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let all = contents(this);
        put(out, new_contents(all.lists.clone(), all.at.load(Acquire)));
    }
    S_OK
}
