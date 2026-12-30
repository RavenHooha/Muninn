//! The keyboard as a layout: virtual keys, scan codes, the characters
//! they make and the names they go by.
//!
//! The one layout here is US English, `00000409`, which is what
//! `GetKeyboardLayout` has always reported. Its tables are the IBM
//! enhanced keyboard's scan code set 1 against Windows' virtual-key
//! codes, as Microsoft documents both: a scan code is where a key is,
//! a virtual key is what it means, and the layout is the map between
//! them plus the character each key makes with and without Shift.
//!
//! What the kernel hands a program is not keys but characters - the
//! keyboard driver already turned the key into a letter - so there is no
//! key held down to report: `GetKeyState` and `GetAsyncKeyState` say
//! every key is up, because no key-down has been delivered, and answer
//! for the left mouse button from the pointer, which the kernel does
//! report. Going the other way, from a character back to the key that
//! typed it, is what raw input uses (see `input.rs`) and is this same
//! table read backwards.

use crate::Handle;

/// One key of the layout.
struct Key {
    /// Scan code set 1, with 0xE0 in the high byte for the extended keys
    /// (the grey ones, and the right-hand Ctrl and Alt).
    scan: u16,
    /// The virtual key that does not tell left from right.
    vk: u8,
    /// The one that does: `VK_LSHIFT` rather than `VK_SHIFT`.
    vk_ex: u8,
    /// The character it makes, and with Shift; zero for none.
    plain: u8,
    shifted: u8,
}

const fn k(scan: u16, vk: u8, plain: u8, shifted: u8) -> Key {
    Key { scan, vk, vk_ex: vk, plain, shifted }
}

const fn lr(scan: u16, vk: u8, vk_ex: u8) -> Key {
    Key { scan, vk, vk_ex, plain: 0, shifted: 0 }
}

pub(crate) const VK_LBUTTON: u32 = 0x01;
pub(crate) const VK_SHIFT: u8 = 0x10;
pub(crate) const VK_CONTROL: u8 = 0x11;
const VK_MENU: u8 = 0x12;
const VK_CAPITAL: u8 = 0x14;
const VK_LSHIFT: u8 = 0xA0;
const VK_RSHIFT: u8 = 0xA1;
const VK_LCONTROL: u8 = 0xA2;
const VK_RCONTROL: u8 = 0xA3;
const VK_LMENU: u8 = 0xA4;
const VK_RMENU: u8 = 0xA5;
const VK_RETURN: u8 = 0x0D;
const VK_BACK: u8 = 0x08;
const VK_OEM_4: u8 = 0xDB;
const VK_OEM_5: u8 = 0xDC;
const VK_OEM_6: u8 = 0xDD;
pub(crate) const SCAN_LSHIFT: u16 = 0x2A;
pub(crate) const SCAN_LCONTROL: u16 = 0x1D;

/// The US layout, in scan-code order, the extended keys after the rest.
/// Where a character can be typed on two keys the first one listed is
/// the main keyboard's, which is the one a character is mapped back to.
const LAYOUT: &[Key] = &[
    k(0x01, 0x1B, 0x1B, 0x1B),
    k(0x02, b'1', b'1', b'!'), k(0x03, b'2', b'2', b'@'), k(0x04, b'3', b'3', b'#'),
    k(0x05, b'4', b'4', b'$'), k(0x06, b'5', b'5', b'%'), k(0x07, b'6', b'6', b'^'),
    k(0x08, b'7', b'7', b'&'), k(0x09, b'8', b'8', b'*'), k(0x0A, b'9', b'9', b'('),
    k(0x0B, b'0', b'0', b')'),
    k(0x0C, 0xBD, b'-', b'_'), k(0x0D, 0xBB, b'=', b'+'),
    k(0x0E, VK_BACK, 0x08, 0x08), k(0x0F, 0x09, 0x09, 0x09),
    k(0x10, b'Q', b'q', b'Q'), k(0x11, b'W', b'w', b'W'), k(0x12, b'E', b'e', b'E'),
    k(0x13, b'R', b'r', b'R'), k(0x14, b'T', b't', b'T'), k(0x15, b'Y', b'y', b'Y'),
    k(0x16, b'U', b'u', b'U'), k(0x17, b'I', b'i', b'I'), k(0x18, b'O', b'o', b'O'),
    k(0x19, b'P', b'p', b'P'),
    k(0x1A, VK_OEM_4, b'[', b'{'), k(0x1B, VK_OEM_6, b']', b'}'),
    k(0x1C, VK_RETURN, 0x0D, 0x0D),
    lr(0x1D, VK_CONTROL, VK_LCONTROL),
    k(0x1E, b'A', b'a', b'A'), k(0x1F, b'S', b's', b'S'), k(0x20, b'D', b'd', b'D'),
    k(0x21, b'F', b'f', b'F'), k(0x22, b'G', b'g', b'G'), k(0x23, b'H', b'h', b'H'),
    k(0x24, b'J', b'j', b'J'), k(0x25, b'K', b'k', b'K'), k(0x26, b'L', b'l', b'L'),
    k(0x27, 0xBA, b';', b':'), k(0x28, 0xDE, b'\'', b'"'), k(0x29, 0xC0, b'`', b'~'),
    lr(0x2A, VK_SHIFT, VK_LSHIFT),
    k(0x2B, VK_OEM_5, b'\\', b'|'),
    k(0x2C, b'Z', b'z', b'Z'), k(0x2D, b'X', b'x', b'X'), k(0x2E, b'C', b'c', b'C'),
    k(0x2F, b'V', b'v', b'V'), k(0x30, b'B', b'b', b'B'), k(0x31, b'N', b'n', b'N'),
    k(0x32, b'M', b'm', b'M'),
    k(0x33, 0xBC, b',', b'<'), k(0x34, 0xBE, b'.', b'>'), k(0x35, 0xBF, b'/', b'?'),
    lr(0x36, VK_SHIFT, VK_RSHIFT),
    k(0x37, 0x6A, b'*', b'*'),
    lr(0x38, VK_MENU, VK_LMENU),
    k(0x39, 0x20, b' ', b' '),
    k(0x3A, VK_CAPITAL, 0, 0),
    k(0x3B, 0x70, 0, 0), k(0x3C, 0x71, 0, 0), k(0x3D, 0x72, 0, 0), k(0x3E, 0x73, 0, 0),
    k(0x3F, 0x74, 0, 0), k(0x40, 0x75, 0, 0), k(0x41, 0x76, 0, 0), k(0x42, 0x77, 0, 0),
    k(0x43, 0x78, 0, 0), k(0x44, 0x79, 0, 0),
    k(0x45, 0x90, 0, 0), k(0x46, 0x91, 0, 0),
    // The numeric keypad's keys are the navigation keys until Num Lock
    // says otherwise, and that is what their scan codes map to.
    k(0x47, 0x24, 0, 0), k(0x48, 0x26, 0, 0), k(0x49, 0x21, 0, 0),
    k(0x4A, 0x6D, b'-', b'-'),
    k(0x4B, 0x25, 0, 0), k(0x4C, 0x0C, 0, 0), k(0x4D, 0x27, 0, 0),
    k(0x4E, 0x6B, b'+', b'+'),
    k(0x4F, 0x23, 0, 0), k(0x50, 0x28, 0, 0), k(0x51, 0x22, 0, 0),
    k(0x52, 0x2D, 0, 0), k(0x53, 0x2E, 0, 0),
    k(0x56, 0xE2, b'\\', b'|'),
    k(0x57, 0x7A, 0, 0), k(0x58, 0x7B, 0, 0),
    k(0xE01C, VK_RETURN, 0x0D, 0x0D),
    lr(0xE01D, VK_CONTROL, VK_RCONTROL),
    k(0xE035, 0x6F, b'/', b'/'),
    k(0xE037, 0x2C, 0, 0),
    lr(0xE038, VK_MENU, VK_RMENU),
    k(0xE047, 0x24, 0, 0), k(0xE048, 0x26, 0, 0), k(0xE049, 0x21, 0, 0),
    k(0xE04B, 0x25, 0, 0), k(0xE04D, 0x27, 0, 0),
    k(0xE04F, 0x23, 0, 0), k(0xE050, 0x28, 0, 0), k(0xE051, 0x22, 0, 0),
    k(0xE052, 0x2D, 0, 0), k(0xE053, 0x2E, 0, 0),
    k(0xE05B, 0x5B, 0, 0), k(0xE05C, 0x5C, 0, 0), k(0xE05D, 0x5D, 0, 0),
];

/// The keypad's own virtual keys, which only exist with Num Lock on and
/// share their scan codes with the navigation keys above, and the
/// character each makes.
const KEYPAD: &[(u8, u16, u8)] = &[
    (0x60, 0x52, b'0'), (0x61, 0x4F, b'1'), (0x62, 0x50, b'2'), (0x63, 0x51, b'3'),
    (0x64, 0x4B, b'4'), (0x65, 0x4C, b'5'), (0x66, 0x4D, b'6'), (0x67, 0x47, b'7'),
    (0x68, 0x48, b'8'), (0x69, 0x49, b'9'), (0x6E, 0x53, b'.'),
];

fn by_scan(scan: u16) -> Option<&'static Key> {
    LAYOUT.iter().find(|e| e.scan == scan)
}

/// The scan code for a virtual key, with its 0xE0 prefix if it has one.
/// A virtual key on an extended key (the arrows, the right-hand Ctrl)
/// is that key, except Enter, whose main key comes first; the generic
/// `VK_SHIFT`, `VK_CONTROL` and `VK_MENU` are the left-hand ones.
fn scan_of(vk: u8) -> u16 {
    if vk != VK_RETURN {
        if let Some(e) = LAYOUT.iter().find(|e| e.scan > 0xFF && e.vk_ex == vk) {
            return e.scan;
        }
    }
    if let Some(e) = LAYOUT.iter().find(|e| e.scan <= 0xFF && (e.vk == vk || e.vk_ex == vk)) {
        return e.scan;
    }
    KEYPAD.iter().find(|p| p.0 == vk).map_or(0, |p| p.1)
}

/// The key a character is typed with on this layout, and whether Shift
/// or Ctrl has to be held for it: a scan code, a virtual key, Shift,
/// Ctrl. Ctrl with a letter makes the control characters 1 to 26, which
/// is how Backspace, Tab and Enter are not reached - they have keys of
/// their own, found first.
pub(crate) fn key_for_char(c: u32) -> Option<(u16, u8, bool, bool)> {
    if c == 0 || c > 0x7F {
        return None;
    }
    let c = c as u8;
    for e in LAYOUT.iter().filter(|e| e.scan <= 0xFF) {
        if e.plain == c {
            return Some((e.scan, e.vk, false, false));
        }
        if e.shifted == c && e.shifted != e.plain {
            return Some((e.scan, e.vk, true, false));
        }
    }
    if (1..=26).contains(&c) {
        let letter = b'A' + c - 1;
        let e = LAYOUT.iter().find(|e| e.vk == letter)?;
        return Some((e.scan, e.vk, false, true));
    }
    None
}

// ---- mapping ---------------------------------------------------------

const MAPVK_VK_TO_VSC: u32 = 0;
const MAPVK_VSC_TO_VK: u32 = 1;
const MAPVK_VK_TO_CHAR: u32 = 2;
const MAPVK_VSC_TO_VK_EX: u32 = 3;
const MAPVK_VK_TO_VSC_EX: u32 = 4;

/// The character a virtual key makes with nothing held, for
/// `MAPVK_VK_TO_CHAR`: letters come back in capitals, as Windows gives
/// them, and a key that makes no character gives zero.
fn char_of(vk: u8) -> u32 {
    if vk.is_ascii_uppercase() {
        return vk as u32;
    }
    if let Some(p) = KEYPAD.iter().find(|p| p.0 == vk) {
        return p.2 as u32;
    }
    LAYOUT.iter().find(|e| e.vk == vk && e.plain != 0).map_or(0, |e| e.plain as u32)
}

fn map_virtual_key(code: u32, kind: u32) -> u32 {
    match kind {
        // A virtual key is one byte; anything wider names no key.
        MAPVK_VK_TO_VSC | MAPVK_VK_TO_VSC_EX if code > 0xFF => 0,
        MAPVK_VK_TO_VSC => (scan_of(code as u8) & 0xFF) as u32,
        MAPVK_VK_TO_VSC_EX => scan_of(code as u8) as u32,
        MAPVK_VSC_TO_VK | MAPVK_VSC_TO_VK_EX => {
            // The prefix may come in the high byte (0xE0 or 0xE1), which
            // Windows has accepted since Vista.
            let prefix = code >> 8;
            if prefix != 0 && prefix != 0xE0 && prefix != 0xE1 {
                return 0;
            }
            match by_scan(code as u16) {
                Some(e) if kind == MAPVK_VSC_TO_VK => e.vk as u32,
                Some(e) => e.vk_ex as u32,
                None => 0,
            }
        }
        MAPVK_VK_TO_CHAR if code <= 0xFF => char_of(code as u8),
        _ => 0,
    }
}

/// Between virtual keys, scan codes and characters, on the US layout.
/// Zero where there is no translation, as Windows answers.
#[unsafe(no_mangle)]
pub extern "win64" fn MapVirtualKeyW(code: u32, kind: u32) -> u32 {
    map_virtual_key(code, kind)
}

/// The narrow form. Nothing it returns is text beyond ASCII, so the
/// answers are the wide form's.
#[unsafe(no_mangle)]
pub extern "win64" fn MapVirtualKeyA(code: u32, kind: u32) -> u32 {
    map_virtual_key(code, kind)
}

/// With a layout named. There is one layout loaded, so every handle
/// means it.
#[unsafe(no_mangle)]
pub extern "win64" fn MapVirtualKeyExW(code: u32, kind: u32, _layout: Handle) -> u32 {
    map_virtual_key(code, kind)
}

#[unsafe(no_mangle)]
pub extern "win64" fn MapVirtualKeyExA(code: u32, kind: u32, _layout: Handle) -> u32 {
    map_virtual_key(code, kind)
}

/// The character a key makes given a keyboard state: Shift and Caps
/// Lock choose the case, Ctrl with a letter makes its control character
/// (and with a few punctuation keys the classic ones - Escape, the file
/// and group separators, Delete, line feed), and Ctrl with Alt - AltGr -
/// makes nothing on this layout. The result is the number of characters
/// written: one, or none. There are no dead keys here, so a negative
/// answer never comes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ToUnicode(
    vk: u32, _scan: u32, state: *const u8, into: *mut u16, room: i32, _flags: u32,
) -> i32 {
    unsafe {
        let held = |key: u8| !state.is_null() && *state.add(key as usize) & 0x80 != 0;
        let shift = held(VK_SHIFT) || held(VK_LSHIFT) || held(VK_RSHIFT);
        let ctrl = held(VK_CONTROL) || held(VK_LCONTROL) || held(VK_RCONTROL);
        let alt = held(VK_MENU) || held(VK_LMENU) || held(VK_RMENU);
        let caps = !state.is_null() && *state.add(VK_CAPITAL as usize) & 1 != 0;
        if vk > 0xFF {
            return 0;
        }
        let vk = vk as u8;
        let c: u8 = if ctrl && alt {
            0
        } else if vk.is_ascii_uppercase() {
            if ctrl {
                vk - b'A' + 1
            } else if shift != caps {
                vk
            } else {
                vk.to_ascii_lowercase()
            }
        } else if ctrl {
            match vk {
                VK_OEM_4 => 0x1B,
                VK_OEM_5 => 0x1C,
                VK_OEM_6 => 0x1D,
                VK_BACK => 0x7F,
                VK_RETURN => 0x0A,
                0x20 => b' ',
                _ => 0,
            }
        } else if let Some(p) = KEYPAD.iter().find(|p| p.0 == vk) {
            p.2
        } else {
            match LAYOUT.iter().find(|e| e.vk == vk && e.plain != 0) {
                Some(e) if shift => e.shifted,
                Some(e) => e.plain,
                None => 0,
            }
        };
        if c == 0 || into.is_null() || room < 1 {
            return 0;
        }
        into.write_unaligned(c as u16);
        if room > 1 {
            into.add(1).write_unaligned(0);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ToUnicodeEx(
    vk: u32, scan: u32, state: *const u8, into: *mut u16, room: i32, flags: u32, _layout: Handle,
) -> i32 {
    unsafe { ToUnicode(vk, scan, state, into, room, flags) }
}

/// The one layout: US English, for the language US English.
pub(crate) const US: usize = 0x0409_0409;

/// How many layouts there are, and as many of them as there is room for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyboardLayoutList(room: i32, into: *mut Handle) -> i32 {
    if room > 0 && !into.is_null() {
        unsafe { into.write_unaligned(US as Handle) };
    }
    1
}

/// The names Windows gives the keys that do not make a character, on the
/// US layout, by scan code; the extended keys in a list of their own.
const NAMES: &[(u8, &[u8])] = &[
    (0x01, b"Esc"), (0x0E, b"Backspace"), (0x0F, b"Tab"), (0x1C, b"Enter"),
    (0x1D, b"Ctrl"), (0x2A, b"Shift"), (0x36, b"Right Shift"), (0x37, b"Num *"),
    (0x38, b"Alt"), (0x39, b"Space"), (0x3A, b"Caps Lock"),
    (0x3B, b"F1"), (0x3C, b"F2"), (0x3D, b"F3"), (0x3E, b"F4"), (0x3F, b"F5"),
    (0x40, b"F6"), (0x41, b"F7"), (0x42, b"F8"), (0x43, b"F9"), (0x44, b"F10"),
    (0x45, b"Pause"), (0x46, b"Scroll Lock"),
    (0x47, b"Num 7"), (0x48, b"Num 8"), (0x49, b"Num 9"), (0x4A, b"Num -"),
    (0x4B, b"Num 4"), (0x4C, b"Num 5"), (0x4D, b"Num 6"), (0x4E, b"Num +"),
    (0x4F, b"Num 1"), (0x50, b"Num 2"), (0x51, b"Num 3"), (0x52, b"Num 0"),
    (0x53, b"Num Del"), (0x54, b"Sys Req"), (0x57, b"F11"), (0x58, b"F12"),
];

const EXTENDED_NAMES: &[(u8, &[u8])] = &[
    (0x1C, b"Num Enter"), (0x1D, b"Right Ctrl"), (0x35, b"Num /"),
    (0x37, b"Prnt Scrn"), (0x38, b"Right Alt"), (0x45, b"Num Lock"),
    (0x46, b"Break"), (0x47, b"Home"), (0x48, b"Up"), (0x49, b"Page Up"),
    (0x4B, b"Left"), (0x4D, b"Right"), (0x4F, b"End"), (0x50, b"Down"),
    (0x51, b"Page Down"), (0x52, b"Insert"), (0x53, b"Delete"),
    (0x5B, b"Left Windows"), (0x5C, b"Right Windows"), (0x5D, b"Application"),
];

/// A key's name, from the `lParam` of a key message: the scan code in
/// bits 16 to 23, the extended flag in bit 24, and bit 25 asking that
/// left and right not be told apart. A key that makes a character is
/// named by it, in capitals. The name is cut to fit and always ends in
/// a NUL; the result is its length without the NUL, and zero for a key
/// the layout does not have.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyNameTextW(lparam: i32, into: *mut u16, room: i32) -> i32 {
    unsafe {
        let mut scan = ((lparam >> 16) & 0xFF) as u8;
        let mut extended = lparam & (1 << 24) != 0;
        if lparam & (1 << 25) != 0 {
            if scan == 0x36 {
                scan = 0x2A;
            }
            if scan == 0x1D || scan == 0x38 {
                extended = false;
            }
        }
        let mut one = [0u8; 1];
        let name: &[u8] = if extended {
            match EXTENDED_NAMES.iter().find(|n| n.0 == scan) {
                Some(n) => n.1,
                None => return 0,
            }
        } else if let Some(n) = NAMES.iter().find(|n| n.0 == scan) {
            n.1
        } else {
            match by_scan(scan as u16) {
                Some(e) if e.plain > 0x20 => {
                    one[0] = e.plain.to_ascii_uppercase();
                    &one
                }
                _ => return 0,
            }
        };
        if into.is_null() || room < 1 {
            return 0;
        }
        let n = name.len().min(room as usize - 1);
        for (i, &c) in name[..n].iter().enumerate() {
            into.add(i).write_unaligned(c as u16);
        }
        into.add(n).write_unaligned(0);
        n as i32
    }
}

/// The active layout's name, as the eight hexadecimal digits of its
/// identifier: US English.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyboardLayoutNameW(into: *mut u16) -> i32 {
    unsafe {
        if into.is_null() {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        for (i, &c) in b"00000409\0".iter().enumerate() {
            into.add(i).write_unaligned(c as u16);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyboardLayoutNameA(into: *mut u8) -> i32 {
    unsafe {
        if into.is_null() {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        for (i, &c) in b"00000409\0".iter().enumerate() {
            into.add(i).write(c);
        }
        1
    }
}

// ---- what is held down -----------------------------------------------

const POINTER_HERE: u64 = 1 << 63;

fn left_button(pointer: u64) -> bool {
    pointer & POINTER_HERE != 0 && pointer >> 32 & 1 != 0
}

/// Whether a key was down as of the last message the program took. The
/// kernel reports characters, not keys going down and up, so no key has
/// been seen held and every key answers "up, not toggled". The left
/// mouse button is the exception: the pointer's state is reported, and
/// it is the one the last mouse message was made from.
#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyState(vk: i32) -> i16 {
    if vk as u32 == VK_LBUTTON && left_button(crate::pointer_was()) {
        return 0xFF80u16 as i16;
    }
    0
}

/// Whether a key is down right now. The same answer, from the pointer as
/// it is this moment rather than as last delivered. The low bit - "was
/// pressed since the last call" - is never set; Windows documents it as
/// not to be relied on, and nothing here could say it truthfully.
#[unsafe(no_mangle)]
pub extern "win64" fn GetAsyncKeyState(vk: i32) -> i16 {
    if vk as u32 == VK_LBUTTON && left_button(crate::pointer_now()) {
        return 0x8000u16 as i16;
    }
    0
}

/// Every key's state at once, in the shape `GetKeyState` answers one:
/// all up but the left mouse button, if it is down.
pub(crate) unsafe fn fill_keyboard_state(into: *mut u8) {
    unsafe {
        for i in 0..256 {
            into.add(i).write_volatile(0);
        }
        if left_button(crate::pointer_was()) {
            into.add(VK_LBUTTON as usize).write_volatile(0x80);
        }
    }
}
