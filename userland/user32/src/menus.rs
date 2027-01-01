//! Menus: remembered, and shown nowhere.
//!
//! This window system has no menu bar and no popup layer, so a menu here
//! is what a program builds and reads back - items with a kind, a state,
//! a number, text, a submenu and the rest of MENUITEMINFO, and the menu's
//! own MENUINFO - and `TrackPopupMenu` returns nothing chosen, because
//! nothing was shown for anybody to choose from. What each call answers
//! is Windows 11's, from apitest's menus.rs run there.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::null_mut;

use crate::{fail, Handle, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

const ERROR_INVALID_MENU_HANDLE: u32 = 1401;
const ERROR_MENU_ITEM_NOT_FOUND: u32 = 1456;

const MENU_MARK: usize = 0x1500_0000;

// What a MENUITEMINFO's mask names.
const MIIM_STATE: u32 = 0x001;
const MIIM_ID: u32 = 0x002;
const MIIM_SUBMENU: u32 = 0x004;
const MIIM_CHECKMARKS: u32 = 0x008;
const MIIM_TYPE: u32 = 0x010;
const MIIM_DATA: u32 = 0x020;
const MIIM_STRING: u32 = 0x040;
const MIIM_BITMAP: u32 = 0x080;
const MIIM_FTYPE: u32 = 0x100;

// The old calls' flags: where an item is named by its place, and the
// ones that are an item's kind or its state.
const MF_BYPOSITION: u32 = 0x400;
const MF_POPUP: u32 = 0x010;
const MF_SEPARATOR: u32 = 0x800;
const MF_GRAYED: u32 = 0x001;
const MF_DISABLED: u32 = 0x002;
const MF_CHECKED: u32 = 0x008;
const KINDS: u32 = 0x004 | 0x020 | 0x040 | 0x100 | 0x200 | 0x800 | 0x2000 | 0x4000;
const STATES: u32 = MF_GRAYED | MF_DISABLED | MF_CHECKED | 0x080;
/// Kinds whose type data is not text: a bitmap, drawn by its owner, a
/// separator.
const NOT_TEXT: u32 = 0x004 | 0x100 | 0x800;
const MFS_DEFAULT: u32 = 0x1000;

const MIM_MAXHEIGHT: u32 = 0x01;
const MIM_BACKGROUND: u32 = 0x02;
const MIM_HELPID: u32 = 0x04;
const MIM_MENUDATA: u32 = 0x08;
const MIM_STYLE: u32 = 0x10;
const MIM_APPLYTOSUBMENUS: u32 = 0x8000_0000;

/// MENUITEMINFOW, eighty bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ItemInfo {
    size: u32,
    mask: u32,
    kind: u32,
    state: u32,
    id: u32,
    sub: Handle,
    checked: Handle,
    unchecked: Handle,
    data: usize,
    text: *mut u16,
    length: u32,
    bitmap: Handle,
}

/// MENUINFO, forty bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MenuInfo {
    size: u32,
    mask: u32,
    style: u32,
    most: u32,
    back: Handle,
    help: u32,
    data: usize,
}

#[derive(Default)]
struct Item {
    kind: u32,
    state: u32,
    id: u32,
    sub: usize,
    checked: usize,
    unchecked: usize,
    data: usize,
    /// The text, or for a kind that is not text the type data as it was
    /// given.
    text: Vec<u16>,
    type_data: usize,
    bitmap: usize,
}

#[derive(Default)]
struct Menu {
    items: Vec<Item>,
    style: u32,
    most: u32,
    back: usize,
    help: u32,
    data: usize,
}

struct Menus {
    lock: UnsafeCell<usize>,
    all: UnsafeCell<Vec<Option<Menu>>>,
}

// Only reached with the lock held.
unsafe impl Sync for Menus {}

static MENUS: Menus = Menus { lock: UnsafeCell::new(0), all: UnsafeCell::new(Vec::new()) };

fn with<R>(f: impl FnOnce(&mut Vec<Option<Menu>>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(MENUS.lock.get());
        let r = f(&mut *MENUS.all.get());
        ReleaseSRWLockExclusive(MENUS.lock.get());
        r
    }
}

fn slot(menu: usize) -> Option<usize> {
    (menu & 0xFF00_0000 == MENU_MARK).then_some(menu & 0xFF_FFFF)
}

fn there(all: &[Option<Menu>], menu: usize) -> Option<usize> {
    slot(menu).filter(|&i| matches!(all.get(i), Some(Some(_))))
}

/// The menu and place of an item: by its place in this menu, or by its
/// number in this menu or, failing that, in the menus under it.
fn find(all: &[Option<Menu>], menu: usize, item: u32, by_place: bool) -> Option<(usize, usize)> {
    let i = there(all, menu)?;
    let items = &all[i].as_ref()?.items;
    if by_place {
        return ((item as usize) < items.len()).then_some((i, item as usize));
    }
    if let Some(place) = items.iter().position(|it| it.id == item) {
        return Some((i, place));
    }
    items.iter().filter(|it| it.sub != 0).find_map(|it| find(all, it.sub, item, false))
}

fn new_menu() -> Handle {
    with(|all| {
        let free = all.iter().position(Option::is_none).unwrap_or_else(|| {
            all.push(None);
            all.len() - 1
        });
        all[free] = Some(Menu::default());
        (MENU_MARK | free) as Handle
    })
}

fn destroy(all: &mut [Option<Menu>], menu: usize) -> bool {
    let Some(i) = there(all, menu) else { return false };
    let gone = all[i].take();
    for item in gone.iter().flat_map(|m| &m.items).filter(|it| it.sub != 0) {
        destroy(all, item.sub);
    }
    true
}

/// A string as a vector, without its end. Volatile, or the loop is made
/// a call to `wcslen`.
unsafe fn wide(text: *const u16) -> Vec<u16> {
    let mut n = 0;
    if !text.is_null() {
        while unsafe { text.add(n).read_volatile() } != 0 {
            n += 1;
        }
    }
    (0..n).map(|i| unsafe { text.add(i).read() }).collect()
}

fn refused(code: u32) -> i32 {
    fail(code);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMenu() -> Handle {
    new_menu()
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreatePopupMenu() -> Handle {
    new_menu()
}

/// The menu, and every menu under it.
#[unsafe(no_mangle)]
pub extern "win64" fn DestroyMenu(menu: Handle) -> i32 {
    if with(|all| destroy(all, menu as usize)) { 1 } else { refused(ERROR_INVALID_MENU_HANDLE) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsMenu(menu: Handle) -> i32 {
    with(|all| there(all, menu as usize).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetMenuItemCount(menu: Handle) -> i32 {
    match with(|all| there(all, menu as usize).and_then(|i| all[i].as_ref()).map(|m| m.items.len())) {
        Some(n) => n as i32,
        None => {
            fail(ERROR_INVALID_MENU_HANDLE);
            -1
        }
    }
}

/// An item's kind and state together, as the old flags: and for an item
/// that opens a menu, how many items that menu has in the next byte up.
/// -1 for an item that is not there - which is no error - and for a
/// handle that is no menu, which is. An item that opens a menu has no
/// number to be found by.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMenuState(menu: Handle, item: u32, flags: u32) -> u32 {
    with(|all| {
        if there(all, menu as usize).is_none() {
            fail(ERROR_INVALID_MENU_HANDLE);
            return u32::MAX;
        }
        let by_place = flags & MF_BYPOSITION != 0;
        let Some((at, place)) = find(all, menu as usize, item, by_place) else { return u32::MAX };
        let Some(it) = all[at].as_ref().and_then(|m| m.items.get(place)) else { return u32::MAX };
        if it.sub != 0 {
            if !by_place {
                return u32::MAX;
            }
            let under = there(all, it.sub).and_then(|i| all[i].as_ref()).map_or(0, |m| m.items.len() as u32);
            return (it.kind | it.state | MF_POPUP) & 0xFF | under << 8;
        }
        it.kind | it.state
    })
}

/// The number of the item at a place: -1 for one that opens a menu, and
/// for a place past the end, which is an error as well.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMenuItemID(menu: Handle, place: i32) -> u32 {
    with(|all| {
        let Some(i) = there(all, menu as usize) else {
            fail(ERROR_INVALID_MENU_HANDLE);
            return u32::MAX;
        };
        match all[i].as_ref().and_then(|m| usize::try_from(place).ok().and_then(|p| m.items.get(p))) {
            Some(it) if it.sub != 0 => u32::MAX,
            Some(it) => it.id,
            None => {
                fail(ERROR_INVALID_PARAMETER);
                u32::MAX
            }
        }
    })
}

// ---- items, by MENUITEMINFO ---------------------------------------------------

/// The record, if it is one: its size, and not the old way of naming
/// the kind together with the new.
unsafe fn record(info: *const ItemInfo) -> Option<ItemInfo> {
    if info.is_null() {
        return None;
    }
    let info = unsafe { info.read_unaligned() };
    let mixed = info.mask & MIIM_TYPE != 0 && info.mask & (MIIM_STRING | MIIM_BITMAP | MIIM_FTYPE) != 0;
    (info.size as usize == core::mem::size_of::<ItemInfo>() && !mixed).then_some(info)
}

/// What a record's mask names, put into an item.
unsafe fn put(item: &mut Item, info: &ItemInfo) {
    let mask = info.mask;
    if mask & MIIM_STATE != 0 {
        item.state = info.state;
    }
    if mask & MIIM_ID != 0 {
        item.id = info.id;
    }
    if mask & MIIM_SUBMENU != 0 {
        item.sub = info.sub as usize;
    }
    if mask & MIIM_CHECKMARKS != 0 {
        (item.checked, item.unchecked) = (info.checked as usize, info.unchecked as usize);
    }
    if mask & MIIM_DATA != 0 {
        item.data = info.data;
    }
    if mask & MIIM_BITMAP != 0 {
        item.bitmap = info.bitmap as usize;
    }
    if mask & (MIIM_FTYPE | MIIM_TYPE) != 0 {
        item.kind = info.kind & KINDS;
    }
    if mask & MIIM_STRING != 0 || (mask & MIIM_TYPE != 0 && info.kind & NOT_TEXT == 0) {
        item.text = unsafe { wide(info.text) };
        item.type_data = 0;
    } else if mask & MIIM_TYPE != 0 {
        item.text = Vec::new();
        item.type_data = info.text as usize;
    }
}

/// A new item, before the one named - or last, when there is none such.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InsertMenuItemW(menu: Handle, item: u32, by_place: i32, info: *const ItemInfo) -> i32 {
    let Some(info) = (unsafe { record(info) }) else { return refused(ERROR_INVALID_PARAMETER) };
    let mut new = Item::default();
    unsafe { put(&mut new, &info) };
    let done = with(|all| {
        let top = there(all, menu as usize)?;
        let (at, place) = find(all, menu as usize, item, by_place != 0).unwrap_or((top, usize::MAX));
        let items = &mut all[at].as_mut()?.items;
        let place = place.min(items.len());
        items.insert(place, new);
        Some(())
    });
    if done.is_some() { 1 } else { refused(ERROR_INVALID_MENU_HANDLE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetMenuItemInfoW(menu: Handle, item: u32, by_place: i32, info: *const ItemInfo) -> i32 {
    let Some(info) = (unsafe { record(info) }) else { return refused(ERROR_INVALID_PARAMETER) };
    let done = with(|all| {
        there(all, menu as usize).ok_or(ERROR_INVALID_MENU_HANDLE)?;
        let (at, place) = find(all, menu as usize, item, by_place != 0).ok_or(ERROR_MENU_ITEM_NOT_FOUND)?;
        let found = all[at].as_mut().and_then(|m| m.items.get_mut(place)).ok_or(ERROR_MENU_ITEM_NOT_FOUND)?;
        unsafe { put(found, &info) };
        Ok(())
    });
    match done {
        Ok(()) => 1,
        Err(code) => refused(code),
    }
}

/// What the record's mask names. Text goes where the record says, as
/// much as there is room for with its end, and the record's length is
/// then what was given; with nowhere to put it, how long it is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMenuItemInfoW(menu: Handle, item: u32, by_place: i32, info: *mut ItemInfo) -> i32 {
    let Some(mut out) = (unsafe { record(info) }) else { return refused(ERROR_INVALID_PARAMETER) };
    let mask = out.mask;
    let done = with(|all| {
        // Windows says "parameter", not "menu", of a handle that is none.
        there(all, menu as usize).ok_or(ERROR_INVALID_PARAMETER)?;
        let (at, place) = find(all, menu as usize, item, by_place != 0).ok_or(ERROR_MENU_ITEM_NOT_FOUND)?;
        let found = all[at].as_ref().and_then(|m| m.items.get(place)).ok_or(ERROR_MENU_ITEM_NOT_FOUND)?;
        if mask & MIIM_STATE != 0 {
            out.state = found.state;
        }
        if mask & MIIM_ID != 0 {
            out.id = found.id;
        }
        if mask & MIIM_SUBMENU != 0 {
            out.sub = found.sub as Handle;
        }
        if mask & MIIM_CHECKMARKS != 0 {
            (out.checked, out.unchecked) = (found.checked as Handle, found.unchecked as Handle);
        }
        if mask & MIIM_DATA != 0 {
            out.data = found.data;
        }
        if mask & MIIM_BITMAP != 0 {
            out.bitmap = found.bitmap as Handle;
        }
        if mask & (MIIM_FTYPE | MIIM_TYPE) != 0 {
            out.kind = found.kind;
        }
        if mask & MIIM_STRING != 0 || (mask & MIIM_TYPE != 0 && found.kind & NOT_TEXT == 0) {
            if out.text.is_null() || out.length == 0 {
                out.length = found.text.len() as u32;
            } else {
                let n = found.text.len().min(out.length as usize - 1);
                unsafe {
                    core::ptr::copy_nonoverlapping(found.text.as_ptr(), out.text, n);
                    out.text.add(n).write(0);
                }
                out.length = n as u32;
            }
        } else if mask & MIIM_TYPE != 0 {
            out.text = found.type_data as *mut u16;
            out.length = 0;
        }
        Ok(())
    });
    match done {
        Ok(()) => {
            unsafe { info.write_unaligned(out) };
            1
        }
        Err(code) => refused(code),
    }
}

/// Marks one item as the menu's default and no other; none with -1. An
/// item that is not there changes nothing, and Windows sets no error.
#[unsafe(no_mangle)]
pub extern "win64" fn SetMenuDefaultItem(menu: Handle, item: u32, by_place: u32) -> i32 {
    let done = with(|all| {
        let top = there(all, menu as usize).ok_or(ERROR_INVALID_MENU_HANDLE)?;
        let place = match item {
            u32::MAX => None,
            _ => Some(find(all, menu as usize, item, by_place != 0).filter(|(at, _)| *at == top).ok_or(0u32)?.1),
        };
        for (i, it) in all[top].as_mut().map(|m| &mut m.items).into_iter().flatten().enumerate() {
            it.state = it.state & !MFS_DEFAULT | if Some(i) == place { MFS_DEFAULT } else { 0 };
        }
        Ok(())
    });
    match done {
        Ok(()) => 1,
        Err(0) => 0,
        Err(code) => refused(code),
    }
}

// ---- the menu's own record ------------------------------------------------------

unsafe fn menu_record(info: *const MenuInfo) -> Option<MenuInfo> {
    if info.is_null() {
        return None;
    }
    let info = unsafe { info.read_unaligned() };
    (info.size as usize == core::mem::size_of::<MenuInfo>()).then_some(info)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMenuInfo(menu: Handle, info: *mut MenuInfo) -> i32 {
    let Some(mut out) = (unsafe { menu_record(info) }) else { return refused(ERROR_INVALID_PARAMETER) };
    let found = with(|all| {
        let m = there(all, menu as usize).and_then(|i| all[i].as_ref())?;
        if out.mask & MIM_STYLE != 0 {
            out.style = m.style;
        }
        if out.mask & MIM_MAXHEIGHT != 0 {
            out.most = m.most;
        }
        if out.mask & MIM_BACKGROUND != 0 {
            out.back = m.back as Handle;
        }
        if out.mask & MIM_HELPID != 0 {
            out.help = m.help;
        }
        if out.mask & MIM_MENUDATA != 0 {
            out.data = m.data;
        }
        Some(())
    });
    if found.is_none() {
        return refused(ERROR_INVALID_MENU_HANDLE);
    }
    unsafe { info.write_unaligned(out) };
    1
}

fn set_info(all: &mut [Option<Menu>], menu: usize, info: &MenuInfo) -> bool {
    let Some(i) = there(all, menu) else { return false };
    let Some(m) = all[i].as_mut() else { return false };
    if info.mask & MIM_STYLE != 0 {
        m.style = info.style;
    }
    if info.mask & MIM_MAXHEIGHT != 0 {
        m.most = info.most;
    }
    if info.mask & MIM_BACKGROUND != 0 {
        m.back = info.back as usize;
    }
    if info.mask & MIM_HELPID != 0 {
        m.help = info.help;
    }
    if info.mask & MIM_MENUDATA != 0 {
        m.data = info.data;
    }
    if info.mask & MIM_APPLYTOSUBMENUS != 0 {
        let under: Vec<usize> = m.items.iter().map(|it| it.sub).filter(|&s| s != 0).collect();
        for sub in under {
            set_info(all, sub, info);
        }
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetMenuInfo(menu: Handle, info: *const MenuInfo) -> i32 {
    let Some(info) = (unsafe { menu_record(info) }) else { return refused(ERROR_INVALID_PARAMETER) };
    if with(|all| set_info(all, menu as usize, &info)) { 1 } else { refused(ERROR_INVALID_MENU_HANDLE) }
}

// ---- the older calls, by flags ---------------------------------------------------

/// An item as the old calls describe one: flags that are its kind and
/// its state, a number - or with MF_POPUP the menu under it, whose
/// handle's low half is then its number too - and text.
unsafe fn insert(menu: Handle, before: u32, by_place: bool, flags: u32, id: usize, text: Vec<u16>, data: usize) -> i32 {
    let mut new = Item { kind: flags & KINDS, state: flags & STATES, id: id as u32, ..Item::default() };
    if flags & MF_POPUP != 0 {
        new.sub = id;
    }
    if flags & MF_SEPARATOR != 0 {
        new.state |= MF_GRAYED | MF_DISABLED;
    }
    if flags & NOT_TEXT == 0 {
        new.text = text;
    } else {
        new.type_data = data;
    }
    let done = with(|all| {
        let top = there(all, menu as usize)?;
        let (at, place) = find(all, menu as usize, before, by_place).unwrap_or((top, usize::MAX));
        let items = &mut all[at].as_mut()?.items;
        let place = place.min(items.len());
        items.insert(place, new);
        Some(())
    });
    if done.is_some() { 1 } else { refused(ERROR_INVALID_MENU_HANDLE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> i32 {
    let words = if flags & NOT_TEXT == 0 { unsafe { wide(text) } } else { Vec::new() };
    unsafe { insert(menu, u32::MAX, true, flags, id, words, text as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AppendMenuA(menu: Handle, flags: u32, id: usize, text: *const u8) -> i32 {
    unsafe { InsertMenuA(menu, u32::MAX, flags | MF_BYPOSITION, id, text) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InsertMenuW(menu: Handle, before: u32, flags: u32, id: usize, text: *const u16) -> i32 {
    let words = if flags & NOT_TEXT == 0 { unsafe { wide(text) } } else { Vec::new() };
    unsafe { insert(menu, before, flags & MF_BYPOSITION != 0, flags, id, words, text as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InsertMenuA(menu: Handle, before: u32, flags: u32, id: usize, text: *const u8) -> i32 {
    let words = if flags & NOT_TEXT == 0 && !text.is_null() { unsafe { crate::wm::widened(text) } } else { Vec::new() };
    unsafe { insert(menu, before, flags & MF_BYPOSITION != 0, flags, id, words, text as usize) }
}

/// Takes an item out, and the menu under it with it. One that is not
/// there is FALSE, with no error.
#[unsafe(no_mangle)]
pub extern "win64" fn DeleteMenu(menu: Handle, item: u32, flags: u32) -> i32 {
    with(|all| {
        let Some((at, place)) = find(all, menu as usize, item, flags & MF_BYPOSITION != 0) else { return 0 };
        let Some(gone) = all[at].as_mut().map(|m| m.items.remove(place)) else { return 0 };
        if gone.sub != 0 {
            destroy(all, gone.sub);
        }
        1
    })
}

/// Changes the bits of an item's state that `mask` names: what they
/// were, or -1 for an item that is not there.
fn restate(menu: Handle, item: u32, flags: u32, mask: u32) -> u32 {
    with(|all| {
        let Some((at, place)) = find(all, menu as usize, item, flags & MF_BYPOSITION != 0) else { return u32::MAX };
        let Some(it) = all[at].as_mut().and_then(|m| m.items.get_mut(place)) else { return u32::MAX };
        let was = it.state & mask;
        it.state = it.state & !mask | flags & mask;
        was
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn CheckMenuItem(menu: Handle, item: u32, check: u32) -> u32 {
    restate(menu, item, check, MF_CHECKED)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EnableMenuItem(menu: Handle, item: u32, enable: u32) -> i32 {
    restate(menu, item, enable, MF_GRAYED | MF_DISABLED) as i32
}

/// A window's system menu drops from its title bar, and no window here
/// has one: every window's is the same menu of nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemMenu(window: Handle, _revert: i32) -> Handle {
    static SYSTEM: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    use core::sync::atomic::Ordering::SeqCst;
    if crate::wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    let kept = SYSTEM.load(SeqCst);
    if with(|all| there(all, kept).is_some()) {
        return kept as Handle;
    }
    let made = new_menu();
    SYSTEM.store(made as usize, SeqCst);
    made
}

/// Nothing was shown, so nothing was chosen.
#[unsafe(no_mangle)]
pub extern "win64" fn TrackPopupMenu(
    _menu: Handle, _flags: u32, _x: i32, _y: i32, _reserved: i32, _window: Handle, _rect: *const i32,
) -> i32 {
    0
}
