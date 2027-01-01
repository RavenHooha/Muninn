//! The display, a Unity window's sizes, the Windows and Fonts
//! directories, and low-level hooks - what Monsters & Memories asked for
//! on the 2026-12-24 boot that opened its window at 1x1.
//!
//! The window sequence is the one UnityPlayer.dll makes, read off its
//! code: it holds the resolution it wants within the virtual screen
//! (`GetSystemMetrics(SM_CXVIRTUALSCREEN)`, which was 0 here, so it asked
//! for a 1x1 window), then reads the window's placement, the monitor's
//! rectangle, sets the style, adjusts the rectangle for it and
//! `SetWindowPos`es the window to that size with SWP_SHOWWINDOW - and
//! takes its size from the WM_SIZE that follows. Every number is worked
//! out from the screen this runs on, so it holds on the laptop's panel
//! and in the emulator alike.

use core::ffi::c_void;

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq, Handle};

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    proc_: extern "system" fn(Handle, u32, usize, isize) -> isize,
    extra_class: i32,
    extra_window: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u16,
    class_name: *const u16,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn UnregisterClassW(name: *const u16, instance: Handle) -> i32;
    fn CreateWindowExW(
        extended: u32, class_name: *const u16, window_name: *const u16, style: u32,
        x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
        instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn IsWindowVisible(window: Handle) -> i32;
    fn SetWindowPos(window: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn MoveWindow(window: Handle, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    fn GetClientRect(window: Handle, into: *mut Rect) -> i32;
    fn GetWindowRect(window: Handle, into: *mut Rect) -> i32;
    fn GetWindowLongW(window: Handle, index: i32) -> i32;
    fn SetWindowLongW(window: Handle, index: i32, value: i32) -> i32;
    fn GetWindowPlacement(window: Handle, placement: *mut u32) -> i32;
    fn SetWindowPlacement(window: Handle, placement: *const u32) -> i32;
    fn AdjustWindowRectExForDpi(rect: *mut Rect, style: u32, menu: i32, extended: u32, dpi: u32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn MonitorFromWindow(window: Handle, flags: u32) -> Handle;
    fn GetMonitorInfoW(monitor: Handle, info: *mut u32) -> i32;
    fn EnumDisplaySettingsW(device: *const u16, index: u32, mode: *mut u8) -> i32;
    fn ChangeDisplaySettingsExW(device: *const u16, mode: *const u8, window: Handle, flags: u32, param: *mut c_void) -> i32;
    fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
    fn QueryDisplayConfig(flags: u32, paths: *mut u32, path_info: *mut u8, modes: *mut u32,
                          mode_info: *mut u8, topology: *mut u32) -> i32;
    fn DisplayConfigGetDeviceInfo(header: *mut u8) -> i32;
    fn SetWindowsHookExW(kind: i32, proc_: *const c_void, module: Handle, thread: u32) -> Handle;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
    fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetCurrentThreadId() -> u32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetSystemWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetSystemDirectoryA(into: *mut u8, room: u32) -> u32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn FindFirstFileW(name: *const u16, data: *mut u8) -> Handle;
    fn FindNextFileW(find: Handle, data: *mut u8) -> i32;
    fn FindClose(find: Handle) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(file: Handle, buffer: *mut u8, n: u32, read: *mut u32, ov: *mut usize) -> i32;
    fn CloseHandle(h: Handle) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: Handle, path: *mut *mut u16) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemFree(p: *mut c_void);
}

const WM_MOVE: u32 = 0x0003;
const WM_SIZE: u32 = 0x0005;
const WM_SHOWWINDOW: u32 = 0x0018;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_WINDOWPOSCHANGING: u32 = 0x0046;
const WM_WINDOWPOSCHANGED: u32 = 0x0047;

const GWL_STYLE: i32 = -16;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
/// The windowed style Unity sets: WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX.
const UNITY_WINDOWED: u32 = 0x00CA_0000;
const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_FRAMECHANGED: u32 = 0x0020;
/// What Unity passes: SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOCOPYBITS.
const UNITY_SWP: u32 = 0x0150;
const SWP_NOCLIENTSIZE: u32 = 0x0800;

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;
const ERROR_GLOBAL_ONLY_HOOK: u32 = 1429;

pub fn run() {
    section(b"the display, a Unity window's sizes, the Windows and Fonts folders, hooks");
    unsafe {
        metrics();
        unity_window();
        modes();
        display_config();
        windows_and_fonts();
        hooks();
    }
}

// ---- what the procedure heard ---------------------------------------------

/// Messages in the order the window procedure was sent them, with the
/// size each carried where it carries one (WM_SIZE's lParam, a
/// WINDOWPOS's cx and cy).
static mut HEARD: [(u32, i32, i32); 32] = [(0, 0, 0); 32];
static mut HEARD_N: usize = 0;
/// The smallest size the procedure answers WM_GETMINMAXINFO with, as
/// Unity's does (128 by 128); zero leaves the default alone.
static mut MIN_TRACK: i32 = 0;

fn forget() {
    unsafe { HEARD_N = 0 };
}

fn heard() -> &'static [(u32, i32, i32)] {
    unsafe { core::slice::from_raw_parts(&raw const HEARD as *const (u32, i32, i32), HEARD_N) }
}

fn messages_are(want: &[u32]) -> bool {
    let got = heard();
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.0 == *w)
}

extern "system" fn sizing(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        let (a, b) = match message {
            WM_SIZE => ((lparam & 0xFFFF) as i32, ((lparam >> 16) & 0xFFFF) as i32),
            WM_WINDOWPOSCHANGING | WM_WINDOWPOSCHANGED => {
                let p = lparam as *const i32;
                (p.add(6).read_unaligned(), p.add(7).read_unaligned())
            }
            WM_SHOWWINDOW => (wparam as i32, 0),
            _ => (0, 0),
        };
        if matches!(message, WM_MOVE | WM_SIZE | WM_SHOWWINDOW | WM_GETMINMAXINFO
                             | WM_WINDOWPOSCHANGING | WM_WINDOWPOSCHANGED)
            && HEARD_N < 32
        {
            (*(&raw mut HEARD))[HEARD_N] = (message, a, b);
            HEARD_N += 1;
        }
        if message == WM_GETMINMAXINFO && MIN_TRACK > 0 {
            let p = lparam as *mut i32;
            p.add(6).write_unaligned(MIN_TRACK);
            p.add(7).write_unaligned(MIN_TRACK);
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

fn size_of(window: Handle) -> (i32, i32) {
    let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(window, &mut r) };
    (r.right - r.left, r.bottom - r.top)
}

fn last_size() -> Option<(i32, i32)> {
    heard().iter().rev().find(|m| m.0 == WM_SIZE).map(|m| (m.1, m.2))
}

fn sizes_heard() -> usize {
    heard().iter().filter(|m| m.0 == WM_SIZE).count()
}

// ---- the metrics ---------------------------------------------------------

unsafe fn metrics() {
    unsafe {
        let (sw, sh) = (GetSystemMetrics(0), GetSystemMetrics(1));
        check(sw > 0 && sh > 0, b"SM_CXSCREEN and SM_CYSCREEN are the panel's size");
        check(GetSystemMetrics(76) == 0 && GetSystemMetrics(77) == 0
                  && GetSystemMetrics(78) == sw && GetSystemMetrics(79) == sh,
              b"the virtual screen is the one monitor, at the origin - SM_CXVIRTUALSCREEN was 0");
        check(GetSystemMetrics(80) == 1 && GetSystemMetrics(81) == 1,
              b"SM_CMONITORS is 1, and SM_SAMEDISPLAYFORMAT is TRUE");
        check(GetSystemMetrics(61) == sw && GetSystemMetrics(62) == sh
                  && GetSystemMetrics(59) == sw && GetSystemMetrics(60) == sh
                  && GetSystemMetrics(16) == sw && GetSystemMetrics(17) == sh,
              b"maximized, largest dragged and full-screen client sizes are the screen: no frame");
        let (min_w, min_h) = (GetSystemMetrics(34), GetSystemMetrics(35));
        check(min_w > 0 && min_h > 0 && min_w <= sw && min_h <= sh,
              b"SM_CXMINTRACK and SM_CYMINTRACK: a window's smallest size, within the screen");
        // Unity's own arithmetic, at 0x180ef22e4 in UnityPlayer.dll:
        // the size wanted, held within the virtual screen, at least 1.
        let want = (1280, 720);
        let held = (want.0.min(GetSystemMetrics(78)).max(1), want.1.min(GetSystemMetrics(79)).max(1));
        check_val(held == (want.0.min(sw), want.1.min(sh)),
                  b"Unity's clamp leaves -screen-width 1280 -screen-height 720 as asked (within the panel)",
                  ((held.0 as u64) << 32) | held.1 as u64);
    }
}

// ---- a Unity window, sized ------------------------------------------------

unsafe fn unity_window() {
    unsafe {
        let instance = GetModuleHandleW(core::ptr::null());
        let name = w!("ApiTestUnityWindow");
        let class = WndClassW {
            style: 0, proc_: sizing, extra_class: 0, extra_window: 0, instance,
            icon: core::ptr::null_mut(), cursor: core::ptr::null_mut(),
            background: core::ptr::null_mut(), menu_name: core::ptr::null(),
            class_name: name.as_ptr(),
        };
        if !check(RegisterClassW(&class) != 0, b"a window class like UnityWndClass registers") {
            return;
        }
        // Made hidden at 320x240, as Unity makes its window.
        forget();
        let window = CreateWindowExW(0, name.as_ptr(), w!("Monsters").as_ptr(), WS_OVERLAPPEDWINDOW,
                                     CW_USEDEFAULT, CW_USEDEFAULT, 320, 240,
                                     core::ptr::null_mut(), core::ptr::null_mut(),
                                     instance, core::ptr::null_mut());
        if !check(!window.is_null(), b"CreateWindowExW makes it, hidden, at 320x240") {
            return;
        }
        check(size_of(window) == (320, 240), b"GetClientRect is 320x240");
        check(IsWindowVisible(window) == 0 && GetWindowLongW(window, GWL_STYLE) as u32 & WS_VISIBLE == 0,
              b"it is not visible, and its style says so");
        check(heard().iter().all(|m| m.0 != WM_SIZE), b"a hidden window has not been sent WM_SIZE");

        // Unity reads the placement first, and restores a maximized
        // window before it sizes it.
        let mut place = [0u32; 11];
        place[0] = 44;
        check(GetWindowPlacement(window, place.as_mut_ptr()) != 0 && place[2] == 1
                  && place[9] as i32 - place[7] as i32 == 320 && place[10] as i32 - place[8] as i32 == 240,
              b"GetWindowPlacement: SW_SHOWNORMAL, and the normal rectangle is the window's");

        // The monitor it is on, and that monitor's rectangle.
        let monitor = MonitorFromWindow(window, 2);
        let mut info = [0u32; 10];
        info[0] = 40;
        let (sw, sh) = (GetSystemMetrics(0), GetSystemMetrics(1));
        check(GetMonitorInfoW(monitor, info.as_mut_ptr()) != 0
                  && info[1..5] == [0, 0, sw as u32, sh as u32],
              b"MonitorFromWindow(MONITOR_DEFAULTTONEAREST) and GetMonitorInfoW: the panel at the origin");

        // The windowed style, the rectangle adjusted for it, and the size.
        SetWindowLongW(window, GWL_STYLE, UNITY_WINDOWED as i32);
        let (want_w, want_h) = (1280.min(GetSystemMetrics(78)) / 2, 720.min(GetSystemMetrics(79)) / 2);
        let mut r = Rect { left: 0, top: 0, right: want_w, bottom: want_h };
        check(AdjustWindowRectExForDpi(&mut r, UNITY_WINDOWED, 0, 0, 96) != 0
                  && r == Rect { left: 0, top: 0, right: want_w, bottom: want_h },
              b"AdjustWindowRectExForDpi gives the rectangle back: a window here has no frame");
        let x = (sw - want_w) / 2;
        let y = (sh - want_h) / 2;
        forget();
        check(SetWindowPos(window, core::ptr::null_mut(), x, y, want_w, want_h, UNITY_SWP) != 0,
              b"SetWindowPos to the size, SWP_SHOWWINDOW, as Unity sizes its window");
        check_val(size_of(window) == (want_w, want_h), b"GetClientRect is the size asked for",
                  ((size_of(window).0 as u64) << 32) | size_of(window).1 as u64);
        check(IsWindowVisible(window) != 0 && GetWindowLongW(window, GWL_STYLE) as u32 & WS_VISIBLE != 0,
              b"SWP_SHOWWINDOW showed it, and WS_VISIBLE is in its style");
        check(messages_are(&[WM_WINDOWPOSCHANGING, WM_GETMINMAXINFO, WM_WINDOWPOSCHANGED, WM_MOVE, WM_SIZE]),
              b"the procedure heard WINDOWPOSCHANGING, GETMINMAXINFO, WINDOWPOSCHANGED, MOVE, SIZE, in that order");
        check(last_size() == Some((want_w, want_h)) && sizes_heard() == 1,
              b"one WM_SIZE, carrying the new client size - what Unity takes its resolution from");

        // Shown again: nothing happens, and the answer is "it was visible".
        forget();
        check(ShowWindow(window, 1) != 0 && heard().is_empty(),
              b"ShowWindow on a visible window returns nonzero and sends nothing - one 'shown', not two");
        forget();
        check(ShowWindow(window, 0) != 0 && IsWindowVisible(window) == 0,
              b"ShowWindow(SW_HIDE) hides it and says it was visible");
        check(messages_are(&[WM_SHOWWINDOW, WM_WINDOWPOSCHANGING, WM_WINDOWPOSCHANGED])
                  && heard()[0].1 == 0,
              b"hiding sends WM_SHOWWINDOW(FALSE) and the position change, no WM_SIZE");
        forget();
        check(ShowWindow(window, 5) == 0 && IsWindowVisible(window) != 0,
              b"ShowWindow(SW_SHOW) shows it and says it was hidden");
        check(messages_are(&[WM_SHOWWINDOW, WM_WINDOWPOSCHANGING, WM_WINDOWPOSCHANGED])
                  && heard()[0].1 == 1,
              b"showing sends WM_SHOWWINDOW(TRUE) and the position change, no WM_SIZE: it was sized before");

        // The same size again changes nothing the client can see.
        forget();
        SetWindowPos(window, core::ptr::null_mut(), 0, 0, want_w, want_h, SWP_NOMOVE | SWP_NOZORDER);
        let changed = heard().iter().find(|m| m.0 == WM_WINDOWPOSCHANGED).is_some();
        check(changed && sizes_heard() == 0, b"SetWindowPos to the size it has: WINDOWPOSCHANGED, no WM_SIZE");
        forget();
        SetWindowPos(window, core::ptr::null_mut(), 0, 0, 0, 0,
                     SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED);
        check(sizes_heard() == 0 && size_of(window) == (want_w, want_h),
              b"SWP_FRAMECHANGED with SWP_NOSIZE: the size stays and no WM_SIZE");

        // Too small: the procedure's WM_GETMINMAXINFO answer holds it,
        // as Unity's 128x128 floor does.
        MIN_TRACK = 128;
        forget();
        SetWindowPos(window, core::ptr::null_mut(), 0, 0, 1, 1, SWP_NOMOVE | SWP_NOZORDER);
        check_val(size_of(window) == (128, 128) && last_size() == Some((128, 128)),
                  b"SetWindowPos to 1x1 is held at the procedure's minimum track size, 128x128",
                  ((size_of(window).0 as u64) << 32) | size_of(window).1 as u64);
        MIN_TRACK = 0;
        forget();
        check(MoveWindow(window, x, y, want_w, want_h, 1) != 0 && size_of(window) == (want_w, want_h)
                  && last_size() == Some((want_w, want_h)),
              b"MoveWindow back to the size: GetClientRect and WM_SIZE agree");
        let mut wr = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(window, &mut wr);
        check(wr.right - wr.left == want_w && wr.bottom - wr.top == want_h,
              b"GetWindowRect is the same size: no frame");
        check(GetWindowPlacement(window, place.as_mut_ptr()) != 0
                  && place[9] as i32 - place[7] as i32 == want_w,
              b"GetWindowPlacement follows the new size");
        place[0] = 0;
        set_last_error(0);
        check(SetWindowPlacement(window, place.as_ptr()) == 0 && last_error() == ERROR_INVALID_PARAMETER,
              b"SetWindowPlacement without its length fails with ERROR_INVALID_PARAMETER");

        check(DestroyWindow(window) != 0, b"and the window goes");
        UnregisterClassW(name.as_ptr(), instance);
        let _ = SWP_NOCLIENTSIZE;
    }
}

// ---- the mode --------------------------------------------------------------

unsafe fn modes() {
    unsafe {
        // DEVMODEW: dmSize at 68, dmFields at 72, width 172, height 176,
        // frequency 184.
        let mut mode = [0u8; 220];
        mode[68] = 220;
        let ok = EnumDisplaySettingsW(core::ptr::null(), 0xFFFF_FFFF, mode.as_mut_ptr());
        let at = |o: usize| u32::from_le_bytes([mode[o], mode[o + 1], mode[o + 2], mode[o + 3]]);
        let (w, h, hz) = (at(172), at(176), at(184));
        check(ok != 0 && w == GetSystemMetrics(0) as u32 && h == GetSystemMetrics(1) as u32,
              b"EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS) is the panel's mode");
        check_val(hz >= 1, b"its frequency: the measured rate, or 1 (the hardware's default) where none was measured",
                  hz as u64);
        check(ChangeDisplaySettingsExW(core::ptr::null(), mode.as_ptr(), core::ptr::null_mut(), 0,
                                       core::ptr::null_mut()) == 0,
              b"ChangeDisplaySettingsExW to that same mode succeeds");
        let wrong = if hz == 1 { 2 } else { hz + 1 };
        mode[184..188].copy_from_slice(&wrong.to_le_bytes());
        check(ChangeDisplaySettingsExW(core::ptr::null(), mode.as_ptr(), core::ptr::null_mut(), 0,
                                       core::ptr::null_mut()) == -2,
              b"to another refresh rate is DISP_CHANGE_BADMODE");
    }
}

// ---- the display configuration ----------------------------------------------

unsafe fn display_config() {
    unsafe {
        let (mut paths, mut modes) = (9u32, 9u32);
        check(GetDisplayConfigBufferSizes(2, &mut paths, &mut modes) == ERROR_NOT_SUPPORTED as i32,
              b"GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS): ERROR_NOT_SUPPORTED - no WDDM driver to describe the target's signal");
        check(GetDisplayConfigBufferSizes(0, &mut paths, &mut modes) == ERROR_INVALID_PARAMETER as i32
                  && GetDisplayConfigBufferSizes(2, core::ptr::null_mut(), &mut modes) == ERROR_INVALID_PARAMETER as i32,
              b"no flags, or no out-pointer: ERROR_INVALID_PARAMETER first");
        let mut buf = [0u8; 256];
        check(QueryDisplayConfig(4, &mut paths, buf.as_mut_ptr(), &mut modes, buf.as_mut_ptr(), core::ptr::null_mut())
                  == ERROR_NOT_SUPPORTED as i32,
              b"QueryDisplayConfig(QDC_DATABASE_CURRENT), as Unity asks: ERROR_NOT_SUPPORTED");
        buf[0..4].copy_from_slice(&1u32.to_le_bytes());
        buf[4..8].copy_from_slice(&84u32.to_le_bytes());
        check(DisplayConfigGetDeviceInfo(buf.as_mut_ptr()) == ERROR_NOT_SUPPORTED as i32
                  && DisplayConfigGetDeviceInfo(core::ptr::null_mut()) == ERROR_INVALID_PARAMETER as i32,
              b"DisplayConfigGetDeviceInfo: ERROR_NOT_SUPPORTED, and ERROR_INVALID_PARAMETER for no header");
    }
}

// ---- the Windows directory and its fonts -------------------------------------

const FOLDER_WINDOWS: Guid = Guid { data1: 0xF38BF404, data2: 0x1D43, data3: 0x42F2,
                                    data4: [0x93, 0x05, 0x67, 0xDE, 0x0B, 0x28, 0xFC, 0x23] };
const FOLDER_FONTS: Guid = Guid { data1: 0xFD228CB7, data2: 0xAE11, data3: 0x4AE3,
                                  data4: [0x86, 0x4C, 0x16, 0xF3, 0x91, 0x0A, 0xB8, 0xFE] };
const FOLDER_SYSTEM: Guid = Guid { data1: 0x1AC14E77, data2: 0x02E7, data3: 0x4E5D,
                                   data4: [0xB7, 0x44, 0x2E, 0xB1, 0xAE, 0x51, 0x98, 0xB7] };

/// A known folder's path into `into`, NUL-terminated; its length, or
/// None with the HRESULT.
unsafe fn folder(id: &Guid, flags: u32, into: &mut [u16; 260]) -> Result<usize, i32> {
    unsafe {
        let mut path: *mut u16 = core::ptr::null_mut();
        let r = SHGetKnownFolderPath(id, flags, core::ptr::null_mut(), &mut path);
        if r != 0 {
            return Err(r);
        }
        let mut n = 0;
        while n < 259 && *path.add(n) != 0 {
            into[n] = *path.add(n);
            n += 1;
        }
        into[n] = 0;
        CoTaskMemFree(path as *mut c_void);
        Ok(n)
    }
}

fn same(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

unsafe fn windows_and_fonts() {
    unsafe {
        const KF_FLAG_DONT_VERIFY: u32 = 0x4000;
        let mut windir = [0u16; 260];
        let n = GetWindowsDirectoryW(windir.as_mut_ptr(), 260) as usize;
        let tree = GetFileAttributesW(w!("C:\\Windows").as_ptr());
        let tree = tree != u32::MAX && tree & 0x10 != 0;
        if tree {
            check(wide_eq(windir.as_ptr(), "C:\\Windows"),
                  b"the laptop's Windows tree is visible, so GetWindowsDirectoryW is C:\\Windows");
        } else {
            check(wide_eq(windir.as_ptr(), "C:\\"),
                  b"no Windows tree is visible, so GetWindowsDirectoryW is the root, C:\\");
        }
        let mut other = [0u16; 260];
        let m = GetSystemWindowsDirectoryW(other.as_mut_ptr(), 260) as usize;
        check(m == n && same(&other[..m], &windir[..n]), b"GetSystemWindowsDirectoryW says the same");
        let m = GetEnvironmentVariableW(w!("windir").as_ptr(), other.as_mut_ptr(), 260) as usize;
        check(m == n && same(&other[..m], &windir[..n]), b"%windir% says the same");
        let m = GetEnvironmentVariableW(w!("SystemRoot").as_ptr(), other.as_mut_ptr(), 260) as usize;
        check(m == n && same(&other[..m], &windir[..n]), b"%SystemRoot% says the same");
        let r = folder(&FOLDER_WINDOWS, KF_FLAG_DONT_VERIFY, &mut other);
        check(matches!(r, Ok(m) if same(&other[..m], &windir[..n])), b"FOLDERID_Windows says the same");
        let mut sys = [0u8; 16];
        let s = GetSystemDirectoryA(sys.as_mut_ptr(), 16);
        let r = folder(&FOLDER_SYSTEM, KF_FLAG_DONT_VERIFY, &mut other);
        check(s == 3 && &sys[..4] == b"C:\\\0" && matches!(r, Ok(3)) && wide_eq(other.as_ptr(), "C:\\"),
              b"the system directory and FOLDERID_System are C:\\, where Muninn's own libraries are - not System32");

        // The fonts: the Windows directory's Fonts, which is how Unity
        // finds them (GetWindowsDirectoryW + "Fonts").
        let r = folder(&FOLDER_FONTS, KF_FLAG_DONT_VERIFY, &mut other);
        let mut want = [0u16; 260];
        want[..n].copy_from_slice(&windir[..n]);
        let mut k = n;
        if k > 0 && want[k - 1] != b'\\' as u16 {
            want[k] = b'\\' as u16;
            k += 1;
        }
        for c in "Fonts".bytes() {
            want[k] = c as u16;
            k += 1;
        }
        check(matches!(r, Ok(m) if same(&other[..m], &want[..k])),
              b"FOLDERID_Fonts is the Windows directory's Fonts");
        if !tree {
            // The stick's own Fonts folder, where it carries one: the
            // fonts GDI and DirectWrite draw with when there are no
            // others. A stick without is a machine without fonts.
            let there = GetFileAttributesW(want.as_ptr()) != u32::MAX;
            let r = folder(&FOLDER_FONTS, 0, &mut other);
            if there {
                check(matches!(r, Ok(m) if same(&other[..m], &want[..k])),
                      b"  and with no Windows tree it is the stick's own, which is there");
            } else {
                check(r == Err(0x8007_0002u32 as i32),
                      b"  and with no Windows tree and none on the stick it is not there: HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)");
            }
            return;
        }
        // On the laptop: a real font, found and read, read-only.
        let pattern = w!("C:\\Windows\\Fonts\\*.ttf");
        let mut data = [0u8; 592];
        let find = FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr());
        if !check(find as isize != -1, b"FindFirstFileW(C:\\Windows\\Fonts\\*.ttf) finds the laptop's fonts") {
            return;
        }
        let mut seen = 1;
        while seen < 4096 && FindNextFileW(find, data.as_mut_ptr()) != 0 {
            seen += 1;
        }
        FindClose(find);
        check_val(seen > 1, b"  more than one", seen);
        let arial = w!("C:\\Windows\\Fonts\\arial.ttf");
        let h = CreateFileW(arial.as_ptr(), 0x8000_0000, 1, core::ptr::null_mut(), 3, 0, core::ptr::null_mut());
        if check(h as isize != -1, b"arial.ttf - the face Unity's legacy UI falls back to - opens for reading") {
            let mut head = [0u8; 4];
            let mut got = 0u32;
            let ok = ReadFile(h, head.as_mut_ptr(), 4, &mut got, core::ptr::null_mut());
            check(ok != 0 && got == 4 && head == [0, 1, 0, 0],
                  b"  and begins with the TrueType version, 0x00010000: it is read, not refused");
            CloseHandle(h);
        }
    }
}

// ---- low-level hooks -----------------------------------------------------------

extern "system" fn quiet_hook(code: i32, wparam: usize, lparam: isize) -> isize {
    unsafe { CallNextHookEx(core::ptr::null_mut(), code, wparam, lparam) }
}

unsafe fn hooks() {
    unsafe {
        let me = GetCurrentThreadId();
        let keyboard = SetWindowsHookExW(13, quiet_hook as *const c_void, GetModuleHandleW(core::ptr::null()), 0);
        check(!keyboard.is_null(), b"SetWindowsHookExW(WH_KEYBOARD_LL) installs - the game's InjectedInputMonitor");
        let mouse = SetWindowsHookExW(14, quiet_hook as *const c_void, core::ptr::null_mut(), 0);
        check(!mouse.is_null() && mouse != keyboard, b"SetWindowsHookExW(WH_MOUSE_LL) installs, a different hook");
        check(CallNextHookEx(keyboard, 0, 0x100, 0) == 0,
              b"CallNextHookEx with no chain running is the end of the chain: 0");
        set_last_error(0);
        check(SetWindowsHookExW(13, quiet_hook as *const c_void, core::ptr::null_mut(), me).is_null()
                  && last_error() == ERROR_GLOBAL_ONLY_HOOK,
              b"a low-level hook for one thread fails with ERROR_GLOBAL_ONLY_HOOK");
        set_last_error(0);
        check(SetWindowsHookExW(13, core::ptr::null(), core::ptr::null_mut(), 0).is_null()
                  && last_error() == ERROR_INVALID_FILTER_PROC,
              b"no procedure fails with ERROR_INVALID_FILTER_PROC");
        set_last_error(0);
        check(SetWindowsHookExW(2, quiet_hook as *const c_void, core::ptr::null_mut(), me).is_null()
                  && last_error() == ERROR_NOT_SUPPORTED,
              b"WH_KEYBOARD, a thread hook, is refused with ERROR_NOT_SUPPORTED");
        set_last_error(0);
        const ERROR_INVALID_HOOK_FILTER: u32 = 1426;
        check(SetWindowsHookExW(99, quiet_hook as *const c_void, core::ptr::null_mut(), 0).is_null()
                  && last_error() == ERROR_INVALID_HOOK_FILTER,
              b"a kind of hook that does not exist is ERROR_INVALID_HOOK_FILTER");
        check(UnhookWindowsHookEx(keyboard) != 0 && UnhookWindowsHookEx(mouse) != 0,
              b"UnhookWindowsHookEx takes both out");
        set_last_error(0);
        check(UnhookWindowsHookEx(keyboard) == 0 && last_error() == ERROR_INVALID_HOOK_HANDLE,
              b"and a second time fails with ERROR_INVALID_HOOK_HANDLE");
    }
}
