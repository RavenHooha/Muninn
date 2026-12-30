//! Menus as data: what a program puts in one it can read back. Nothing
//! here shows a menu. Every answer expected is the one Windows 11 gave
//! when this was run there.

use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ptr::{null, null_mut};

/// MENUITEMINFOW.
#[repr(C)]
#[derive(Clone, Copy)]
struct Item {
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

/// MENUINFO.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Info {
    size: u32,
    mask: u32,
    style: u32,
    most: u32,
    back: Handle,
    help: u32,
    data: usize,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateMenu() -> Handle;
    fn CreatePopupMenu() -> Handle;
    fn DestroyMenu(menu: Handle) -> i32;
    fn GetMenuItemCount(menu: Handle) -> i32;
    fn InsertMenuItemW(menu: Handle, item: u32, by_place: i32, info: *const Item) -> i32;
    fn GetMenuItemInfoW(menu: Handle, item: u32, by_place: i32, info: *mut Item) -> i32;
    fn SetMenuItemInfoW(menu: Handle, item: u32, by_place: i32, info: *const Item) -> i32;
    fn SetMenuDefaultItem(menu: Handle, item: u32, by_place: u32) -> i32;
    fn GetMenuInfo(menu: Handle, info: *mut Info) -> i32;
    fn SetMenuInfo(menu: Handle, info: *const Info) -> i32;
}

const STATE: u32 = 1;
const ID: u32 = 2;
const SUBMENU: u32 = 4;
const CHECKMARKS: u32 = 8;
const TYPE: u32 = 0x10;
const DATA: u32 = 0x20;
const STRING: u32 = 0x40;
const BITMAP: u32 = 0x80;
const FTYPE: u32 = 0x100;

const SEPARATOR: u32 = 0x800;
const RADIO: u32 = 0x200;
const GRAYED: u32 = 3;
const CHECKED: u32 = 8;
const DEFAULT: u32 = 0x1000;

const NO_MENU: u32 = 1401;
const NO_ITEM: u32 = 1456;

fn blank(mask: u32) -> Item {
    Item {
        size: core::mem::size_of::<Item>() as u32, mask, kind: 0, state: 0, id: 0, sub: null_mut(), checked: null_mut(),
        unchecked: null_mut(), data: 0, text: null_mut(), length: 0, bitmap: null_mut(),
    }
}

unsafe fn named(menu: Handle, item: u32, by_place: bool, id: u32, text: &[u16]) -> i32 {
    let mut info = blank(ID | STRING);
    info.id = id;
    info.text = text.as_ptr() as *mut u16;
    unsafe { InsertMenuItemW(menu, item, by_place as i32, &info) }
}

/// The ids, in order.
unsafe fn ids(menu: Handle) -> [u32; 6] {
    let mut all = [0; 6];
    for (place, id) in all.iter_mut().enumerate() {
        let mut info = blank(ID);
        if unsafe { GetMenuItemInfoW(menu, place as u32, 1, &mut info) } != 0 {
            *id = info.id;
        }
    }
    all
}

unsafe fn state(menu: Handle, id: u32) -> u32 {
    let mut info = blank(STATE);
    unsafe { GetMenuItemInfoW(menu, id, 0, &mut info) };
    info.state
}

pub fn run() {
    section(b"menus: items");
    unsafe {
        let m = CreateMenu();
        check(!m.is_null() && GetMenuItemCount(m) == 0, b"CreateMenu: a menu of nothing");
        set_last_error(0);
        check_val(GetMenuItemCount(null_mut()) == -1 && last_error() == NO_MENU,
                  b"GetMenuItemCount of no menu: -1, ERROR_INVALID_MENU_HANDLE", last_error() as u64);
        let made = [named(m, 0, true, 10, w!("First")), named(m, 5, true, 30, w!("Third")), named(m, 1, true, 20, w!("Second"))];
        check_val(made == [1; 3] && GetMenuItemCount(m) == 3 && ids(m) == [10, 20, 30, 0, 0, 0],
                  b"InsertMenuItemW by place: before that place, or last when there is no such place", ids(m)[1] as u64);
        let made = [named(m, 20, false, 15, w!("Between")), named(m, 999, false, 40, w!("Last"))];
        check_val(made == [1; 2] && ids(m) == [10, 15, 20, 30, 40, 0],
                  b"  by id: before the item with it, or last when none has it", ids(m)[1] as u64);

        let mut info = blank(STRING);
        let ok = GetMenuItemInfoW(m, 20, 0, &mut info);
        check_val(ok != 0 && info.length == 6, b"GetMenuItemInfoW with nowhere for the text says how long it is", info.length as u64);
        let mut text = [0xAAAAu16; 16];
        let mut info = blank(STRING);
        (info.text, info.length) = (text.as_mut_ptr(), 4);
        let ok = GetMenuItemInfoW(m, 20, 0, &mut info);
        check_val(ok != 0 && info.length == 3 && text[..5] == [b'S' as u16, b'e' as u16, b'c' as u16, 0, 0xAAAA],
                  b"  with too little room, what fits and its end", info.length as u64);
        let mut info = blank(STRING | ID | FTYPE | STATE);
        (info.text, info.length) = (text.as_mut_ptr(), 16);
        let ok = GetMenuItemInfoW(m, 2, 1, &mut info);
        check_val(ok != 0 && info.length == 6 && text[..7] == *w!("Second") && info.id == 20 && info.kind == 0 && info.state == 0,
                  b"  and with enough the whole of it, by place", info.length as u64);
        set_last_error(0);
        let mut info = blank(ID);
        check_val(GetMenuItemInfoW(m, 999, 0, &mut info) == 0 && last_error() == NO_ITEM,
                  b"  an id no item has: ERROR_MENU_ITEM_NOT_FOUND", last_error() as u64);
        set_last_error(0);
        check_val(GetMenuItemInfoW(m, 9, 1, &mut info) == 0 && last_error() == NO_ITEM, b"  nor a place", last_error() as u64);
        set_last_error(0);
        let none = (GetMenuItemInfoW(null_mut(), 0, 1, &mut info), last_error());
        set_last_error(0);
        let no_menu = (GetMenuItemInfoW(0x7F7F_7F00usize as Handle, 0, 1, &mut info), last_error());
        check_val(none == (0, 87) && no_menu == (0, 87), b"  nor of no menu, or of what is none: ERROR_INVALID_PARAMETER",
                  no_menu.1 as u64);
        set_last_error(0);
        let mut info = blank(TYPE | STRING);
        check_val(GetMenuItemInfoW(m, 20, 0, &mut info) == 0 && last_error() == 87,
                  b"  the old way of asking and the new together: ERROR_INVALID_PARAMETER", last_error() as u64);
        set_last_error(0);
        let mut info = blank(ID);
        info.size = 10;
        check_val(GetMenuItemInfoW(m, 20, 0, &mut info) == 0 && last_error() == 87, b"  a record of the wrong size",
                  last_error() as u64);
        let mut info = blank(TYPE);
        (info.text, info.length) = (text.as_mut_ptr(), 16);
        let ok = GetMenuItemInfoW(m, 10, 0, &mut info);
        check_val(ok != 0 && info.kind == 0 && info.length == 5 && text[..6] == *w!("First"),
                  b"  the old way gives the kind and the text at once", info.length as u64);

        let sub = CreatePopupMenu();
        let mut info = blank(STATE | SUBMENU | CHECKMARKS | DATA | BITMAP | FTYPE);
        (info.state, info.sub, info.checked, info.unchecked, info.data, info.bitmap, info.kind) =
            (CHECKED | GRAYED, sub, 3 as Handle, 5 as Handle, 0x1234_5678_9ABC, 1 as Handle, RADIO);
        check(SetMenuItemInfoW(m, 20, 0, &info) != 0, b"SetMenuItemInfoW: a state, a submenu, check marks, a number, a picture");
        let mut back = blank(STATE | SUBMENU | CHECKMARKS | DATA | BITMAP | FTYPE | ID | STRING);
        (back.text, back.length) = (text.as_mut_ptr(), 16);
        let ok = GetMenuItemInfoW(m, 20, 0, &mut back);
        check_val(ok != 0 && back.state == CHECKED | GRAYED && back.sub == sub && back.checked as usize == 3
                  && back.unchecked as usize == 5 && back.data == 0x1234_5678_9ABC && back.bitmap as usize == 1
                  && back.kind == RADIO && back.id == 20 && back.length == 6,
                  b"  all read back, and what was not named left alone", back.state as u64);
        let mut info = blank(FTYPE | ID);
        (info.kind, info.id) = (SEPARATOR, 0);
        let ok = InsertMenuItemW(m, 0, 1, &info);
        let mut back = blank(FTYPE | STRING);
        GetMenuItemInfoW(m, 0, 1, &mut back);
        check_val(ok != 0 && back.kind == SEPARATOR && back.length == 0 && GetMenuItemCount(m) == 6,
                  b"a separator is an item with a kind and no text", back.kind as u64);
        let mut info = blank(STRING);
        info.text = w!("Renamed").as_ptr() as *mut u16;
        SetMenuItemInfoW(m, 10, 0, &info);
        let mut back = blank(STRING);
        GetMenuItemInfoW(m, 10, 0, &mut back);
        check_val(back.length == 7, b"SetMenuItemInfoW gives an item other text", back.length as u64);
        set_last_error(0);
        let info = blank(STATE);
        check_val(SetMenuItemInfoW(m, 999, 0, &info) == 0 && last_error() == NO_ITEM,
                  b"  and changes nothing that is not there: ERROR_MENU_ITEM_NOT_FOUND", last_error() as u64);

        section(b"menus: the default item, and the menu's own record");
        let r = [SetMenuDefaultItem(m, 30, 0), state(m, 30) as i32, state(m, 20) as i32];
        check_val(r == [1, DEFAULT as i32, (CHECKED | GRAYED) as i32], b"SetMenuDefaultItem marks one", r[1] as u64);
        let r = [SetMenuDefaultItem(m, 2, 1), state(m, 15) as i32, state(m, 30) as i32];
        check_val(r == [1, DEFAULT as i32, 0], b"  and only one, by place too", r[1] as u64);
        let r = [SetMenuDefaultItem(m, u32::MAX, 0), state(m, 15) as i32];
        check_val(r == [1, 0], b"  or none", r[1] as u64);
        SetMenuDefaultItem(m, 30, 0);
        set_last_error(0);
        let r = (SetMenuDefaultItem(m, 999, 0), last_error(), state(m, 30));
        check_val(r == (0, 0, DEFAULT), b"  an id no item has is refused with no error, and the one there was stays",
                  r.1 as u64 | (r.2 as u64) << 32);
        set_last_error(0);
        let r = (SetMenuDefaultItem(null_mut(), 0, 1), last_error());
        check_val(r == (0, NO_MENU), b"  no menu", r.1 as u64);

        let size = core::mem::size_of::<Info>() as u32;
        let mut info = Info { size, mask: 0x1F, style: 7, most: 7, back: 7 as Handle, help: 7, data: 7 };
        let ok = GetMenuInfo(m, &mut info);
        check_val(ok != 0 && info == Info { size, mask: 0x1F, style: 0, most: 0, back: null_mut(), help: 0, data: 0 },
                  b"GetMenuInfo of a new menu: nothing set", info.style as u64);
        let set = Info { size, mask: 0x1D, style: 0x0400_0000, most: 300, back: 9 as Handle, help: 77, data: 0xABCD };
        let ok = SetMenuInfo(m, &set);
        let mut info = Info { size, mask: 0x1F, style: 7, most: 7, back: 7 as Handle, help: 7, data: 7 };
        GetMenuInfo(m, &mut info);
        check_val(ok != 0 && info == Info { size, mask: 0x1F, style: 0x0400_0000, most: 300, back: null_mut(), help: 77, data: 0xABCD },
                  b"SetMenuInfo sets what its mask names", info.most as u64);
        let mut info = Info { size, mask: 1, style: 7, most: 7, back: 7 as Handle, help: 7, data: 7 };
        GetMenuInfo(m, &mut info);
        check_val(info.most == 300 && info.style == 7 && info.data == 7, b"GetMenuInfo fills what its mask names", info.style as u64);
        set_last_error(0);
        let mut info = Info { size: 12, mask: 1, style: 0, most: 0, back: null_mut(), help: 0, data: 0 };
        let r = [GetMenuInfo(m, &mut info), last_error() as i32, SetMenuInfo(m, &info), last_error() as i32];
        check_val(r == [0, 87, 0, 87], b"  a record of the wrong size: ERROR_INVALID_PARAMETER", r[1] as u64);
        set_last_error(0);
        let mut info = Info { size, mask: 1, style: 0, most: 0, back: null_mut(), help: 0, data: 0 };
        check_val(GetMenuInfo(null_mut(), &mut info) == 0 && last_error() == NO_MENU, b"  no menu: ERROR_INVALID_MENU_HANDLE",
                  last_error() as u64);

        check(DestroyMenu(m) != 0, b"DestroyMenu");
        set_last_error(0);
        let r = [GetMenuItemCount(m), last_error() as i32, GetMenuItemCount(sub), DestroyMenu(m), last_error() as i32];
        check_val(r == [-1, NO_MENU as i32, -1, 0, NO_MENU as i32], b"  takes its submenus with it, and is done once", r[2] as u64);
        let _ = null::<u8>();
    }
}
