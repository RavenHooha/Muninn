//! The keyboard as a layout and as a state: virtual keys, scan codes, the
//! characters they make, the names they go by, and which keys are down.
//!
//! The one layout here is US English, `00000409`. Its tables are
//! layout.rs, which is what Windows 11 said of that layout when asked key
//! by key; this file is the calls that read them, and each call's own
//! rules were asked of Windows too where the documentation leaves room:
//! `ToUnicode` reads Shift, Ctrl and Alt from the three keys that do not
//! tell left from right and from no others, takes a virtual key by its
//! low byte, and makes nothing of a key coming up.
//!
//! A scan code is where a key is, a virtual key is what it means. The
//! kernel says which key went down or came up by its scan code
//! (kernel/src/desk.rs), and `key_of` is how that becomes the virtual key
//! a message carries: the layout's answer, except for the numeric keypad,
//! whose keys are digits with Num Lock on and the navigation keys with it
//! off, as Microsoft documents them.
//!
//! Two states are kept, as Windows keeps them. Each thread has the keys
//! as they were when it took its last input message (`GetKeyState`,
//! `GetKeyboardState`): the table is the thread's queue's and moves with
//! the messages the thread takes (queue.rs). The machine has the keys as
//! they are this instant (`GetAsyncKeyState`), which is the kernel's to
//! say and is asked each time.

use crate::events::{self, Now};
use crate::layout::*;
use crate::Handle;

pub(crate) const VK_LBUTTON: u8 = 0x01;
pub(crate) const VK_RBUTTON: u8 = 0x02;
pub(crate) const VK_MBUTTON: u8 = 0x04;
pub(crate) const VK_XBUTTON1: u8 = 0x05;
pub(crate) const VK_XBUTTON2: u8 = 0x06;
pub(crate) const VK_SHIFT: u8 = 0x10;
pub(crate) const VK_CONTROL: u8 = 0x11;
pub(crate) const VK_MENU: u8 = 0x12;
const VK_PAUSE: u8 = 0x13;
pub(crate) const VK_CAPITAL: u8 = 0x14;
pub(crate) const VK_F10: u8 = 0x79;
pub(crate) const VK_NUMLOCK: u8 = 0x90;
pub(crate) const VK_SCROLL: u8 = 0x91;
pub(crate) const VK_LSHIFT: u8 = 0xA0;
const VK_RSHIFT: u8 = 0xA1;
pub(crate) const VK_LCONTROL: u8 = 0xA2;
const VK_RCONTROL: u8 = 0xA3;
pub(crate) const VK_LMENU: u8 = 0xA4;
const VK_RMENU: u8 = 0xA5;
pub(crate) const VK_LWIN: u8 = 0x5B;
pub(crate) const VK_RWIN: u8 = 0x5C;

/// The scan code Pause is known by: it sends 0xE1 0x1D 0x45.
pub(crate) const SCAN_PAUSE: u16 = 0xE11D;

/// Where a scan code is in `SCAN_TO_VK`, and in the kernel's table of
/// keys held: the plain ones, then those with the 0xE0 prefix.
fn place(scan: u16) -> usize {
    match scan >> 8 {
        0 => (scan & 0xFF) as usize,
        0xE0 => 0x100 | (scan & 0xFF) as usize,
        // Pause, where no 0xE0 key is: the kernel keeps it there.
        _ => 0x145,
    }
}

/// The keypad's keys with Num Lock on, by scan code 0x47 to 0x53: the
/// digits and the decimal point. Minus and plus are themselves either way.
const KEYPAD: [u8; 13] = [0x67, 0x68, 0x69, 0, 0x64, 0x65, 0x66, 0, 0x61, 0x62, 0x63, 0x60, 0x6E];

/// A key as two virtual keys: the one its messages carry, which does not
/// tell left from right (VK_SHIFT), and the one that does (VK_LSHIFT).
/// Zero for a scan code that is no key of this layout.
///
/// The numeric keypad's keys are digits while Num Lock is on and Shift is
/// not held, and the navigation keys otherwise.
pub(crate) fn key_of(scan: u16, num_lock: bool, shift: bool) -> (u8, u8) {
    if scan == SCAN_PAUSE {
        return (VK_PAUSE, VK_PAUSE);
    }
    if (0x47..=0x53).contains(&scan) && num_lock && !shift {
        let digit = KEYPAD[(scan - 0x47) as usize];
        if digit != 0 {
            return (digit, digit);
        }
    }
    let vk = SCAN_TO_VK[place(scan)];
    let which = match scan {
        0x2A => VK_LSHIFT,
        0x36 => VK_RSHIFT,
        0x1D => VK_LCONTROL,
        0xE01D => VK_RCONTROL,
        0x38 => VK_LMENU,
        0xE038 => VK_RMENU,
        _ => vk,
    };
    (vk, which)
}

/// The scan code a key's message carries in its lParam, and whether the
/// extended bit is set with it. Microsoft's list of extended keys is the
/// ones that send the 0xE0 prefix, and Num Lock, which does not; Pause's
/// messages carry 0x45 and are not extended.
pub(crate) fn scan_in_message(scan: u16) -> (u8, bool) {
    match scan {
        SCAN_PAUSE => (0x45, false),
        0x45 => (0x45, true),
        s => ((s & 0xFF) as u8, s >> 8 == 0xE0),
    }
}

// ---- mapping ---------------------------------------------------------

const MAPVK_VK_TO_VSC: u32 = 0;
const MAPVK_VSC_TO_VK: u32 = 1;
const MAPVK_VK_TO_CHAR: u32 = 2;
const MAPVK_VSC_TO_VK_EX: u32 = 3;
const MAPVK_VK_TO_VSC_EX: u32 = 4;

fn map_virtual_key(code: u32, kind: u32) -> u32 {
    match kind {
        // A virtual key is one byte; anything wider names no key.
        MAPVK_VK_TO_VSC | MAPVK_VK_TO_VSC_EX | MAPVK_VK_TO_CHAR if code > 0xFF => 0,
        MAPVK_VK_TO_VSC => VK_TO_SCAN[code as usize] as u32,
        MAPVK_VK_TO_VSC_EX => VK_TO_SCAN_EX[code as usize] as u32,
        MAPVK_VK_TO_CHAR => VK_TO_CHAR[code as usize] as u32,
        MAPVK_VSC_TO_VK | MAPVK_VSC_TO_VK_EX => {
            // The prefix comes in the high byte: 0xE0, or 0xE1 for Pause
            // and for nothing else.
            let scan = match code >> 8 {
                0 | 0xE0 => code as u16,
                0xE1 if code == SCAN_PAUSE as u32 => SCAN_PAUSE,
                _ => return 0,
            };
            let (vk, which) = key_of(scan, false, false);
            (if kind == MAPVK_VSC_TO_VK { vk } else { which }) as u32
        }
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

/// The character a virtual key makes with these held, if it makes one:
/// what `ToUnicode` and `TranslateMessage` both say. Shift and Caps Lock
/// choose the case - Caps Lock for the letters alone - Ctrl makes the
/// control characters, and Ctrl with Alt, which is AltGr, makes nothing
/// on this layout.
pub(crate) fn character(vk: u8, shift: bool, ctrl: bool, alt: bool, caps: bool) -> Option<u16> {
    let at = vk as usize;
    let c = if ctrl && alt {
        NO_CHAR
    } else if ctrl {
        if shift { CHAR_CTRL_SHIFT[at] } else { CHAR_CTRL[at] }
    } else if alt && ALT_NONE.contains(&vk) {
        NO_CHAR
    } else if shift != (caps && vk.is_ascii_uppercase()) {
        CHAR_SHIFT[at]
    } else {
        CHAR_PLAIN[at]
    };
    (c != NO_CHAR).then_some(c)
}

/// What a 256-byte keyboard state says is held, as `character` wants it.
/// Windows reads the three keys that do not tell left from right, and
/// Caps Lock's toggle; a state with only VK_LSHIFT set shifts nothing.
unsafe fn held(state: *const u8) -> (bool, bool, bool, bool) {
    if state.is_null() {
        return (false, false, false, false);
    }
    unsafe {
        let down = |key: u8| state.add(key as usize).read() & 0x80 != 0;
        (down(VK_SHIFT), down(VK_CONTROL), down(VK_MENU), state.add(VK_CAPITAL as usize).read() & 1 != 0)
    }
}

/// The character a key makes given a keyboard state. The result is the
/// number of characters written: one, or none - for a key that makes
/// none, a key coming up (bit 15 of the scan code), or no room. There
/// are no dead keys on this layout, so a negative answer never comes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ToUnicode(
    vk: u32, scan: u32, state: *const u8, into: *mut u16, room: i32, _flags: u32,
) -> i32 {
    unsafe {
        if scan & 0x8000 != 0 || into.is_null() || room < 1 {
            return 0;
        }
        let (shift, ctrl, alt, caps) = held(state);
        let Some(c) = character(vk as u8, shift, ctrl, alt, caps) else { return 0 };
        into.write_unaligned(c);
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

/// The same character in the ANSI code page, in a word. Every character
/// this layout makes is ASCII, so it is the same number.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ToAscii(vk: u32, scan: u32, state: *const u8, into: *mut u16, flags: u32) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        let mut c = [0u16; 2];
        let n = ToUnicode(vk, scan, state, c.as_mut_ptr(), 2, flags);
        if n == 1 {
            into.write_unaligned(c[0]);
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ToAsciiEx(
    vk: u32, scan: u32, state: *const u8, into: *mut u16, flags: u32, _layout: Handle,
) -> i32 {
    unsafe { ToAscii(vk, scan, state, into, flags) }
}

/// The key that types a character, and what is held with it: the virtual
/// key in the low byte, then 1 for Shift, 2 for Ctrl and 4 for Alt in the
/// high. -1 for a character no key of this layout makes.
#[unsafe(no_mangle)]
pub extern "win64" fn VkKeyScanW(c: u16) -> i16 {
    if c > 0xFF { -1 } else { CHAR_TO_VK[c as usize] as i16 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn VkKeyScanA(c: u8) -> i16 {
    CHAR_TO_VK[c as usize] as i16
}

#[unsafe(no_mangle)]
pub extern "win64" fn VkKeyScanExW(c: u16, _layout: Handle) -> i16 {
    VkKeyScanW(c)
}

#[unsafe(no_mangle)]
pub extern "win64" fn VkKeyScanExA(c: u8, _layout: Handle) -> i16 {
    VkKeyScanA(c)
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

#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyboardLayout(_thread: u32) -> Handle {
    US as Handle
}

/// What kind of keyboard there is: asked for the type (0), the enhanced
/// 101- or 102-key keyboard, which is 4; for the subtype (1), 0; for the
/// number of function keys (2), 12. Windows' own answers for the
/// keyboard the US layout is the layout of.
#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyboardType(which: i32) -> i32 {
    match which {
        0 => 4,
        2 => 12,
        _ => 0,
    }
}

fn key_name(lparam: i32) -> Option<&'static str> {
    let scan = ((lparam >> 16) & 0xFF) as u8;
    let extended = lparam & (1 << 24) != 0;
    if lparam & (1 << 25) != 0 {
        if let Some(n) = KEY_NAMES_EITHER.iter().find(|n| n.0 == scan && n.1 == extended) {
            return Some(n.2);
        }
    }
    let names: &[(u8, &str)] = if extended { &KEY_NAMES_EXTENDED } else { &KEY_NAMES };
    names.iter().find(|n| n.0 == scan).map(|n| n.1)
}

/// A key's name, from the `lParam` of a key message: the scan code in
/// bits 16 to 23, the extended flag in bit 24, and bit 25 asking that
/// left and right not be told apart. The name is cut to fit and always
/// ends in a NUL; the result is its length without the NUL, and zero for
/// a key the layout does not have.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyNameTextW(lparam: i32, into: *mut u16, room: i32) -> i32 {
    let Some(name) = key_name(lparam) else { return 0 };
    if into.is_null() || room < 1 {
        return 0;
    }
    let mut n = 0;
    for c in name.encode_utf16().take(room as usize - 1) {
        unsafe { into.add(n).write_unaligned(c) };
        n += 1;
    }
    unsafe { into.add(n).write_unaligned(0) };
    n as i32
}

/// The narrow form: every name is ASCII.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyNameTextA(lparam: i32, into: *mut u8, room: i32) -> i32 {
    let Some(name) = key_name(lparam) else { return 0 };
    if into.is_null() || room < 1 {
        return 0;
    }
    let n = name.len().min(room as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), into, n);
        into.add(n).write(0);
    }
    n as i32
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

/// A thread's keys as of the last input message it took: for each
/// virtual key, 0x80 while it is down and 1 while it is toggled - every
/// second press, which for the lock keys is the light being on.
pub(crate) type Keys = [u8; 256];

/// A key or a button went down or came up, as a message the thread took
/// says: the table follows. `vk` is the key the message names and
/// `which` the one that tells left from right; the three that do not are
/// down while either of theirs is.
pub(crate) fn press(keys: &mut Keys, vk: u8, which: u8, down: bool) {
    let mut set = |k: u8, down: bool| {
        let was = keys[k as usize];
        keys[k as usize] = if down {
            // Toggled by going down, and not by repeating.
            (was | 0x80) ^ if was & 0x80 == 0 { 1 } else { 0 }
        } else {
            was & !0x80
        };
    };
    set(which, down);
    if which != vk {
        let (left, right) = match vk {
            VK_SHIFT => (VK_LSHIFT, VK_RSHIFT),
            VK_CONTROL => (VK_LCONTROL, VK_RCONTROL),
            _ => (VK_LMENU, VK_RMENU),
        };
        let either = keys[left as usize] & 0x80 != 0 || keys[right as usize] & 0x80 != 0;
        let mut set = |k: u8, down: bool| {
            let was = keys[k as usize];
            keys[k as usize] = if down { (was | 0x80) ^ if was & 0x80 == 0 { 1 } else { 0 } } else { was & !0x80 };
        };
        set(vk, either);
    }
}

/// Whether a virtual key is down this instant, by what the kernel says
/// of the keys and buttons held.
fn down_now(now: &Now, vk: u8) -> bool {
    let button = |n: u32| now.buttons & (1 << n) != 0;
    let key = |scan: u16| {
        let i = place(scan);
        now.down[i / 64] & (1 << (i % 64)) != 0
    };
    match vk {
        VK_LBUTTON => return button(0),
        VK_RBUTTON => return button(1),
        VK_MBUTTON => return button(2),
        VK_XBUTTON1 => return button(3),
        VK_XBUTTON2 => return button(4),
        VK_SHIFT => return key(0x2A) || key(0x36),
        VK_CONTROL => return key(0x1D) || key(0xE01D),
        VK_MENU => return key(0x38) || key(0xE038),
        VK_PAUSE => return key(SCAN_PAUSE),
        0 => return false,
        _ => {}
    }
    let num_lock = now.toggles & events::NUM_LOCK != 0;
    let shift = key(0x2A) || key(0x36);
    (0..0x200u16).any(|i| {
        let scan = if i < 0x100 { i } else { 0xE000 | (i & 0xFF) };
        let (generic, which) = key_of(scan, num_lock, shift);
        (generic == vk || which == vk) && key(scan)
    })
}

/// The keys this process has seen go down since `GetAsyncKeyState` was
/// last asked about each: its low bit. Windows keeps that bit for the
/// whole machine and documents it as not to be relied on; here it is
/// kept for the keys this process was told of.
static mut PRESSED: [bool; 256] = [false; 256];

pub(crate) fn pressed(vk: u8) {
    unsafe { (&raw mut PRESSED as *mut bool).add(vk as usize).write(true) };
}

/// Whether a key was down as of the last input message this thread took,
/// in the high bit, and whether it is toggled, in the low.
#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyState(vk: i32) -> i16 {
    let state = crate::queue::keys(|k| k[(vk & 0xFF) as usize]).unwrap_or(0);
    (if state & 0x80 != 0 { 0xFF80u16 as i16 } else { 0 }) | (state & 1) as i16
}

/// Whether a key is down right now, whoever has the keyboard, in the
/// high bit; and in the low whether this process saw it go down since it
/// last asked.
#[unsafe(no_mangle)]
pub extern "win64" fn GetAsyncKeyState(vk: i32) -> i16 {
    if !(0..256).contains(&vk) {
        return 0;
    }
    let now = events::now();
    let since = unsafe { core::mem::replace(&mut *(&raw mut PRESSED as *mut bool).add(vk as usize), false) };
    (if down_now(&now, vk as u8) { 0x8000u16 as i16 } else { 0 }) | since as i16
}

/// Every key's state at once, as `GetKeyState` answers each.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyboardState(into: *mut u8) -> i32 {
    if into.is_null() {
        crate::fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let keys = crate::queue::keys(|k| *k).unwrap_or([0; 256]);
    unsafe { core::ptr::copy_nonoverlapping(keys.as_ptr(), into, 256) };
    1
}

/// Makes the thread's table what the program says. The keyboard's lights
/// and the machine's own state are not the thread's to change, and do
/// not.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetKeyboardState(state: *const u8) -> i32 {
    if state.is_null() {
        crate::fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    crate::queue::own();
    let mut keys = [0u8; 256];
    unsafe { core::ptr::copy_nonoverlapping(state, keys.as_mut_ptr(), 256) };
    crate::queue::keys(|k| *k = keys);
    1
}

/// A thread's table made what the machine's keys are this instant: for
/// a thread that has just been given the keyboard, and was not told of
/// what went down and came up while another had it.
pub(crate) fn as_now(keys: &mut Keys) {
    let now = events::now();
    for vk in 1..=255u8 {
        let toggled = keys[vk as usize] & 1;
        keys[vk as usize] = toggled | if down_now(&now, vk) { 0x80 } else { 0 };
    }
    for (vk, lock) in [(VK_CAPITAL, events::CAPS_LOCK), (VK_NUMLOCK, events::NUM_LOCK), (VK_SCROLL, events::SCROLL_LOCK)] {
        keys[vk as usize] = keys[vk as usize] & 0x80 | (now.toggles & lock != 0) as u8;
    }
}
