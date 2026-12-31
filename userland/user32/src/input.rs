//! Input beyond the classic messages: raw input, mouse tracking, the
//! cursor's position and confinement, and the pointer API.
//!
//! ## Raw input
//!
//! A program registers for a class of device (a usage page and usage)
//! and is then sent `WM_INPUT` for each report a device of that class
//! makes, which it reads with `GetRawInputData` or `GetRawInputBuffer`.
//! Registration is for the class, not a device, so on Windows it
//! succeeds whether or not such a device is plugged in. It succeeds here
//! on the same terms, and the reports are what the kernel's desk tells
//! this process while one of its windows is in front (events.rs):
//!
//! - **The mouse.** One record for each thing it did: how far it moved,
//!   as the mouse itself counted and not as the pointer went - so it goes
//!   on when the pointer is at the edge of the screen, which is what a
//!   game turning a camera reads it for - each button going down or
//!   coming up, and the wheel.
//! - **The keyboard.** One record for each key going down or coming up,
//!   a repeat included: the scan code as the keyboard sends it, with
//!   RI_KEY_E0 or RI_KEY_E1 for its prefix, the virtual key, and the
//!   message the key makes.
//! - **Anything else** (a gamepad, a joystick, a pen): registered,
//!   and silent, which is what Windows does with no such device present.
//!
//! A registration with RIDEV_NOLEGACY stops the classic messages for
//! that device, as on Windows. One with RIDEV_INPUTSINK is taken and
//! behaves as one without: input that comes while another program is in
//! front is not told to this one.
//!
//! The device list says one keyboard and one mouse, which is what the
//! kernel's desk is.
//!
//! ## The pointer
//!
//! `GetCursorPos` is where the pointer is on the screen, `SetCursorPos`
//! puts it somewhere and `ClipCursor` keeps it in a rectangle, for the
//! program in front: all three are the kernel's desk. `TrackMouseEvent`
//! is told when the pointer leaves a window, by the thread's next mouse
//! message being another window's or by the kernel saying the pointer
//! left the program's windows altogether, and when it rests.
//!
//! Device notifications and the pointer API are refused; see each.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::events::Event;
use crate::{
    fail,  Handle, Msg, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE, ERROR_NOT_SUPPORTED,
};
use crate::queue::post_input as post;

const WM_INPUT: u32 = 0x00FF;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
const WM_MOUSELEAVE: u32 = 0x02A3;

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

/// The window a registration's reports go to: the one it named, or with
/// none the one with the keyboard - the focus of the thread whose window
/// is in front.
fn target_of(r: &Registration, front: Handle) -> Handle {
    if !r.target.is_null() {
        return r.target;
    }
    let focus = crate::queue::focus_of(front);
    if focus.is_null() { front } else { focus }
}

/// A key went down or came up, for a program that registered the
/// keyboard: a `RAWKEYBOARD` - the scan code as the keyboard sent it,
/// without its prefix; the flags, RI_KEY_BREAK (1) for coming up and
/// RI_KEY_E0 (2) or RI_KEY_E1 (4) for the prefix; the virtual key; and
/// the message the key makes. True when the registration asked for no
/// classic messages (RIDEV_NOLEGACY), which the caller then does not
/// make.
pub(crate) fn raw_key(scan: u16, vk: u8, up: bool, message: u32, front: Handle) -> bool {
    let Some(r) = registered(USAGE_KEYBOARD) else { return false };
    if front.is_null() {
        return false;
    }
    let mut d = [0u8; 24];
    let prefix: u16 = match scan >> 8 {
        0xE0 => 2,
        0xE1 => 4,
        _ => 0,
    };
    d[0..2].copy_from_slice(&(scan & 0xFF).to_le_bytes());
    d[2..4].copy_from_slice(&(up as u16 | prefix).to_le_bytes());
    d[6..8].copy_from_slice(&(vk as u16).to_le_bytes());
    d[8..12].copy_from_slice(&message.to_le_bytes());
    report(RIM_TYPEKEYBOARD, d, target_of(&r, front));
    r.flags & RIDEV_NOLEGACY == RIDEV_NOLEGACY
}

/// What a mouse did, for a program that registered the mouse: a
/// `RAWMOUSE`. usFlags (0, relative motion) at 0, usButtonFlags at 4,
/// usButtonData at 6, ulRawButtons at 8, lLastX at 12, lLastY at 16,
/// ulExtraInformation at 20. A button is its own pair of bits in
/// usButtonFlags - down then up, the left button's 1 and 2 and on up to
/// the fifth's 0x100 and 0x200 - and the wheel is RI_MOUSE_WHEEL (0x400)
/// with its turn in usButtonData, 120 a notch.
pub(crate) fn raw_pointer(e: &Event) {
    let Some(r) = registered(USAGE_MOUSE) else { return };
    let front = crate::focus::GetForegroundWindow();
    if front.is_null() {
        return;
    }
    let mut d = [0u8; 24];
    match e.kind {
        crate::events::MOVE => {
            if e.a == 0 && e.b == 0 {
                return;
            }
            d[12..16].copy_from_slice(&e.a.to_le_bytes());
            d[16..20].copy_from_slice(&e.b.to_le_bytes());
        }
        crate::events::BUTTON => {
            let bit = 1u16 << (e.a.clamp(0, 4) * 2 + (e.flags & crate::events::UP != 0) as i32);
            d[4..6].copy_from_slice(&bit.to_le_bytes());
        }
        _ => {
            d[4..6].copy_from_slice(&0x0400u16.to_le_bytes());
            d[6..8].copy_from_slice(&((e.a * 120) as i16).to_le_bytes());
        }
    }
    report(RIM_TYPEMOUSE, d, target_of(&r, front));
}

// ---- the pointer leaving and resting -----------------------------------

/// The window that asked to hear when the pointer leaves it, and the one
/// that asked to hear when it rests - with how long, since when the
/// pointer has not moved, and where it was then.
static LEAVE_WINDOW: AtomicUsize = AtomicUsize::new(0);
static HOVER_WINDOW: AtomicUsize = AtomicUsize::new(0);
static HOVER_MS: AtomicU32 = AtomicU32::new(0);
static STILL_SINCE: AtomicU32 = AtomicU32::new(0);
static STILL_X: AtomicU32 = AtomicU32::new(0);
static STILL_Y: AtomicU32 = AtomicU32::new(0);

/// How long the pointer must rest for a hover, by default, in
/// milliseconds, and how far it may stray and still be resting; the same
/// numbers `SPI_GETMOUSEHOVERTIME` and `SPI_GETMOUSEHOVERWIDTH` report.
pub(crate) const HOVER_DEFAULT_MS: u32 = 400;
const HOVER_SPAN: i32 = 4;

/// The pointer is no longer in a window: a mouse message was made for
/// another. Tracking ends with the message it was for, as on Windows.
pub(crate) fn left(window: Handle) {
    if window.is_null() {
        return;
    }
    if LEAVE_WINDOW.compare_exchange(window as usize, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        post(window, WM_MOUSELEAVE, 0, 0);
    }
    let _ = HOVER_WINDOW.compare_exchange(window as usize, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// The pointer is over none of a top-level window any more, as the
/// kernel says: whichever window in it was being tracked has been left.
pub(crate) fn left_all(top: Handle) {
    for tracked in [&LEAVE_WINDOW, &HOVER_WINDOW] {
        let w = tracked.load(Ordering::Relaxed) as Handle;
        if !w.is_null() && crate::wm::GetAncestor(w, 2) == top {
            left(w);
        }
    }
    crate::queue::left(top);
}

/// The pointer is here on the screen now. Moving further than a hover
/// allows starts the wait for one again.
pub(crate) fn moved(x: i32, y: i32) {
    let (was_x, was_y) = (STILL_X.load(Ordering::Relaxed) as i32, STILL_Y.load(Ordering::Relaxed) as i32);
    if (x - was_x).abs() * 2 > HOVER_SPAN || (y - was_y).abs() * 2 > HOVER_SPAN {
        STILL_X.store(x as u32, Ordering::Relaxed);
        STILL_Y.store(y as u32, Ordering::Relaxed);
        STILL_SINCE.store(crate::extras::ticks(), Ordering::Relaxed);
    }
}

/// Called whenever input is looked for: a window that asked to hear when
/// the pointer rests on it is told once it has.
pub(crate) fn rested() {
    let hover = HOVER_WINDOW.load(Ordering::Relaxed);
    if hover == 0
        || crate::extras::ticks().wrapping_sub(STILL_SINCE.load(Ordering::Relaxed)) < HOVER_MS.load(Ordering::Relaxed)
        || HOVER_WINDOW.compare_exchange(hover, 0, Ordering::Relaxed, Ordering::Relaxed).is_err()
    {
        return;
    }
    let mut at = [STILL_X.load(Ordering::Relaxed) as i32, STILL_Y.load(Ordering::Relaxed) as i32];
    unsafe { crate::points::ScreenToClient(hover as Handle, &mut at) };
    post(hover as Handle, WM_MOUSEHOVER, crate::events::held_now(), crate::events::point(at[0], at[1]));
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
/// function keys and three lights. The mouse is described with three
/// buttons: the kernel reads a mouse's first report format, which has
/// three and a wheel, and passes on two more where a mouse sends them.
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
                    // id 0, the three buttons every mouse the kernel
                    // reads has, no sample rate reported, no horizontal
                    // wheel.
                    [DEVICE_INFO_SIZE, RIM_TYPEMOUSE, 0, 3, 0, 0, 0, 0]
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
/// Both are real: leaving is the thread's next mouse message being for
/// another window, or the kernel saying the pointer is over none of the
/// program's, and resting is a time without it moving further than a
/// hover allows. A leave asked for while the pointer is already elsewhere
/// is sent at once, as Windows sends it. A window here has no non-client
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
        if flags & TME_LEAVE != 0 {
            if crate::queue::over(window) {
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

/// Where the pointer is on the screen.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCursorPos(into: *mut i32) -> i32 {
    unsafe {
        if into.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let now = crate::events::now();
        into.write_unaligned(now.x);
        into.add(1).write_unaligned(now.y);
        1
    }
}

/// Puts the pointer somewhere on the screen - inside the rectangle it is
/// kept in, if it is kept in one. The window it is then over hears that
/// it moved, as when a hand moves it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetCursorPos(x: i32, y: i32) -> i32 {
    crate::events::warp(x, y);
    1
}

/// Keeps the pointer in a rectangle of the screen, or with none lets it
/// go. The pointer is the machine's, and only the program in front may
/// confine it: another's call fails with ERROR_ACCESS_DENIED, and a
/// program that loses the front loses its rectangle with it, as on
/// Windows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ClipCursor(rect: *const i32) -> i32 {
    if rect.is_null() {
        crate::events::clip(None);
        return 1;
    }
    let r = unsafe { (rect as *const [i32; 4]).read_unaligned() };
    if !crate::events::clip(Some(r)) {
        fail(5);
        return 0;
    }
    1
}

/// The rectangle the pointer is kept in: the whole screen when it is not
/// confined.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClipCursor(into: *mut i32) -> i32 {
    if into.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let now = crate::events::now();
    let screen = crate::screen();
    let r = if now.clipped != 0 { now.clip } else { [0, 0, screen.w, screen.h] };
    unsafe { (into as *mut [i32; 4]).write_unaligned(r) };
    1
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
