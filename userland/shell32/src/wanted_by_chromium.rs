//! What Chromium's browser asks of the shell beyond the rest.
//!
//! - **Item lists by the older calls** (`ILCreateFromPathW`,
//!   `SHParseDisplayName`, `SHGetPathFromIDListW`,
//!   `SHGetSpecialFolderLocation`, `ILFree`) are real, on the places
//!   there are (`places`, `items`).
//! - **A window's properties** (`SHGetPropertyStoreForWindow`) are a
//!   store kept for the window, which gives back what was put in it.
//!   Windows' taskbar reads them to group and name windows; nothing
//!   here does.
//! - **The program's name for itself** to the taskbar
//!   (`SetCurrentProcessExplicitAppUserModelID`) is kept, and given back.
//! - **The desktop's furniture is not there**: no notification area,
//!   no taskbar, no file manager to open a folder in, no dialog to
//!   choose a program with, no icons for files, no record of which
//!   program opens what. Each call says so the way Windows does when
//!   its shell is not running or has nothing for the question.

use crate::com::{self, Guid, E_INVALIDARG, E_OUTOFMEMORY, S_OK};
use crate::items;
use crate::places::{wide, Place};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapReAlloc(heap: *mut c_void, flags: u32, at: *mut c_void, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
    fn HeapSize(heap: *mut c_void, flags: u32, at: *const c_void) -> usize;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
    fn CoTaskMemFree(at: *mut c_void);
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn IsWindow(window: *mut c_void) -> i32;
}

#[link(name = "propsys", kind = "raw-dylib")]
unsafe extern "system" {
    fn PSCreateMemoryPropertyStore(iid: *const Guid, out: *mut *mut c_void) -> i32;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CheckTokenMembership(token: *mut c_void, sid: *const u8, member: *mut i32) -> i32;
}

const E_FAIL: i32 = 0x8000_4005u32 as i32;
const REGDB_E_CLASSNOTREG: i32 = 0x8004_0154u32 as i32;
/// ERROR_NO_ASSOCIATION and ERROR_NOT_SUPPORTED, as results.
const NO_ASSOCIATION: i32 = 0x8007_0483u32 as i32;
const NOT_SUPPORTED: i32 = 0x8007_0032u32 as i32;

const MAX_PATH: usize = 260;

/// A lock with what it is for inside.
struct Kept<T> {
    lock: UnsafeCell<usize>,
    inside: UnsafeCell<T>,
}

// Only reached with the lock held.
unsafe impl<T> Sync for Kept<T> {}

impl<T> Kept<T> {
    const fn new(inside: T) -> Kept<T> {
        Kept { lock: UnsafeCell::new(0), inside: UnsafeCell::new(inside) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        unsafe {
            AcquireSRWLockExclusive(self.lock.get());
            let r = f(&mut *self.inside.get());
            ReleaseSRWLockExclusive(self.lock.get());
            r
        }
    }
}

// ---- item lists, the older way --------------------------------------------------

/// The item list of a path, for the caller to free with `ILFree`; none
/// for a path that names nothing.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ILCreateFromPathW(path: *const u16) -> *mut u8 {
    if path.is_null() {
        return null_mut();
    }
    match Place::parse(unsafe { wide(path) }) {
        Ok(place) => items::whole_list(&place),
        Err(_) => null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ILFree(list: *mut u8) {
    unsafe { CoTaskMemFree(list as *mut c_void) };
}

/// A name as an item list, and those of the attributes asked after that
/// the place has.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHParseDisplayName(
    name: *const u16, _context: *mut c_void, list: *mut *mut u8, asked: u32, has: *mut u32,
) -> i32 {
    if list.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        list.write_unaligned(null_mut());
        if !has.is_null() {
            has.write_unaligned(0);
        }
        if name.is_null() {
            return E_INVALIDARG;
        }
        let place = match Place::parse(wide(name)) {
            Ok(place) => place,
            Err(why) => return why,
        };
        let made = items::whole_list(&place);
        if made.is_null() {
            return E_OUTOFMEMORY;
        }
        list.write_unaligned(made);
        if !has.is_null() {
            has.write_unaligned(items::attributes(&place, asked));
        }
    }
    S_OK
}

/// The path an item list names, into room for MAX_PATH. The desktop
/// itself is no folder on a disk, and has none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetPathFromIDListW(list: *const u8, path: *mut u16) -> i32 {
    if path.is_null() {
        return 0;
    }
    unsafe {
        path.write_unaligned(0);
        let Ok(place) = items::place_of(list) else { return 0 };
        let text = place.path();
        if place.is_desktop() || text.len() >= MAX_PATH {
            return 0;
        }
        core::ptr::copy_nonoverlapping(text.as_ptr(), path, text.len());
        path.add(text.len()).write_unaligned(0);
    }
    1
}

/// The item list of one of the folders the shell has numbers for. The
/// desktop's is the list of nothing.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetSpecialFolderLocation(window: *mut c_void, csidl: i32, list: *mut *mut u8) -> i32 {
    const CSIDL_DESKTOP: i32 = 0;
    if list.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        list.write_unaligned(null_mut());
        let made = if csidl == CSIDL_DESKTOP {
            items::whole_list(&Place::DESKTOP)
        } else {
            let mut path = [0u16; MAX_PATH];
            let found = crate::folders::SHGetFolderPathW(window, csidl, null_mut(), 0, path.as_mut_ptr());
            if found != S_OK {
                return found;
            }
            ILCreateFromPathW(path.as_ptr())
        };
        if made.is_null() {
            return E_FAIL;
        }
        list.write_unaligned(made);
    }
    S_OK
}

// ---- who, and what the program calls itself ---------------------------------------

/// Whether the user is one of the Administrators: what the token says
/// (advapi32), and it says yes - nothing here is kept from the one user.
#[unsafe(no_mangle)]
pub extern "win64" fn IsUserAnAdmin() -> i32 {
    // S-1-5-32-544.
    const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
    let mut member = 0;
    (unsafe { CheckTokenMembership(null_mut(), ADMINISTRATORS.as_ptr(), &mut member) } != 0 && member != 0) as i32
}

/// The name the program gave itself for the taskbar to group its
/// windows by. Kept for the asking; there is no taskbar to read it.
static CALLED: Kept<Vec<u16>> = Kept::new(Vec::new());

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetCurrentProcessExplicitAppUserModelID(name: *const u16) -> i32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let name = unsafe { wide(name) }.to_vec();
    CALLED.with(|called| *called = name);
    S_OK
}

/// The same back, for the caller to free; E_FAIL when none was given.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentProcessExplicitAppUserModelID(name: *mut *mut u16) -> i32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let called = CALLED.with(|called| called.clone());
    unsafe {
        name.write_unaligned(null_mut());
        if called.is_empty() {
            return E_FAIL;
        }
        let copy = CoTaskMemAlloc(called.len() * 2 + 2) as *mut u16;
        if copy.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(called.as_ptr(), copy, called.len());
        copy.add(called.len()).write_unaligned(0);
        name.write_unaligned(copy);
    }
    S_OK
}

// ---- a window's properties ---------------------------------------------------------

/// Each window's store, by the window. One is made the first time it is
/// asked for and kept while the window is there.
static STORES: Kept<Vec<(usize, usize)>> = Kept::new(Vec::new());

/// The properties of a window, which Windows' taskbar reads for the
/// window's group, its icon and how to start the program again. A store
/// of the window's own, in memory (propsys): what is put there is given
/// back, and nothing else reads it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetPropertyStoreForWindow(window: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(null_mut()) };
    if window.is_null() {
        return E_INVALIDARG;
    }
    let store = STORES.with(|stores| {
        // The stores of windows that have gone go with them: their
        // numbers come round again.
        stores.retain(|&(of, store)| {
            let there = unsafe { IsWindow(of as *mut c_void) } != 0;
            if !there {
                unsafe { com::release(store as *mut c_void) };
            }
            there
        });
        if let Some(&(_, store)) = stores.iter().find(|(of, _)| *of == window as usize) {
            return Ok((store, true));
        }
        let mut made = null_mut();
        let done = unsafe { PSCreateMemoryPropertyStore(&com::IID_IUNKNOWN, &mut made) };
        if done != S_OK {
            return Err(done);
        }
        // Kept only for a window there is, and then the reference it was
        // made with is the table's. One for what is no window is the
        // caller's alone.
        let kept = unsafe { IsWindow(window) } != 0;
        if kept {
            stores.push((window as usize, made as usize));
        }
        Ok((made as usize, kept))
    });
    match store {
        Ok((store, kept)) => unsafe {
            // The caller's reference is the one the query gives.
            let answer = com::query(store as *mut c_void, iid, out);
            if !kept {
                com::release(store as *mut c_void);
            }
            answer
        },
        Err(why) => why,
    }
}

// ---- the desktop's furniture ---------------------------------------------------------

/// Whether this is a moment to show the user a notification.
/// QUNS_ACCEPTS_NOTIFICATIONS: nothing is in the way - no full-screen
/// program, no presentation, no quiet hours.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHQueryUserNotificationState(state: *mut u32) -> i32 {
    const QUNS_ACCEPTS_NOTIFICATIONS: u32 = 5;
    if state.is_null() {
        return E_INVALIDARG;
    }
    unsafe { state.write_unaligned(QUNS_ACCEPTS_NOTIFICATIONS) };
    S_OK
}

/// An icon in the notification area, added, changed or taken away.
/// There is no such area: FALSE, as on Windows while its taskbar is not
/// running.
#[unsafe(no_mangle)]
pub extern "win64" fn Shell_NotifyIconW(_message: u32, _data: *const c_void) -> i32 {
    0
}

/// A message to the taskbar about bars docked to the screen's edges.
/// No taskbar, no such bars: nothing, which is each message's answer
/// for "no", "none" and "not there".
#[unsafe(no_mangle)]
pub extern "win64" fn SHAppBarMessage(_message: u32, _data: *mut c_void) -> usize {
    0
}

/// Tells whoever watches the shell's places that one has changed.
/// Nobody watches.
#[unsafe(no_mangle)]
pub extern "win64" fn SHChangeNotify(_event: i32, _flags: u32, _first: *const c_void, _second: *const c_void) {}

/// Asks to be sent a message when one of the shell's places changes,
/// and takes the asking back. Nothing watches the places, so nobody
/// could ever be told: no registration is made, which is the call's
/// answer when it fails, and so none given back is one.
#[unsafe(no_mangle)]
pub extern "win64" fn SHChangeNotifyRegister(
    _window: *mut c_void, _sources: i32, _events: i32, _message: u32, _count: i32, _entries: *const c_void,
) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SHChangeNotifyDeregister(_registration: u32) -> i32 {
    0
}

/// The record of which program opens what. Nobody has chosen any, and
/// no such record is kept: the class is not there.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHCreateAssociationRegistration(_iid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(null_mut()) };
    REGDB_E_CLASSNOTREG
}

/// A file's icon, its kind in words, its name for showing. There are no
/// icons and no kinds: nothing, which is the call's answer when it has
/// none.
#[unsafe(no_mangle)]
pub extern "win64" fn SHGetFileInfoW(_path: *const u16, _attributes: u32, _info: *mut c_void, _size: u32, _flags: u32) -> usize {
    0
}

/// Opens a folder's window with items picked out in it. There is no
/// file manager to open one in.
#[unsafe(no_mangle)]
pub extern "win64" fn SHOpenFolderAndSelectItems(_folder: *const u8, _count: u32, _items: *const *const u8, _flags: u32) -> i32 {
    NO_ASSOCIATION
}

/// Asks the user which program to open a file with. No window is put
/// up for it.
#[unsafe(no_mangle)]
pub extern "win64" fn SHOpenWithDialog(_window: *mut c_void, _about: *const c_void) -> i32 {
    NOT_SUPPORTED
}

// ---- the shell's allocator -----------------------------------------------------------

/// IMalloc over the memory COM hands across interfaces, which here is
/// the process heap (ole32 says why).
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

#[repr(C)]
struct Malloc {
    table: &'static MallocTable,
}

// One, never changed.
unsafe impl Sync for Malloc {}

const IID_IMALLOC: Guid = com::ole(0x0000_0002);

unsafe extern "system" fn malloc_query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return com::E_POINTER;
    }
    unsafe {
        let wanted = iid.read_unaligned();
        if wanted == com::IID_IUNKNOWN || wanted == IID_IMALLOC {
            out.write_unaligned(this);
            return S_OK;
        }
        out.write_unaligned(null_mut());
    }
    com::E_NOINTERFACE
}

/// There is one for the whole program, and it is never let go of.
unsafe extern "system" fn malloc_count(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn malloc_alloc(_: *mut c_void, bytes: usize) -> *mut c_void {
    unsafe { HeapAlloc(GetProcessHeap(), 0, bytes) }
}

unsafe extern "system" fn malloc_realloc(_: *mut c_void, at: *mut c_void, bytes: usize) -> *mut c_void {
    unsafe {
        if at.is_null() {
            return HeapAlloc(GetProcessHeap(), 0, bytes);
        }
        if bytes == 0 {
            HeapFree(GetProcessHeap(), 0, at);
            return null_mut();
        }
        HeapReAlloc(GetProcessHeap(), 0, at, bytes)
    }
}

unsafe extern "system" fn malloc_free(_: *mut c_void, at: *mut c_void) {
    if !at.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, at) };
    }
}

unsafe extern "system" fn malloc_size(_: *mut c_void, at: *mut c_void) -> usize {
    if at.is_null() { usize::MAX } else { unsafe { HeapSize(GetProcessHeap(), 0, at) } }
}

/// Whether a block is this allocator's: it cannot tell (-1).
unsafe extern "system" fn malloc_did_alloc(_: *mut c_void, _at: *mut c_void) -> i32 {
    -1
}

unsafe extern "system" fn malloc_minimize(_: *mut c_void) {}

static MALLOC_TABLE: MallocTable = MallocTable {
    query: malloc_query, add_ref: malloc_count, release: malloc_count, alloc: malloc_alloc, realloc: malloc_realloc,
    free: malloc_free, size: malloc_size, did_alloc: malloc_did_alloc, minimize: malloc_minimize,
};
static MALLOC: Malloc = Malloc { table: &MALLOC_TABLE };

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetMalloc(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(&raw const MALLOC as *mut c_void) };
    S_OK
}
