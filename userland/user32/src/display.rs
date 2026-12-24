//! The display: one monitor, one mode, and the calls that ask about them.
//!
//! A program that renders through DXGI - DXVK above all - does not ask
//! "how big is the screen" with `GetSystemMetrics`. It enumerates
//! monitors, asks each for its rectangle and its GDI device name, and
//! then lists that device's display modes to pick a resolution and a
//! refresh rate. Every one of those questions has a true answer here,
//! and it is a short one: there is one monitor, it is the panel, and
//! it runs in the one mode it booted in.
//!
//! All of it comes from the kernel's description of the display
//! (`crate::screen`): the panel's width and height as the firmware set
//! its mode, and its refresh rate as the desktop measured it from the
//! head's own vertical blank (165 Hz on this laptop's panel, which is
//! why it is measured rather than assumed to be 60). `GetSystemMetrics`,
//! `GetClientRect`/`GetWindowRect` of the desktop window and every
//! monitor answer are made from that one question, so they cannot
//! disagree. Where the rate has not been measured - no desktop, as in
//! the emulator - a mode's frequency is 1, which DEVMODE documents as
//! "the display hardware's default"; zero would say the same, but is a
//! divisor in more than one program.
//!
//! What is refused, and why that is right: changing the mode (there is
//! one, so asking for it succeeds and asking for any other fails the
//! way Windows fails a mode the display cannot do), and the newer
//! `QueryDisplayConfig` family - see the end of this file.

use crate::{extras, muninn_window, Handle, Rect, REFUSED};

/// The one monitor's handle. Any non-null value would do; this one
/// reads as "MON1" in a register dump, so a handle seen in a log is
/// recognisably this and not a window or a device context.
const MONITOR: Handle = 0x4D4F_4E31 as Handle;

/// The GDI device name of the one display, `\\.\DISPLAY1`, as Windows
/// names the first one. `MONITORINFOEX.szDevice` carries it and
/// `EnumDisplaySettings` is handed it back.
const DEVICE_NAME: &[u8] = b"\\\\.\\DISPLAY1";

const BITS_PER_PIXEL: u32 = 32;

/// The refresh rate a mode reports, in whole hertz: the measured rate,
/// rounded, or 1 - "the hardware's default" - when nothing measured it.
fn refresh_hz() -> u32 {
    match crate::screen().millihertz {
        0 => 1,
        m => (m + 500) / 1000,
    }
}

const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITORINFOF_PRIMARY: u32 = 1;

/// The kernel's "which window does this buffer belong to", which also
/// gives the window's size. A device context here is a buffer address.
const WHOSE_BUFFER: u64 = 4;

fn screen() -> [i32; 4] {
    [0, 0, extras::GetSystemMetrics(0), extras::GetSystemMetrics(1)]
}

unsafe fn load(rect: *const Rect) -> [i32; 4] {
    unsafe {
        let p = rect as *const i32;
        [p.read_unaligned(), p.add(1).read_unaligned(),
         p.add(2).read_unaligned(), p.add(3).read_unaligned()]
    }
}

unsafe fn store(rect: *mut Rect, v: [i32; 4]) {
    unsafe {
        let p = rect as *mut i32;
        for (n, x) in v.iter().enumerate() {
            p.add(n).write_unaligned(*x);
        }
    }
}

fn empty(r: [i32; 4]) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

fn intersect(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Whether a handle names the one monitor.
fn is_monitor(monitor: Handle) -> bool {
    monitor == MONITOR
}

/// Whether a device name names the one display: null means "the display
/// this thread is on", and the name compares without regard to case,
/// as Windows compares device names.
unsafe fn names_display(wide: *const u16, narrow: *const u8) -> bool {
    unsafe {
        if wide.is_null() && narrow.is_null() {
            return true;
        }
        for (i, want) in DEVICE_NAME.iter().enumerate() {
            let c = if !wide.is_null() {
                let c = wide.add(i).read_unaligned();
                if c > 0x7F { return false; }
                c as u8
            } else {
                narrow.add(i).read()
            };
            if c.to_ascii_uppercase() != *want {
                return false;
            }
        }
        let n = DEVICE_NAME.len();
        if !wide.is_null() { wide.add(n).read_unaligned() == 0 } else { narrow.add(n).read() == 0 }
    }
}

// ---- monitors --------------------------------------------------------

/// `MONITORENUMPROC`: the monitor, the device context (or null), the
/// part of the monitor being reported, and the caller's own value.
pub type MonitorEnumProc = extern "win64" fn(Handle, Handle, *mut Rect, isize) -> i32;

/// Calls the program back once, for the one monitor.
///
/// With no device context the rectangle is the monitor in screen
/// coordinates, cut to `clip` if one was given. With one, Windows gives
/// the part of the context's visible area on that monitor in the
/// context's own coordinates; a context here is a window's pixels, the
/// window is on the one monitor, so that is the window's whole surface,
/// cut to `clip`. A context the kernel does not know as a window (a
/// memory context) is treated as the size of the screen.
///
/// DXVK's `IDXGIAdapter::EnumOutputs` is built on this: each monitor
/// reported is one output, and reporting none means a device with no
/// display. TRUE is returned whether or not the callback asked to stop,
/// since with one monitor there was nothing left to enumerate anyway.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplayMonitors(
    dc: Handle, clip: *const Rect, callback: Option<MonitorEnumProc>, data: isize,
) -> i32 {
    unsafe {
        let Some(callback) = callback else { return 0 };
        let mut area = screen();
        if !dc.is_null() {
            let mut size = [0u32; 2];
            if muninn_window(WHOSE_BUFFER, dc as u64, size.as_mut_ptr() as u64, 0) != REFUSED {
                area = [0, 0, size[0] as i32, size[1] as i32];
            }
        }
        if !clip.is_null() {
            area = intersect(area, load(clip));
            if empty(area) {
                return 1;
            }
        }
        let mut rect = Rect { left: area[0], top: area[1], right: area[2], bottom: area[3] };
        callback(MONITOR, dc, &mut rect, data);
        1
    }
}

/// `MONITORINFO` and its extended forms, by the size the caller wrote in
/// `cbSize`: 40 bytes for the plain one, then 32 characters of device
/// name - 64 bytes wide (`MONITORINFOEXW`, 104) or 32 narrow
/// (`MONITORINFOEXA`, 72). Layout: cbSize at 0, rcMonitor at 4, rcWork
/// at 20, dwFlags at 36, szDevice at 40.
///
/// The work area is the whole monitor: nothing here reserves a strip of
/// the screen the way a taskbar does.
unsafe fn monitor_info(monitor: Handle, info: *mut u8, wide: bool) -> i32 {
    unsafe {
        if !is_monitor(monitor) || info.is_null() {
            return 0;
        }
        let size = (info as *const u32).read_unaligned();
        let extended = if wide { 104 } else { 72 };
        if size != 40 && size != extended {
            return 0;
        }
        let r = screen();
        store(info.add(4) as *mut Rect, r);
        store(info.add(20) as *mut Rect, r);
        (info.add(36) as *mut u32).write_unaligned(MONITORINFOF_PRIMARY);
        if size == extended {
            for i in 0..32 {
                let c = if i < DEVICE_NAME.len() { DEVICE_NAME[i] } else { 0 };
                if wide {
                    (info.add(40 + 2 * i) as *mut u16).write_unaligned(c as u16);
                } else {
                    info.add(40 + i).write(c);
                }
            }
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMonitorInfoW(monitor: Handle, info: *mut u8) -> i32 {
    unsafe { monitor_info(monitor, info, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMonitorInfoA(monitor: Handle, info: *mut u8) -> i32 {
    unsafe { monitor_info(monitor, info, false) }
}

/// The monitor a window is on, which is the one there is. Something
/// that is not a window gets the monitor too unless the caller asked for
/// null when there is no match (`MONITOR_DEFAULTTONULL`). A window's
/// place on the screen is the kernel's and is not asked: every window
/// is placed on the one screen, so there is no window off it.
#[unsafe(no_mangle)]
pub extern "win64" fn MonitorFromWindow(window: Handle, flags: u32) -> Handle {
    let known = window == crate::DESKTOP || crate::dialog::IsWindow(window) != 0;
    if !known && flags == MONITOR_DEFAULTTONULL {
        return core::ptr::null_mut();
    }
    MONITOR
}

/// The monitor holding a point. `POINT` is passed by value, which on
/// x64 is eight bytes in one register: x in the low half, y in the high.
/// A point off the screen gets null if the caller asked for that, and
/// otherwise the one monitor, which is both the primary and the nearest.
#[unsafe(no_mangle)]
pub extern "win64" fn MonitorFromPoint(point: u64, flags: u32) -> Handle {
    let x = point as u32 as i32;
    let y = (point >> 32) as u32 as i32;
    let s = screen();
    let inside = x >= s[0] && x < s[2] && y >= s[1] && y < s[3];
    if !inside && flags == MONITOR_DEFAULTTONULL {
        return core::ptr::null_mut();
    }
    MONITOR
}

/// The monitor a rectangle overlaps most, with the same rule for one
/// that overlaps none. An empty rectangle is judged by its corner.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MonitorFromRect(rect: *const Rect, flags: u32) -> Handle {
    unsafe {
        if rect.is_null() {
            return if flags == MONITOR_DEFAULTTONULL { core::ptr::null_mut() } else { MONITOR };
        }
        let r = load(rect);
        if empty(r) {
            return MonitorFromPoint((r[0] as u32 as u64) | ((r[1] as u32 as u64) << 32), flags);
        }
        if empty(intersect(r, screen())) && flags == MONITOR_DEFAULTTONULL {
            return core::ptr::null_mut();
        }
        MONITOR
    }
}

// ---- display modes ---------------------------------------------------
//
// `DEVMODEW`, from its documented declaration, with each offset counted
// rather than trusted to a compiler that was not given the structure:
//
//     dmDeviceName     WCHAR[32]    0   (CHAR[32] in DEVMODEA)
//     dmSpecVersion    WORD        64   (A: 32)
//     dmDriverVersion  WORD        66   (A: 34)
//     dmSize           WORD        68   (A: 36)
//     dmDriverExtra    WORD        70   (A: 38)
//     dmFields         DWORD       72   (A: 40)
//     dmPosition       POINTL      76   (A: 44)  display half of a union
//     dmDisplayOrientation DWORD   84   (A: 52)
//     dmDisplayFixedOutput DWORD   88   (A: 56)
//     dmColor .. dmCollate  5 x short  92   (A: 60)
//     dmFormName       WCHAR[32]  102   (A: CHAR[32] at 70)
//     dmLogPixels      WORD       166   (A: 102)
//     dmBitsPerPel     DWORD      168   (A: 104)
//     dmPelsWidth      DWORD      172   (A: 108)
//     dmPelsHeight     DWORD      176   (A: 112)
//     dmDisplayFlags   DWORD      180   (A: 116)
//     dmDisplayFrequency DWORD    184   (A: 120)
//     dmICMMethod .. dmPanningHeight  8 x DWORD  188   (A: 124)
//     sizeof           220              (A: 156)
//
// The narrow structure is the wide one with both 32-character names
// halved, so every field after the first name sits 32 bytes earlier,
// and every one after the second 64 bytes earlier.

const DM_POSITION: u32 = 0x0000_0020;
const DM_BITSPERPEL: u32 = 0x0004_0000;
const DM_PELSWIDTH: u32 = 0x0008_0000;
const DM_PELSHEIGHT: u32 = 0x0010_0000;
const DM_DISPLAYFLAGS: u32 = 0x0020_0000;
const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;

const ENUM_CURRENT_SETTINGS: u32 = 0xFFFF_FFFF;
const ENUM_REGISTRY_SETTINGS: u32 = 0xFFFF_FFFE;

/// Where the fields this file reads and writes sit, for one width.
struct DevModeLayout {
    name_chars: usize,
    size_at: usize,
    fields_at: usize,
    position_at: usize,
    bits_at: usize,
    width_at: usize,
    height_at: usize,
    flags_at: usize,
    frequency_at: usize,
    full_size: usize,
    wide: bool,
}

const WIDE: DevModeLayout = DevModeLayout {
    name_chars: 32, size_at: 68, fields_at: 72, position_at: 76, bits_at: 168,
    width_at: 172, height_at: 176, flags_at: 180, frequency_at: 184,
    full_size: 220, wide: true,
};

const NARROW: DevModeLayout = DevModeLayout {
    name_chars: 32, size_at: 36, fields_at: 40, position_at: 44, bits_at: 104,
    width_at: 108, height_at: 112, flags_at: 116, frequency_at: 120,
    full_size: 156, wide: false,
};

/// Fills a `DEVMODE` with the current mode.
///
/// The caller sets `dmSize` (and `dmDriverExtra`) first and Windows
/// writes no further than that: older programs pass the shorter
/// structures of earlier versions. A `dmSize` too short to reach the
/// refresh rate cannot hold a display mode at all, and is refused.
/// `dmDriverExtra` comes back as zero, since there is no driver data.
unsafe fn fill_mode(mode: *mut u8, l: &DevModeLayout) -> i32 {
    unsafe {
        if mode.is_null() {
            return 0;
        }
        let size = (mode.add(l.size_at) as *const u16).read_unaligned() as usize;
        if size < l.frequency_at + 4 {
            return 0;
        }
        let size = size.min(l.full_size);
        let mut i = 0;
        while i < size {
            if i != l.size_at && i != l.size_at + 1 {
                mode.add(i).write(0);
            }
            i += 1;
        }
        for n in 0..l.name_chars.min(DEVICE_NAME.len()) {
            let c = DEVICE_NAME[n];
            if l.wide {
                (mode.add(2 * n) as *mut u16).write_unaligned(c as u16);
            } else {
                mode.add(n).write(c);
            }
        }
        // dmSpecVersion: DM_SPECVERSION, the version of the structure
        // this fills.
        (mode.add(l.size_at - 4) as *mut u16).write_unaligned(0x0401);
        let s = screen();
        let put = |at: usize, v: u32| (mode.add(at) as *mut u32).write_unaligned(v);
        put(l.fields_at, DM_POSITION | DM_BITSPERPEL | DM_PELSWIDTH
            | DM_PELSHEIGHT | DM_DISPLAYFLAGS | DM_DISPLAYFREQUENCY);
        put(l.position_at, 0);
        put(l.position_at + 4, 0);
        put(l.bits_at, BITS_PER_PIXEL);
        put(l.width_at, s[2] as u32);
        put(l.height_at, s[3] as u32);
        put(l.flags_at, 0);  // not interlaced
        put(l.frequency_at, refresh_hz());
        1
    }
}

/// The current mode is the only one, so it is the answer to "the
/// current settings", to "the settings in the registry", and to "mode
/// number 0"; mode 1 onwards is the end of the list. A program listing
/// modes - DXVK's `IDXGIOutput::GetDisplayModeList` counts up from 0
/// until this fails - gets exactly one.
unsafe fn enum_settings(wide: *const u16, narrow: *const u8, index: u32,
                        mode: *mut u8, l: &DevModeLayout) -> i32 {
    unsafe {
        if !names_display(wide, narrow) {
            return 0;
        }
        match index {
            ENUM_CURRENT_SETTINGS | ENUM_REGISTRY_SETTINGS | 0 => fill_mode(mode, l),
            _ => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplaySettingsW(
    device: *const u16, index: u32, mode: *mut u8,
) -> i32 {
    unsafe { enum_settings(device, core::ptr::null(), index, mode, &WIDE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplaySettingsA(
    device: *const u8, index: u32, mode: *mut u8,
) -> i32 {
    unsafe { enum_settings(core::ptr::null(), device, index, mode, &NARROW) }
}

/// The flags (raw modes, rotated modes) widen the list on hardware that
/// has more modes than it advertises. There is one mode either way.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplaySettingsExW(
    device: *const u16, index: u32, mode: *mut u8, _flags: u32,
) -> i32 {
    unsafe { enum_settings(device, core::ptr::null(), index, mode, &WIDE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplaySettingsExA(
    device: *const u8, index: u32, mode: *mut u8, _flags: u32,
) -> i32 {
    unsafe { enum_settings(core::ptr::null(), device, index, mode, &NARROW) }
}

const DISP_CHANGE_SUCCESSFUL: i32 = 0;
const DISP_CHANGE_BADMODE: i32 = -2;
const DISP_CHANGE_BADPARAM: i32 = -5;

/// A mode change. DXVK makes one when a swap chain goes fullscreen, and
/// again with no mode at all when it leaves, to put the registry's mode
/// back.
///
/// The mode cannot change, so: no mode (back to the registry's, which is
/// this one) succeeds; a mode equal to the current one in every field
/// its `dmFields` says is set succeeds; anything else is
/// `DISP_CHANGE_BADMODE`, which is what Windows says of a mode the
/// display cannot do. A refresh rate of 0 or 1 means "the display's
/// default" and matches. A device that is not the one display is a bad
/// parameter.
unsafe fn change_settings(wide: *const u16, narrow: *const u8, mode: *const u8,
                          l: &DevModeLayout) -> i32 {
    unsafe {
        if !names_display(wide, narrow) {
            return DISP_CHANGE_BADPARAM;
        }
        if mode.is_null() {
            return DISP_CHANGE_SUCCESSFUL;
        }
        let get = |at: usize| (mode.add(at) as *const u32).read_unaligned();
        let fields = get(l.fields_at);
        let s = screen();
        let wrong = (fields & DM_PELSWIDTH != 0 && get(l.width_at) != s[2] as u32)
            || (fields & DM_PELSHEIGHT != 0 && get(l.height_at) != s[3] as u32)
            || (fields & DM_BITSPERPEL != 0 && get(l.bits_at) != BITS_PER_PIXEL)
            || (fields & DM_DISPLAYFREQUENCY != 0
                && !matches!(get(l.frequency_at), 0 | 1)
                && get(l.frequency_at) != refresh_hz())
            || (fields & DM_POSITION != 0
                && (get(l.position_at) != 0 || get(l.position_at + 4) != 0));
        if wrong { DISP_CHANGE_BADMODE } else { DISP_CHANGE_SUCCESSFUL }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ChangeDisplaySettingsExW(
    device: *const u16, mode: *const u8, _window: Handle, _flags: u32, _param: *mut u8,
) -> i32 {
    unsafe { change_settings(device, core::ptr::null(), mode, &WIDE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ChangeDisplaySettingsExA(
    device: *const u8, mode: *const u8, _window: Handle, _flags: u32, _param: *mut u8,
) -> i32 {
    unsafe { change_settings(core::ptr::null(), device, mode, &NARROW) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ChangeDisplaySettingsW(mode: *const u8, _flags: u32) -> i32 {
    unsafe { change_settings(core::ptr::null(), core::ptr::null(), mode, &WIDE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ChangeDisplaySettingsA(mode: *const u8, _flags: u32) -> i32 {
    unsafe { change_settings(core::ptr::null(), core::ptr::null(), mode, &NARROW) }
}

// ---- display devices -------------------------------------------------
//
// `EnumDisplayDevices` lists the display adapters' outputs, and - given
// one of their names - the monitors on it. There is one of each: the
// output is the GDI device every other call here names, and the
// monitor is the screen. Their descriptions say what they are on this
// system rather than borrow a vendor's name; the hardware ID and
// registry key, which name a driver's records, are empty because there
// is no driver and no registry entry behind either.
//
// `DISPLAY_DEVICEW`: cb at 0, DeviceName WCHAR[32] at 4, DeviceString
// WCHAR[128] at 68, StateFlags at 324, DeviceID WCHAR[128] at 328,
// DeviceKey WCHAR[128] at 584 - 840 bytes. `DISPLAY_DEVICEA` is the
// same with one-byte characters: 4, 36, 164, 168, 296 - 424 bytes.

const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;
/// For a monitor the same two bits read differently: active, attached.
const DISPLAY_DEVICE_ACTIVE: u32 = 0x0000_0001;
const DISPLAY_DEVICE_ATTACHED: u32 = 0x0000_0002;

const MONITOR_NAME: &[u8] = b"\\\\.\\DISPLAY1\\Monitor0";

unsafe fn display_device(wide_name: *const u16, narrow_name: *const u8, index: u32,
                         into: *mut u8, wide: bool) -> i32 {
    unsafe {
        // DeviceID and DeviceKey are left as the zeroing leaves them.
        let (full, name_at, string_at, flags_at) = if wide {
            (840u32, 4usize, 68usize, 324usize)
        } else {
            (424, 4, 36, 164)
        };
        if into.is_null() || (into as *const u32).read_unaligned() != full || index != 0 {
            return 0;
        }
        let adapter = wide_name.is_null() && narrow_name.is_null();
        if !adapter && !names_display(wide_name, narrow_name) {
            return 0;
        }
        for i in 4..full as usize {
            into.add(i).write(0);
        }
        let put = |at: usize, text: &[u8]| {
            for (i, &c) in text.iter().enumerate() {
                if wide {
                    (into.add(at + 2 * i) as *mut u16).write_unaligned(c as u16);
                } else {
                    into.add(at + i).write(c);
                }
            }
        };
        if adapter {
            put(name_at, DEVICE_NAME);
            put(string_at, b"Muninn framebuffer");
            (into.add(flags_at) as *mut u32).write_unaligned(
                DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE);
        } else {
            put(name_at, MONITOR_NAME);
            put(string_at, b"Muninn screen");
            (into.add(flags_at) as *mut u32).write_unaligned(
                DISPLAY_DEVICE_ACTIVE | DISPLAY_DEVICE_ATTACHED);
        }
        1
    }
}

/// The display devices, by index. With no device named: the adapter's
/// outputs, of which there is the one. With an output named: its
/// monitors, of which there is the one. Index 1 onwards is the end of
/// the list, which is how a program enumerating them stops. `cb` must
/// be the structure's size.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplayDevicesA(
    device: *const u8, index: u32, into: *mut u8, _flags: u32,
) -> i32 {
    unsafe { display_device(core::ptr::null(), device, index, into, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumDisplayDevicesW(
    device: *const u16, index: u32, into: *mut u8, _flags: u32,
) -> i32 {
    unsafe { display_device(device, core::ptr::null(), index, into, true) }
}

// ---- display configuration -------------------------------------------
//
// The CCD calls describe a display as paths from an adapter's sources to
// monitor targets, with a mode at each end, and Windows answers them
// from the WDDM display driver. Muninn could describe the source end of
// its one path truly - \\.\DISPLAY1, the panel's size at the origin,
// 32 bits a pixel - but not the target end: a target mode is the video
// signal (pixel clock, horizontal rate, total size with blanking), and
// nothing here reads that from the panel or the display engine. Every
// active path Windows reports carries a target mode, and Unity reads
// `modes[targetInfo.modeInfoIdx]` without checking the index - so a path
// with no target mode would send it off the end of the array, and a
// made-up signal would be a lie it acted on. So these give Windows'
// answer for a system without a WDDM driver, which is the truth here:
// ERROR_NOT_SUPPORTED. Unity and DXVK both fall back to the monitor and
// GDI calls above, which carry everything either needs; DXVK says so in
// its log ("Found monitors not associated with any adapter, using
// fallback" - its adapter has no LUID a path could name). A flag word
// that is none of the documented ones, or a missing out-pointer, is
// ERROR_INVALID_PARAMETER first, as documented. Each returns a Win32
// error code as a `LONG`.

const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_INVALID_PARAMETER: i32 = 87;

/// QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS or QDC_DATABASE_CURRENT, with
/// any of QDC_VIRTUAL_MODE_AWARE, QDC_INCLUDE_HMD and
/// QDC_VIRTUAL_REFRESH_RATE_AWARE.
fn query_flags_ok(flags: u32) -> bool {
    matches!(flags & 0x7, 1 | 2 | 4) && flags & !0x77 == 0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDisplayConfigBufferSizes(
    flags: u32, paths: *mut u32, modes: *mut u32,
) -> i32 {
    if !query_flags_ok(flags) || paths.is_null() || modes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "win64" fn QueryDisplayConfig(
    flags: u32, path_count: *mut u32, _paths: *mut u8, mode_count: *mut u32,
    _modes: *mut u8, _topology: *mut u32,
) -> i32 {
    if !query_flags_ok(flags) || path_count.is_null() || mode_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "win64" fn DisplayConfigGetDeviceInfo(header: *mut u8) -> i32 {
    if header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}
