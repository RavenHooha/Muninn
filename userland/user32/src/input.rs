//! Input beyond the classic messages: raw input, mouse tracking, the
//! cursor's position and confinement, and the pointer API.
//!
//! ## What the kernel reports, and so what can be said
//!
//! Two things, both per window: characters as they are typed, and the
//! pointer as a state - where it is over the window, whether the left
//! button is down, and whether it is over the window at all. There is no
//! key going down and coming up, no scan code, no other button, no wheel
//! and no motion that is not a change of position.
//!
//! ## Raw input
//!
//! A program registers for a class of device (a usage page and usage)
//! and is then sent `WM_INPUT` for each report a device of that class
//! makes, which it reads with `GetRawInputData` or `GetRawInputBuffer`.
//! Registration is for the class, not a device, so on Windows it
//! succeeds whether or not such a device is plugged in. It succeeds here
//! on the same terms, and the reports that come are the ones this
//! system can make truthfully:
//!
//! - **The mouse.** One record each time the pointer moves over the
//!   window or the left button changes. The motion is relative, as a
//!   mouse's is, and is the change in the pointer's position - so it
//!   stops at the window's edge, because the kernel stops the pointer
//!   there. A real mouse's counts would carry on; those are not handed
//!   to programs yet.
//! - **The keyboard.** A character is turned back into the key that
//!   types it on the US layout (`keyboard.rs`), and reported as that key
//!   going down and then up, with Shift or Ctrl around it if the
//!   character needs one. A key held to repeat arrives as repeated
//!   presses, and a key that types nothing - an arrow, a function key -
//!   is not reported, because the kernel does not report it.
//! - **Anything else** (a gamepad, a joystick, a pen): registered,
//!   and silent, which is what Windows does with no such device present.
//!
//! The device list says the same: one keyboard and one mouse, which is
//! what the input path above has.
//!
//! ## What is refused
//!
//! Moving or confining the cursor (`SetCursorPos`, `ClipCursor`): the
//! compositor owns the pointer and gives programs no way to move it, so
//! both fail rather than pretend. Device notifications and the pointer
//! API fail too; see each.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::keyboard::{key_for_char, SCAN_LCONTROL, SCAN_LSHIFT, VK_CONTROL, VK_SHIFT};
use crate::{
    fail,  Handle, Msg, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE, ERROR_NOT_SUPPORTED,
};
use crate::queue::post_input as post;

const WM_INPUT: u32 = 0x00FF;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
const WM_MOUSELEAVE: u32 = 0x02A3;

const POINTER_HERE: u64 = 1 << 63;

/// The two devices, as handles. Any distinct non-null values would do;
/// these read as "RIKB" and "RIMS" in a register dump.
const KEYBOARD_DEVICE: Handle = 0x5249_4B42 as Handle;
const MOUSE_DEVICE: Handle = 0x5249_4D53 as Handle;

const RIM_TYPEMOUSE: u32 = 0;
const RIM_TYPEKEYBOARD: u32 = 1;

// ---- registrations ---------------------------------------------------

const RIDEV_REMOVE: u32 = 0x0000_0001;
const RIDEV_EXCLUDE: u32 = 0x0000_0010;
const RIDEV_PAGEONLY: u32 = 0x0000_0020;
const RIDEV_NOLEGACY: u32 = 0x0000_0030;
const RIDEV_INPUTSINK: u32 = 0x0000_0100;
const RIDEV_EXINPUTSINK: u32 = 0x0000_1000;

const PAGE_GENERIC: u16 = 0x01;
const USAGE_MOUSE: u16 = 0x02;
const USAGE_KEYBOARD: u16 = 0x06;

#[derive(Clone, Copy)]
struct Registration {
    page: u16,
    usage: u16,
    flags: u32,
    target: Handle,
}

const MAX_REGISTRATIONS: usize = 16;
static mut REGISTERED: [Registration; MAX_REGISTRATIONS] = [Registration {
    page: 0, usage: 0, flags: 0, target: core::ptr::null_mut(),
}; MAX_REGISTRATIONS];
static REGISTERED_COUNT: AtomicUsize = AtomicUsize::new(0);

/// `RAWINPUTDEVICE`: usage page, usage, flags, target window - sixteen
/// bytes on x64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RawInputDevice {
    page: u16,
    usage: u16,
    flags: u32,
    target: Handle,
}

fn registrations() -> &'static [Registration] {
    unsafe {
        core::slice::from_raw_parts(&raw const REGISTERED as *const Registration,
                                    REGISTERED_COUNT.load(Ordering::Relaxed))
    }
}

/// The registration that covers a generic-desktop usage, if any: one for
/// that usage, or one for the whole page that does not exclude it.
fn registered(usage: u16) -> Option<Registration> {
    let all = registrations();
    // EXCLUDE, PAGEONLY and NOLEGACY share two bits: 0x10, 0x20 and
    // both. So each is the two bits being exactly its value.
    let mode = |r: &Registration| r.flags & RIDEV_NOLEGACY;
    if let Some(r) = all.iter().find(|r| r.page == PAGE_GENERIC && r.usage == usage) {
        return if mode(r) == RIDEV_EXCLUDE { None } else { Some(*r) };
    }
    all.iter()
        .find(|r| r.page == PAGE_GENERIC && r.usage == 0 && mode(r) == RIDEV_PAGEONLY)
        .copied()
}

/// Records which classes of device the program wants raw input from.
/// Every entry is checked before any is applied, so a list with one bad
/// entry changes nothing, as on Windows. The rules checked are the
/// documented ones: removing names no window, a sink names one, a
/// page-only entry has no usage, and the target is a window.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterRawInputDevices(
    devices: *const RawInputDevice, count: u32, size: u32,
) -> i32 {
    unsafe {
        if devices.is_null() || count == 0
            || size as usize != core::mem::size_of::<RawInputDevice>()
        {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        for n in 0..count as usize {
            let d = devices.add(n).read_unaligned();
            let removing = d.flags & RIDEV_REMOVE != 0;
            let sink = d.flags & (RIDEV_INPUTSINK | RIDEV_EXINPUTSINK) != 0;
            let page_only = d.flags & RIDEV_NOLEGACY == RIDEV_PAGEONLY;
            if (removing && !d.target.is_null())
                || (sink && d.target.is_null())
                || (page_only && d.usage != 0)
            {
                fail(ERROR_INVALID_PARAMETER);
                return 0;
            }
            if !d.target.is_null() && crate::wm::IsWindow(d.target) == 0 {
                fail(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            }
        }
        for n in 0..count as usize {
            let d = devices.add(n).read_unaligned();
            let list = &raw mut REGISTERED as *mut Registration;
            let have = REGISTERED_COUNT.load(Ordering::Relaxed);
            let at = (0..have).find(|&i| {
                let r = list.add(i).read();
                r.page == d.page && r.usage == d.usage
            });
            if d.flags & RIDEV_REMOVE != 0 {
                if let Some(i) = at {
                    for k in i..have - 1 {
                        list.add(k).write(list.add(k + 1).read());
                    }
                    REGISTERED_COUNT.store(have - 1, Ordering::Relaxed);
                }
                continue;
            }
            let r = Registration { page: d.page, usage: d.usage, flags: d.flags, target: d.target };
            match at {
                Some(i) => list.add(i).write(r),
                None if have < MAX_REGISTRATIONS => {
                    list.add(have).write(r);
                    REGISTERED_COUNT.store(have + 1, Ordering::Relaxed);
                }
                None => {
                    fail(ERROR_NOT_SUPPORTED);
                    return 0;
                }
            }
        }
        1
    }
}

/// A window going away takes its registrations with it: there is no
/// longer anywhere to send their input.
pub(crate) fn window_gone(window: Handle) {
    unsafe {
        let list = &raw mut REGISTERED as *mut Registration;
        let mut have = REGISTERED_COUNT.load(Ordering::Relaxed);
        let mut i = 0;
        while i < have {
            if list.add(i).read().target == window {
                for k in i..have - 1 {
                    list.add(k).write(list.add(k + 1).read());
                }
                have -= 1;
            } else {
                i += 1;
            }
        }
        REGISTERED_COUNT.store(have, Ordering::Relaxed);
    }
    let _ = LEAVE_WINDOW.compare_exchange(window as usize, 0, Ordering::Relaxed, Ordering::Relaxed);
    let _ = HOVER_WINDOW.compare_exchange(window as usize, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Whether the mouse was registered with `RIDEV_NOLEGACY`, so that its
/// classic messages are not made.
pub(crate) fn mouse_without_legacy() -> bool {
    registered(USAGE_MOUSE).is_some_and(|r| r.flags & RIDEV_NOLEGACY == RIDEV_NOLEGACY)
}

// ---- reports ---------------------------------------------------------
//
// Each report is kept in a ring until enough newer ones have come that
// its handle can no longer be what a program is holding: `WM_INPUT`'s
// handle is good until the message is handled, and the ring is far
// longer than the queue that carries the messages.

const RECORDS: usize = 64;
const HEADER_SIZE: u32 = 24;
const MOUSE_SIZE: u32 = 24;
const KEYBOARD_SIZE: u32 = 16;

#[derive(Clone, Copy)]
struct Record {
    seq: u32,
    kind: u32,
    data: [u8; 24],
}

static mut RING: [Record; RECORDS] = [Record { seq: 0, kind: 0, data: [0; 24] }; RECORDS];
static NEXT_SEQ: AtomicU32 = AtomicU32::new(1);

/// The tag that makes a number an `HRAWINPUT`.
const RAW_MARK: usize = 0x1700_0000;

fn record_of(handle: isize) -> Option<Record> {
    let h = handle as usize;
    if h & 0xFF00_0000 != RAW_MARK {
        return None;
    }
    let seq = (h & 0x00FF_FFFF) as u32;
    let r = unsafe { (&raw const RING as *const Record).add(seq as usize % RECORDS).read() };
    if r.seq & 0x00FF_FFFF == seq && seq != 0 { Some(r) } else { None }
}

/// Keeps a report and queues the `WM_INPUT` that announces it.
fn report(kind: u32, data: [u8; 24], window: Handle) -> bool {
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed) & 0x00FF_FFFF;
    let seq = if seq == 0 { NEXT_SEQ.fetch_add(1, Ordering::Relaxed) & 0x00FF_FFFF } else { seq };
    unsafe {
        (&raw mut RING as *mut Record).add(seq as usize % RECORDS)
            .write(Record { seq, kind, data });
    }
    // wParam is RIM_INPUT: the input came while the program was in front,
    // which is the only way input reaches a window here.
    post(window, WM_INPUT, 0, (RAW_MARK | seq as usize) as isize)
}

fn device_of(kind: u32) -> Handle {
    if kind == RIM_TYPEKEYBOARD { KEYBOARD_DEVICE } else { MOUSE_DEVICE }
}

fn body_size(kind: u32) -> u32 {
    if kind == RIM_TYPEKEYBOARD { KEYBOARD_SIZE } else { MOUSE_SIZE }
}

/// Writes a whole `RAWINPUT` - header, then the report - where `into`
/// points. The header: type, total size, device, and wParam.
unsafe fn write_record(r: &Record, into: *mut u8, header_only: bool) {
    unsafe {
        let total = HEADER_SIZE + body_size(r.kind);
        (into as *mut u32).write_unaligned(r.kind);
        (into.add(4) as *mut u32).write_unaligned(total);
        (into.add(8) as *mut usize).write_unaligned(device_of(r.kind) as usize);
        (into.add(16) as *mut usize).write_unaligned(0);
        if !header_only {
            for i in 0..body_size(r.kind) as usize {
                into.add(HEADER_SIZE as usize + i).write(r.data[i]);
            }
        }
    }
}

/// A key going down or up, as `RAWKEYBOARD` holds it: the scan code
/// without its prefix, the flags (break, and E0 for an extended key),
/// the virtual key and the message the key would have made.
fn key_record(scan: u16, vk: u8, up: bool) -> [u8; 24] {
    let mut d = [0u8; 24];
    let flags: u16 = (up as u16) | if scan > 0xFF { 2 } else { 0 };
    d[0..2].copy_from_slice(&(scan & 0xFF).to_le_bytes());
    d[2..4].copy_from_slice(&flags.to_le_bytes());
    d[6..8].copy_from_slice(&(vk as u16).to_le_bytes());
    d[8..12].copy_from_slice(&(if up { WM_KEYUP } else { WM_KEYDOWN }).to_le_bytes());
    d
}

/// A character has been typed. With the keyboard registered for raw
/// input, its key's reports are queued around the character itself -
/// modifiers down, key down, the character, key up, modifiers up - and
/// true comes back for the caller to take the first of them. False, and
/// nothing queued, when the keyboard is not registered, the character is
/// not on this layout, or there is no room for all of it.
pub(crate) fn keyboard_char(code: u32, legacy: Msg) -> bool {
    let Some(r) = registered(USAGE_KEYBOARD) else { return false };
    let Some((scan, vk, shift, ctrl)) = key_for_char(code) else { return false };
    let window = if r.target.is_null() { legacy.window } else { r.target };
    if ctrl {
        report(RIM_TYPEKEYBOARD, key_record(SCAN_LCONTROL, VK_CONTROL, false), window);
    }
    if shift {
        report(RIM_TYPEKEYBOARD, key_record(SCAN_LSHIFT, VK_SHIFT, false), window);
    }
    report(RIM_TYPEKEYBOARD, key_record(scan, vk, false), window);
    if r.flags & RIDEV_NOLEGACY != RIDEV_NOLEGACY {
        post(legacy.window, legacy.message, legacy.wparam, legacy.lparam);
    }
    report(RIM_TYPEKEYBOARD, key_record(scan, vk, true), window);
    if shift {
        report(RIM_TYPEKEYBOARD, key_record(SCAN_LSHIFT, VK_SHIFT, true), window);
    }
    if ctrl {
        report(RIM_TYPEKEYBOARD, key_record(SCAN_LCONTROL, VK_CONTROL, true), window);
    }
    true
}

// ---- the pointer changing ---------------------------------------------

/// The window that asked to hear when the pointer leaves it, and the one
/// that asked to hear when it rests - with how long, and since when the
/// pointer has not moved.
static LEAVE_WINDOW: AtomicUsize = AtomicUsize::new(0);
static HOVER_WINDOW: AtomicUsize = AtomicUsize::new(0);
static HOVER_MS: AtomicU32 = AtomicU32::new(0);
static STILL_SINCE: AtomicU32 = AtomicU32::new(0);

/// How long the pointer must rest for a hover, by default, in
/// milliseconds; the same number `SPI_GETMOUSEHOVERTIME` reports.
pub(crate) const HOVER_DEFAULT_MS: u32 = 400;

fn over(pointer: u64, window: usize) -> bool {
    pointer & POINTER_HERE != 0
        && crate::wm::glass(window as Handle)
            .is_some_and(|i| ((pointer >> 48) & 0xFF) as usize == i + 1)
}

fn position(pointer: u64) -> isize {
    (pointer & 0xFFFF) as isize | ((((pointer >> 16) & 0xFFFF) as isize) << 16)
}

/// Called with each reading of the pointer, before the classic messages
/// are made from it: what a leave, a hover or a raw-input registration
/// asked for is queued here.
pub(crate) fn pointer_changed(was: u64, now: u64) {
    let moved = (was ^ now) & 0x0000_FFFF_FFFF_FFFF != 0 || (was ^ now) & POINTER_HERE != 0;
    if moved {
        STILL_SINCE.store(crate::extras::ticks(), Ordering::Relaxed);
    }

    let leave = LEAVE_WINDOW.load(Ordering::Relaxed);
    if leave != 0 && over(was, leave) && !over(now, leave) {
        // Tracking ends with the message it was for, as on Windows.
        LEAVE_WINDOW.store(0, Ordering::Relaxed);
        HOVER_WINDOW.store(0, Ordering::Relaxed);
        post(leave as Handle, WM_MOUSELEAVE, 0, 0);
    }

    let hover = HOVER_WINDOW.load(Ordering::Relaxed);
    if hover != 0 && over(now, hover)
        && crate::extras::ticks().wrapping_sub(STILL_SINCE.load(Ordering::Relaxed))
            >= HOVER_MS.load(Ordering::Relaxed)
    {
        HOVER_WINDOW.store(0, Ordering::Relaxed);
        let buttons = (now >> 32 & 1) as usize;
        post(hover as Handle, WM_MOUSEHOVER, buttons, position(now));
    }

    // Raw input: a record when the pointer moved over the window or the
    // left button changed. Motion only counts between two readings that
    // were both over the window - coming back in from outside is a jump,
    // not a movement.
    let Some(r) = registered(USAGE_MOUSE) else { return };
    if now & POINTER_HERE == 0 {
        return;
    }
    let down = now >> 32 & 1 != 0;
    let was_down = was & POINTER_HERE != 0 && was >> 32 & 1 != 0;
    let (dx, dy) = if was & POINTER_HERE != 0 {
        ((now & 0xFFFF) as i32 - (was & 0xFFFF) as i32,
         ((now >> 16) & 0xFFFF) as i32 - ((was >> 16) & 0xFFFF) as i32)
    } else {
        (0, 0)
    };
    let buttons: u16 = match (was_down, down) {
        (false, true) => 0x0001,  // RI_MOUSE_LEFT_BUTTON_DOWN
        (true, false) => 0x0002,  // RI_MOUSE_LEFT_BUTTON_UP
        _ => 0,
    };
    if dx == 0 && dy == 0 && buttons == 0 {
        return;
    }
    // RAWMOUSE: usFlags (0, relative motion) at 0, usButtonFlags at 4,
    // usButtonData at 6, ulRawButtons at 8, lLastX at 12, lLastY at 16,
    // ulExtraInformation at 20.
    let mut d = [0u8; 24];
    d[4..6].copy_from_slice(&buttons.to_le_bytes());
    d[8..12].copy_from_slice(&(down as u32).to_le_bytes());
    d[12..16].copy_from_slice(&dx.to_le_bytes());
    d[16..20].copy_from_slice(&dy.to_le_bytes());
    let window = if r.target.is_null() { crate::input_window((now >> 48) & 0xFF) } else { r.target };
    report(RIM_TYPEMOUSE, d, window);
}

// ---- reading raw input -------------------------------------------------

const RID_INPUT: u32 = 0x1000_0003;
const RID_HEADER: u32 = 0x1000_0005;

/// One report, by the handle its `WM_INPUT` carried: the whole
/// `RAWINPUT` or only its header. With no buffer the size needed is
/// stored and zero returned; with one too small the call fails with
/// `ERROR_INSUFFICIENT_BUFFER`. Otherwise the result is the bytes
/// written. Failures return `(UINT)-1`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRawInputData(
    handle: isize, command: u32, into: *mut u8, size: *mut u32, header_size: u32,
) -> u32 {
    unsafe {
        if header_size != HEADER_SIZE || size.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        let Some(r) = record_of(handle) else {
            fail(ERROR_INVALID_HANDLE);
            return u32::MAX;
        };
        let need = match command {
            RID_INPUT => HEADER_SIZE + body_size(r.kind),
            RID_HEADER => HEADER_SIZE,
            _ => {
                fail(ERROR_INVALID_PARAMETER);
                return u32::MAX;
            }
        };
        if into.is_null() {
            size.write_unaligned(need);
            return 0;
        }
        if size.read_unaligned() < need {
            fail(ERROR_INSUFFICIENT_BUFFER);
            return u32::MAX;
        }
        write_record(&r, into, command == RID_HEADER);
        need
    }
}

/// The reports still waiting, read in one go rather than one message at
/// a time - which takes their `WM_INPUT` messages off the queue, as on
/// Windows. Each `RAWINPUT` starts on an eight-byte boundary, where
/// `NEXTRAWINPUTBLOCK` looks for it. With no buffer the size of the
/// first one waiting is stored (zero for none). The result is how many
/// were written; zero when none wait.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRawInputBuffer(
    into: *mut u8, size: *mut u32, header_size: u32,
) -> u32 {
    unsafe {
        if header_size != HEADER_SIZE || size.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        let is_input = |m: &Msg| m.message == WM_INPUT && record_of(m.lparam).is_some();
        if into.is_null() {
            let first = crate::queue::peek_input_where(is_input)
                .and_then(|m| record_of(m.lparam))
                .map_or(0, |r| HEADER_SIZE + body_size(r.kind));
            size.write_unaligned(first);
            return 0;
        }
        let room = size.read_unaligned() as usize;
        let mut used = 0usize;
        let mut count = 0u32;
        while let Some(m) = crate::queue::peek_input_where(is_input) {
            let Some(r) = record_of(m.lparam) else { break };
            let need = (HEADER_SIZE + body_size(r.kind)) as usize;
            if used + need > room {
                if count == 0 {
                    size.write_unaligned(need as u32);
                    fail(ERROR_INSUFFICIENT_BUFFER);
                    return u32::MAX;
                }
                break;
            }
            crate::queue::take_input_where(is_input);
            write_record(&r, into.add(used), false);
            used = (used + need + 7) & !7;
            count += 1;
        }
        count
    }
}

/// `RAWINPUTDEVICELIST`: a device handle and its type, sixteen bytes.
const DEVICE_LIST_SIZE: u32 = 16;

/// The raw-input devices: one keyboard and one mouse, the two the
/// kernel's input path has (see the top of this file). Asked with no
/// list, the count is stored and zero returned; asked with a list too
/// short, the count is stored and the call fails with
/// `ERROR_INSUFFICIENT_BUFFER`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRawInputDeviceList(
    list: *mut u8, count: *mut u32, entry_size: u32,
) -> u32 {
    unsafe {
        if entry_size != DEVICE_LIST_SIZE || count.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        if list.is_null() {
            count.write_unaligned(2);
            return 0;
        }
        if count.read_unaligned() < 2 {
            count.write_unaligned(2);
            fail(ERROR_INSUFFICIENT_BUFFER);
            return u32::MAX;
        }
        for (n, (device, kind)) in [(KEYBOARD_DEVICE, RIM_TYPEKEYBOARD), (MOUSE_DEVICE, RIM_TYPEMOUSE)]
            .iter().enumerate()
        {
            let at = list.add(n * DEVICE_LIST_SIZE as usize);
            (at as *mut usize).write_unaligned(*device as usize);
            (at.add(8) as *mut u32).write_unaligned(*kind);
            (at.add(12) as *mut u32).write_unaligned(0);
        }
        2
    }
}

const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
const RIDI_DEVICENAME: u32 = 0x2000_0007;
const RIDI_DEVICEINFO: u32 = 0x2000_000B;

/// `RID_DEVICE_INFO`: its size, the type, and a union whose largest
/// member (the keyboard's) is six DWORDs.
const DEVICE_INFO_SIZE: u32 = 32;

/// The devices' interface paths. The enumerator is this system's; the
/// class GUIDs at the end are Windows' published ones for keyboard and
/// mouse device interfaces.
const KEYBOARD_NAME: &[u8] = b"\\\\?\\MUNINN#KEYBOARD#0#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";
const MOUSE_NAME: &[u8] = b"\\\\?\\MUNINN#MOUSE#0#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";

/// About one device: its name (`size` in characters), its description
/// (`RID_DEVICE_INFO`, `size` in bytes) or its HID preparsed data, of
/// which a keyboard or mouse that is not a HID device has none.
///
/// The keyboard is described as the IBM enhanced (101/102-key) type, the
/// one the US layout in `keyboard.rs` is the layout of, with its twelve
/// function keys and three lights. The mouse is described with the one
/// button the kernel reports, and no wheel.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRawInputDeviceInfoW(
    device: Handle, command: u32, into: *mut u8, size: *mut u32,
) -> u32 {
    unsafe {
        let keyboard = device == KEYBOARD_DEVICE;
        if !keyboard && device != MOUSE_DEVICE {
            fail(ERROR_INVALID_HANDLE);
            return u32::MAX;
        }
        if size.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        match command {
            RIDI_DEVICENAME => {
                let name = if keyboard { KEYBOARD_NAME } else { MOUSE_NAME };
                let need = name.len() as u32 + 1;
                if into.is_null() {
                    size.write_unaligned(need);
                    return 0;
                }
                if size.read_unaligned() < need {
                    size.write_unaligned(need);
                    fail(ERROR_INSUFFICIENT_BUFFER);
                    return u32::MAX;
                }
                let wide = into as *mut u16;
                for (i, &c) in name.iter().enumerate() {
                    wide.add(i).write_unaligned(c as u16);
                }
                wide.add(name.len()).write_unaligned(0);
                need
            }
            RIDI_DEVICEINFO => {
                if into.is_null() {
                    size.write_unaligned(DEVICE_INFO_SIZE);
                    return 0;
                }
                if size.read_unaligned() < DEVICE_INFO_SIZE {
                    size.write_unaligned(DEVICE_INFO_SIZE);
                    fail(ERROR_INSUFFICIENT_BUFFER);
                    return u32::MAX;
                }
                let words: [u32; 8] = if keyboard {
                    // type 4 (enhanced 101/102-key), subtype 0, mode 1,
                    // 12 function keys, 3 indicators, 101 keys.
                    [DEVICE_INFO_SIZE, RIM_TYPEKEYBOARD, 4, 0, 1, 12, 3, 101]
                } else {
                    // id 0, one button, no sample rate reported, no
                    // horizontal wheel.
                    [DEVICE_INFO_SIZE, RIM_TYPEMOUSE, 0, 1, 0, 0, 0, 0]
                };
                for (i, w) in words.iter().enumerate() {
                    (into.add(4 * i) as *mut u32).write_unaligned(*w);
                }
                DEVICE_INFO_SIZE
            }
            RIDI_PREPARSEDDATA => {
                size.write_unaligned(0);
                0
            }
            _ => {
                fail(ERROR_INVALID_PARAMETER);
                u32::MAX
            }
        }
    }
}

// ---- mouse tracking ----------------------------------------------------

const TME_HOVER: u32 = 0x0000_0001;
const TME_LEAVE: u32 = 0x0000_0002;
const TME_NONCLIENT: u32 = 0x0000_0010;
const TME_QUERY: u32 = 0x4000_0000;
const TME_CANCEL: u32 = 0x8000_0000;
const HOVER_DEFAULT: u32 = 0xFFFF_FFFF;

/// `TRACKMOUSEEVENT`: cbSize, dwFlags, hwndTrack, dwHoverTime - 24 bytes.
#[repr(C)]
pub struct TrackMouse {
    size: u32,
    flags: u32,
    window: Handle,
    hover_ms: u32,
}

/// Asks to be told when the pointer leaves a window, or rests on it.
///
/// Both are real: the kernel says whether the pointer is over the window,
/// so leaving is the moment it stops being, and resting is a time without
/// a change. A leave asked for while the pointer is already elsewhere is
/// sent at once, as Windows sends it. A window here has no non-client
/// area, so the pointer is never in one: a non-client leave is sent at
/// once, and a non-client hover never comes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TrackMouseEvent(track: *mut TrackMouse) -> i32 {
    unsafe {
        if track.is_null() || (*track).size as usize != core::mem::size_of::<TrackMouse>() {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let flags = (*track).flags;
        if flags & TME_QUERY != 0 {
            let leave = LEAVE_WINDOW.load(Ordering::Relaxed);
            let hover = HOVER_WINDOW.load(Ordering::Relaxed);
            let mut now = 0;
            if leave != 0 { now |= TME_LEAVE; }
            if hover != 0 { now |= TME_HOVER; }
            (*track).flags = now;
            (*track).window = (if leave != 0 { leave } else { hover }) as Handle;
            (*track).hover_ms = if hover != 0 { HOVER_MS.load(Ordering::Relaxed) } else { 0 };
            return 1;
        }
        let window = (*track).window;
        if crate::wm::IsWindow(window) == 0 {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        }
        let w = window as usize;
        if flags & TME_CANCEL != 0 {
            if flags & TME_LEAVE != 0 {
                let _ = LEAVE_WINDOW.compare_exchange(w, 0, Ordering::Relaxed, Ordering::Relaxed);
            }
            if flags & TME_HOVER != 0 {
                let _ = HOVER_WINDOW.compare_exchange(w, 0, Ordering::Relaxed, Ordering::Relaxed);
            }
            return 1;
        }
        if flags & TME_NONCLIENT != 0 {
            if flags & TME_LEAVE != 0 {
                post(window, WM_NCMOUSELEAVE, 0, 0);
            }
            return 1;
        }
        let pointer = crate::pointer_now();
        if flags & TME_LEAVE != 0 {
            if over(pointer, w) {
                LEAVE_WINDOW.store(w, Ordering::Relaxed);
            } else {
                post(window, WM_MOUSELEAVE, 0, 0);
            }
        }
        if flags & TME_HOVER != 0 {
            let ms = match (*track).hover_ms {
                HOVER_DEFAULT => HOVER_DEFAULT_MS,
                ms => ms,
            };
            HOVER_MS.store(ms, Ordering::Relaxed);
            STILL_SINCE.store(crate::extras::ticks(), Ordering::Relaxed);
            HOVER_WINDOW.store(w, Ordering::Relaxed);
        }
        1
    }
}

// ---- the cursor ---------------------------------------------------------

/// Moving the pointer. The compositor owns it and the kernel gives a
/// program no way to move it, so the call fails rather than report a
/// move that did not happen - a program centring the cursor every frame
/// for mouse-look then sees the pointer where it really is.
#[unsafe(no_mangle)]
pub extern "win64" fn SetCursorPos(_x: i32, _y: i32) -> i32 {
    fail(ERROR_NOT_SUPPORTED);
    0
}

/// Confining the pointer to a rectangle, which nothing here can do, for
/// the same reason. Releasing it - no rectangle - succeeds, because the
/// pointer is not confined, which is what was asked for.
#[unsafe(no_mangle)]
pub extern "win64" fn ClipCursor(rect: *const i32) -> i32 {
    if rect.is_null() {
        return 1;
    }
    fail(ERROR_NOT_SUPPORTED);
    0
}

// ---- device notifications ------------------------------------------------

/// Asking to be told when a device arrives or leaves. The kernel does not
/// tell programs about devices coming and going, so no notification
/// could ever be sent; the registration is refused rather than accepted
/// and left silent.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterDeviceNotificationW(
    _recipient: Handle, _filter: *const u8, _flags: u32,
) -> Handle {
    fail(ERROR_NOT_SUPPORTED);
    core::ptr::null_mut()
}

/// No notification handle is ever given out, so none can be handed back.
#[unsafe(no_mangle)]
pub extern "win64" fn UnregisterDeviceNotification(_handle: Handle) -> i32 {
    fail(ERROR_INVALID_HANDLE);
    0
}

// ---- the pointer API -------------------------------------------------------
//
// Windows 8's unified pointer messages (`WM_POINTER*`) carry touch, pen
// and - if a program opts in - the mouse, each contact with an id the
// `GetPointer*` calls answer about. There are no touch or pen devices
// here and the mouse is not routed as pointer input, so no pointer id
// ever exists: every question about one is about an id the system does
// not know, which Windows answers with ERROR_INVALID_PARAMETER.

/// Opting the mouse into pointer messages, which this system does not
/// make. Opting out is the state already, and succeeds.
#[unsafe(no_mangle)]
pub extern "win64" fn EnableMouseInPointer(enable: i32) -> i32 {
    if enable == 0 {
        return 1;
    }
    fail(ERROR_NOT_SUPPORTED);
    0
}

/// Whether the mouse comes as pointer messages: it does not.
#[unsafe(no_mangle)]
pub extern "win64" fn IsMouseInPointerEnabled() -> i32 {
    0
}

/// The pointer devices - touch screens, pens, precision touchpads.
/// There are none: the count is zero, and that is a success.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPointerDevices(count: *mut u32, _devices: *mut u8) -> i32 {
    unsafe {
        if count.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        count.write_unaligned(0);
        1
    }
}

fn no_such_pointer() -> i32 {
    fail(ERROR_INVALID_PARAMETER);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerType(_id: u32, _kind: *mut u32) -> i32 {
    no_such_pointer()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerInfo(_id: u32, _info: *mut u8) -> i32 {
    no_such_pointer()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerTouchInfo(_id: u32, _info: *mut u8) -> i32 {
    no_such_pointer()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerTouchInfoHistory(_id: u32, _count: *mut u32, _info: *mut u8) -> i32 {
    no_such_pointer()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerPenInfo(_id: u32, _info: *mut u8) -> i32 {
    no_such_pointer()
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPointerPenInfoHistory(_id: u32, _count: *mut u32, _info: *mut u8) -> i32 {
    no_such_pointer()
}

/// What `DefWindowProc` is to messages, for raw input: nothing is done with
/// it. The size is the header's, and a wrong one is refused.
#[unsafe(no_mangle)]
pub extern "win64" fn DefRawInputProc(_data: *const *const u8, _n: i32, header: u32) -> isize {
    if header == 24 { 0 } else { -1 }
}

/// When a key or the pointer last did something, as this process saw it: the
/// keyboard and pointer go to the program in front. Its start until then.
static LAST: AtomicU32 = AtomicU32::new(0);

pub(crate) fn seen_now() {
    LAST.store(crate::extras::ticks(), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLastInputInfo(info: *mut [u32; 2]) -> i32 {
    unsafe {
        if info.is_null() || (info as *const u32).read_unaligned() != 8 {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        (info as *mut u32).add(1).write_unaligned(LAST.load(Ordering::Relaxed));
    }
    1
}
