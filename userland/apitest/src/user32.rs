//! `user32`: windows and messages, DPI, the system's preferences, the
//! display devices, the keyboard layout, raw input, the cursor, and the
//! calls that refuse.
//!
//! Every window made here is small, made and destroyed within its own
//! group of checks, and never waited on: messages are only ever peeked,
//! so nothing here can block for input that will not come. A message box
//! or a dialog that opened would wait for a person, so those are only
//! called in the ways that fail before anything is shown.

use core::ffi::c_void;

use crate::{check, check_val, last_error, section, set_last_error, wide_eq, Handle};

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

#[repr(C)]
#[derive(Clone, Copy)]
struct Msg {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct RawInputDevice {
    page: u16,
    usage: u16,
    flags: u32,
    target: Handle,
}

#[repr(C)]
struct TrackMouse {
    size: u32,
    flags: u32,
    window: Handle,
    hover_ms: u32,
}

type EnumProc = extern "system" fn(Handle, isize) -> i32;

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
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn GetClientRect(window: Handle, into: *mut Rect) -> i32;
    fn InvalidateRect(window: Handle, rect: *const Rect, erase: i32) -> i32;
    fn ValidateRect(window: Handle, rect: *const Rect) -> i32;
    fn PeekMessageW(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn PostQuitMessage(code: i32);
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SendMessageTimeoutA(
        window: Handle, message: u32, wparam: usize, lparam: isize,
        flags: u32, timeout: u32, result: *mut usize,
    ) -> isize;
    fn GetActiveWindow() -> Handle;
    fn GetMessageExtraInfo() -> isize;
    fn EnumWindows(callback: EnumProc, data: isize) -> i32;

    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: i32, extended: u32) -> i32;
    fn AdjustWindowRectExForDpi(rect: *mut Rect, style: u32, menu: i32, extended: u32, dpi: u32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn GetDpiForWindow(window: Handle) -> u32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
    fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    fn AreDpiAwarenessContextsEqual(a: isize, b: isize) -> i32;
    fn GetAwarenessFromDpiAwarenessContext(context: isize) -> i32;
    fn IsValidDpiAwarenessContext(context: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn IsProcessDPIAware() -> i32;

    fn SystemParametersInfoW(action: u32, param: u32, data: *mut c_void, flags: u32) -> i32;
    fn SystemParametersInfoA(action: u32, param: u32, data: *mut c_void, flags: u32) -> i32;
    fn MonitorFromWindow(window: Handle, flags: u32) -> Handle;
    fn GetMonitorInfoW(monitor: Handle, info: *mut u8) -> i32;
    fn EnumDisplayDevicesA(device: *const u8, index: u32, into: *mut u8, flags: u32) -> i32;

    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn LoadImageW(instance: Handle, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle;
    fn DestroyCursor(cursor: Handle) -> i32;

    fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
    fn MapVirtualKeyA(code: u32, kind: u32) -> u32;
    fn MapVirtualKeyExA(code: u32, kind: u32, layout: Handle) -> u32;
    fn ToUnicode(vk: u32, scan: u32, state: *const u8, into: *mut u16, room: i32, flags: u32) -> i32;
    fn GetKeyNameTextW(lparam: i32, into: *mut u16, room: i32) -> i32;
    fn GetKeyboardLayoutNameW(into: *mut u16) -> i32;
    fn GetKeyState(vk: i32) -> i16;
    fn GetAsyncKeyState(vk: i32) -> i16;

    fn RegisterRawInputDevices(devices: *const RawInputDevice, count: u32, size: u32) -> i32;
    fn GetRawInputDeviceList(list: *mut u8, count: *mut u32, size: u32) -> u32;
    fn GetRawInputDeviceInfoW(device: Handle, command: u32, into: *mut u8, size: *mut u32) -> u32;
    fn GetRawInputData(handle: isize, command: u32, into: *mut u8, size: *mut u32, header: u32) -> u32;
    fn GetRawInputBuffer(into: *mut u8, size: *mut u32, header: u32) -> u32;

    fn TrackMouseEvent(track: *mut TrackMouse) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetCursorPos(point: *mut i32) -> i32;
    fn ClipCursor(rect: *const Rect) -> i32;
    fn GetClipCursor(rect: *mut Rect) -> i32;

    fn AllowSetForegroundWindow(process: u32) -> i32;
    fn GetThreadDesktop(thread: u32) -> Handle;
    fn GetUserObjectInformationA(object: Handle, index: i32, into: *mut u8, size: u32, needed: *mut u32) -> i32;
    fn OpenClipboard(owner: Handle) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, data: Handle) -> Handle;
    fn CloseClipboard() -> i32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn MessageBoxW(parent: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn DialogBoxParamW(instance: Handle, name: *const u16, parent: Handle, proc_: usize, param: isize) -> isize;
    fn SendDlgItemMessageW(window: Handle, id: i32, message: u32, wparam: usize, lparam: isize) -> isize;
    fn RegisterDeviceNotificationW(recipient: Handle, filter: *const u8, flags: u32) -> Handle;
    fn UnregisterDeviceNotification(handle: Handle) -> i32;

    fn EnableMouseInPointer(enable: i32) -> i32;
    fn IsMouseInPointerEnabled() -> i32;
    fn GetPointerDevices(count: *mut u32, devices: *mut u8) -> i32;
    fn GetPointerType(id: u32, kind: *mut u32) -> i32;
    fn GetPointerInfo(id: u32, info: *mut u8) -> i32;
    fn GetPointerTouchInfo(id: u32, info: *mut u8) -> i32;
    fn GetPointerTouchInfoHistory(id: u32, count: *mut u32, info: *mut u8) -> i32;
    fn GetPointerPenInfo(id: u32, info: *mut u8) -> i32;
    fn GetPointerPenInfoHistory(id: u32, count: *mut u32, info: *mut u8) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetCurrentThreadId() -> u32;
}

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_CURSOR_HANDLE: u32 = 1402;
const ERROR_CANNOT_FIND_WND_CLASS: u32 = 1407;
const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;
const ERROR_CLASS_HAS_WINDOWS: u32 = 1412;
const ERROR_CONTROL_ID_NOT_FOUND: u32 = 1421;
const ERROR_INVALID_MSGBOX_STYLE: u32 = 1438;
const ERROR_INVALID_SPI_VALUE: u32 = 1439;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;

const PM_REMOVE: u32 = 1;
const WM_PAINT: u32 = 0x000F;
const WM_QUIT: u32 = 0x0012;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_PRIVATE: u32 = 0x8001;  // WM_APP + 1
const PRIVATE_ANSWER: isize = 0x5A5A;

/// A handle that is no window, cursor or device: small, and carrying
/// none of the tags user32's handles carry.
const BOGUS: Handle = 0x1234 as Handle;

// ---- a window procedure that remembers -------------------------------

static mut SEEN: (usize, u32, usize, isize) = (0, 0, 0, 0);

extern "system" fn remembering(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    if message == WM_PRIVATE {
        unsafe { SEEN = (window as usize, message, wparam, lparam) };
        return PRIVATE_ANSWER;
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

static mut ENUM_FOUND: usize = 0;
static mut ENUM_COUNT: u32 = 0;

extern "system" fn counting(window: Handle, want: isize) -> i32 {
    unsafe {
        ENUM_COUNT += 1;
        if window as isize == want {
            ENUM_FOUND = window as usize;
        }
    }
    1
}

extern "system" fn stopping(_window: Handle, _data: isize) -> i32 {
    0
}

extern "system" fn no_dialog(_window: Handle, _message: u32, _wparam: usize, _lparam: isize) -> isize {
    0
}

/// Cleared buffers to hand to calls. There is no C runtime under this
/// program, so a large zeroed array on the stack would need a `memset`
/// nothing provides; these are cleared with plain stores instead. Four,
/// so a check can hold several at once.
static mut SCRATCH: [[u64; 64]; 4] = [[0; 64]; 4];

/// Scratch buffer `which`, cleared, as `n` values of `T` (512 bytes in
/// all at most).
fn cleared<T>(which: usize, n: usize) -> &'static mut [T] {
    unsafe {
        let p = (&raw mut SCRATCH as *mut [u64; 64]).add(which) as *mut u8;
        for i in 0..512 {
            p.add(i).write_volatile(0);
        }
        core::slice::from_raw_parts_mut(p as *mut T, n.min(512 / core::mem::size_of::<T>()))
    }
}

fn empty_msg() -> Msg {
    Msg { window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0, time: 0, x: 0, y: 0, private: 0 }
}

/// Failed the documented way: the return value said so, and the error
/// is the one Windows gives.
fn refused(failed: bool, code: u32) -> bool {
    failed && last_error() == code
}

pub fn run() {
    section(b"user32");
    unsafe {
        windows_and_messages();
        dpi();
        preferences();
        display_devices();
        keyboard();
        raw_input();
        cursor_and_resources();
        refusals();
    }
}

unsafe fn windows_and_messages() {
    unsafe {
        let instance = GetModuleHandleW(core::ptr::null());
        let name = crate::w!("ApiTestUser32");
        let class = WndClassW {
            style: 0,
            proc_: remembering,
            extra_class: 0,
            extra_window: 0,
            instance,
            icon: core::ptr::null_mut(),
            cursor: core::ptr::null_mut(),
            background: core::ptr::null_mut(),
            menu_name: core::ptr::null(),
            class_name: name.as_ptr(),
        };
        check(RegisterClassW(&class) != 0, b"RegisterClassW registers a class of our own");
        let window = CreateWindowExW(0, name.as_ptr(), crate::w!("apitest").as_ptr(), 0,
                                     0, 0, 16, 16, core::ptr::null_mut(), core::ptr::null_mut(),
                                     instance, core::ptr::null_mut());
        if !check(!window.is_null(), b"CreateWindowExW makes a window of it") {
            return;
        }

        // Sending calls the procedure now, with the arguments as sent,
        // and returns what it returned.
        let got = SendMessageW(window, WM_PRIVATE, 7, 9);
        let seen = SEEN;
        check_val(got == PRIVATE_ANSWER, b"SendMessageW returns the window procedure's answer", got as u64);
        check(seen == (window as usize, WM_PRIVATE, 7, 9),
              b"SendMessageW reaches the procedure with the window, message and both parameters");
        let mut result = 0usize;
        let sent = SendMessageTimeoutA(window, WM_PRIVATE, 1, 2, 0, 100, &mut result);
        check(sent != 0 && result == PRIVATE_ANSWER as usize,
              b"SendMessageTimeoutA succeeds and stores the procedure's answer");
        set_last_error(0);
        check(refused(SendMessageTimeoutA(BOGUS, WM_PRIVATE, 0, 0, 0, 100, &mut result) == 0,
                      ERROR_INVALID_WINDOW_HANDLE),
              b"SendMessageTimeoutA to no window fails with ERROR_INVALID_WINDOW_HANDLE");
        check(GetMessageExtraInfo() == 0, b"GetMessageExtraInfo is 0: no input carried extra information");

        // A hidden window is owed no paint, as on Windows. Shown, it is;
        // validating it settles that, and validating only part of it does
        // not.
        let mut msg = empty_msg();
        check(PeekMessageW(&mut msg, core::ptr::null_mut(), WM_PAINT, WM_PAINT, PM_REMOVE) == 0,
              b"a window not yet shown is offered no WM_PAINT");
        ShowWindow(window, 1);
        let first = PeekMessageW(&mut msg, core::ptr::null_mut(), WM_PAINT, WM_PAINT, PM_REMOVE);
        check(first != 0 && msg.message == WM_PAINT && msg.window == window,
              b"a window just shown is offered WM_PAINT");
        check(ValidateRect(window, core::ptr::null()) != 0, b"ValidateRect(window, NULL) succeeds");
        check(PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) == 0,
              b"after ValidateRect nothing is waiting - the paint is no longer owed");
        let mut client = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(window, &mut client);
        InvalidateRect(window, core::ptr::null(), 0);
        let corner = Rect { left: 0, top: 0, right: 1, bottom: 1 };
        check(ValidateRect(window, &corner) != 0, b"ValidateRect of a corner succeeds");
        let partly = PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE);
        check(partly != 0 && msg.message == WM_PAINT,
              b"validating a corner leaves the rest owed a paint");
        ValidateRect(window, &client);
        check(PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) == 0,
              b"validating the whole client rectangle settles it");
        // A posted quit: looked at and left, it is still there; taken, it
        // is gone - the next look finds nothing. It used to come back for
        // ever, and a `while (PeekMessage(...))` loop never ended.
        PostQuitMessage(3);
        let looked = PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, 0);
        check(looked != 0 && msg.message == WM_QUIT && msg.wparam == 3,
              b"a posted quit is seen by a peek that leaves it, with its code");
        let taken = PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE);
        check(taken != 0 && msg.message == WM_QUIT, b"and is still there to be taken");
        check(PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) == 0,
              b"a quit taken is gone: the next peek finds nothing");
        set_last_error(0);
        check(refused(ValidateRect(BOGUS, core::ptr::null()) == 0, ERROR_INVALID_WINDOW_HANDLE),
              b"ValidateRect of no window fails with ERROR_INVALID_WINDOW_HANDLE");

        // Showing a window activated it.
        check(GetActiveWindow() == window, b"GetActiveWindow is the window just shown");
        check(GetDpiForWindow(window) == 96, b"GetDpiForWindow is 96");

        ENUM_FOUND = 0;
        ENUM_COUNT = 0;
        let all = EnumWindows(counting, window as isize);
        let (found, count) = (ENUM_FOUND, ENUM_COUNT);
        check(all != 0 && found == window as usize && count >= 1,
              b"EnumWindows calls back for our window and returns TRUE");
        check(EnumWindows(stopping, 0) == 0, b"EnumWindows returns FALSE when the callback stops it");

        // A leave asked for while the pointer is elsewhere is sent at
        // once. Should the pointer happen to be over the window, the
        // tracking is armed instead, and a query says so.
        let mut track = TrackMouse { size: 24, flags: 2, window, hover_ms: 0 };
        check(TrackMouseEvent(&mut track) != 0, b"TrackMouseEvent(TME_LEAVE) succeeds");
        let left = PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) != 0
            && msg.message == WM_MOUSELEAVE && msg.window == window;
        let mut query = TrackMouse { size: 24, flags: 0x4000_0000, window: core::ptr::null_mut(), hover_ms: 0 };
        TrackMouseEvent(&mut query);
        let armed = query.flags & 2 != 0 && query.window == window;
        check(left || armed, b"TME_LEAVE: WM_MOUSELEAVE at once, or tracking armed while the pointer is over");
        let mut cancel = TrackMouse { size: 24, flags: 0x8000_0002, window, hover_ms: 0 };
        check(TrackMouseEvent(&mut cancel) != 0, b"TrackMouseEvent(TME_CANCEL | TME_LEAVE) succeeds");
        let mut short = TrackMouse { size: 8, flags: 2, window, hover_ms: 0 };
        set_last_error(0);
        check(refused(TrackMouseEvent(&mut short) == 0, ERROR_INVALID_PARAMETER),
              b"TrackMouseEvent with a wrong cbSize fails with ERROR_INVALID_PARAMETER");
        let mut stray = TrackMouse { size: 24, flags: 2, window: BOGUS, hover_ms: 0 };
        set_last_error(0);
        check(refused(TrackMouseEvent(&mut stray) == 0, ERROR_INVALID_WINDOW_HANDLE),
              b"TrackMouseEvent for no window fails with ERROR_INVALID_WINDOW_HANDLE");

        // A window that is not a dialog has no control by any id.
        set_last_error(0);
        check(refused(SendDlgItemMessageW(window, 100, WM_GETTEXTLENGTH, 0, 0) == 0, ERROR_CONTROL_ID_NOT_FOUND),
              b"SendDlgItemMessageW to a missing control fails with ERROR_CONTROL_ID_NOT_FOUND");
        set_last_error(0);
        check(refused(SendDlgItemMessageW(BOGUS, 100, WM_GETTEXTLENGTH, 0, 0) == 0, ERROR_INVALID_WINDOW_HANDLE),
              b"SendDlgItemMessageW to no window fails with ERROR_INVALID_WINDOW_HANDLE");

        // Raw input registered for this window, then removed.
        let keyboard = RawInputDevice { page: 1, usage: 6, flags: 0, target: window };
        check(RegisterRawInputDevices(&keyboard, 1, 16) != 0,
              b"RegisterRawInputDevices for the keyboard, to our window, succeeds");
        let remove_with_target = RawInputDevice { page: 1, usage: 6, flags: 1, target: window };
        set_last_error(0);
        check(refused(RegisterRawInputDevices(&remove_with_target, 1, 16) == 0, ERROR_INVALID_PARAMETER),
              b"RIDEV_REMOVE naming a window fails with ERROR_INVALID_PARAMETER");
        let sink_without_target = RawInputDevice { page: 1, usage: 2, flags: 0x100, target: core::ptr::null_mut() };
        set_last_error(0);
        check(refused(RegisterRawInputDevices(&sink_without_target, 1, 16) == 0, ERROR_INVALID_PARAMETER),
              b"RIDEV_INPUTSINK with no window fails with ERROR_INVALID_PARAMETER");
        set_last_error(0);
        check(refused(RegisterRawInputDevices(&keyboard, 1, 8) == 0, ERROR_INVALID_PARAMETER),
              b"RegisterRawInputDevices with a wrong size fails with ERROR_INVALID_PARAMETER");
        let mut size = 99u32;
        check(GetRawInputBuffer(core::ptr::null_mut(), &mut size, 24) == 0 && size == 0,
              b"GetRawInputBuffer: nothing waiting, so a size of 0");
        let buffer = cleared::<u64>(0, 16);
        size = 128;
        check(GetRawInputBuffer(buffer.as_mut_ptr() as *mut u8, &mut size, 24) == 0,
              b"GetRawInputBuffer: nothing waiting, so no records");
        set_last_error(0);
        check(refused(GetRawInputBuffer(buffer.as_mut_ptr() as *mut u8, &mut size, 16) == u32::MAX,
                      ERROR_INVALID_PARAMETER),
              b"GetRawInputBuffer with a wrong header size fails with ERROR_INVALID_PARAMETER");
        size = 128;
        set_last_error(0);
        check(refused(GetRawInputData(0x1234, 0x1000_0003, buffer.as_mut_ptr() as *mut u8, &mut size, 24)
                      == u32::MAX, ERROR_INVALID_HANDLE),
              b"GetRawInputData of a handle no WM_INPUT carried fails with ERROR_INVALID_HANDLE");
        let remove = RawInputDevice { page: 1, usage: 6, flags: 1, target: core::ptr::null_mut() };
        check(RegisterRawInputDevices(&remove, 1, 16) != 0, b"RIDEV_REMOVE takes the registration back");

        // The device notification refuses even for a real window.
        let filter = [0u8; 32];
        set_last_error(0);
        check(refused(RegisterDeviceNotificationW(window, filter.as_ptr(), 0).is_null(), ERROR_NOT_SUPPORTED),
              b"RegisterDeviceNotificationW fails with ERROR_NOT_SUPPORTED: no device events are told");

        // A class with a window cannot be unregistered; one without can,
        // and then no window of it can be made.
        set_last_error(0);
        check(refused(UnregisterClassW(name.as_ptr(), instance) == 0, ERROR_CLASS_HAS_WINDOWS),
              b"UnregisterClassW with a window still made from it fails with ERROR_CLASS_HAS_WINDOWS");
        check(DestroyWindow(window) != 0, b"DestroyWindow succeeds");
        check(GetActiveWindow() != window, b"the destroyed window is no longer the active one");
        check(UnregisterClassW(name.as_ptr(), instance) != 0, b"UnregisterClassW succeeds once no window uses it");
        set_last_error(0);
        let none = CreateWindowExW(0, name.as_ptr(), core::ptr::null(), 0, 0, 0, 16, 16,
                                   core::ptr::null_mut(), core::ptr::null_mut(), instance,
                                   core::ptr::null_mut());
        check(refused(none.is_null(), ERROR_CANNOT_FIND_WND_CLASS),
              b"CreateWindowExW of the unregistered class fails with ERROR_CANNOT_FIND_WND_CLASS");
        if !none.is_null() {
            DestroyWindow(none);
        }
        set_last_error(0);
        check(refused(UnregisterClassW(name.as_ptr(), instance) == 0, ERROR_CLASS_DOES_NOT_EXIST),
              b"UnregisterClassW a second time fails with ERROR_CLASS_DOES_NOT_EXIST");
    }
}

unsafe fn dpi() {
    unsafe {
        const UNAWARE: isize = -1;
        const SYSTEM_AWARE: isize = -2;
        const PER_MONITOR: isize = -3;
        const PER_MONITOR_V2: isize = -4;
        const GDI_SCALED: isize = -5;
        const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;

        check(GetDpiForSystem() == 96, b"GetDpiForSystem is 96");
        check(GetDpiForWindow(BOGUS) == 0, b"GetDpiForWindow of no window is 0");

        // No frame at any density, so the rectangle is unchanged at 96 -
        // where it must agree with AdjustWindowRectEx - and at 144.
        let start = Rect { left: 10, top: 20, right: 330, bottom: 260 };
        let mut classic = start;
        let mut at96 = start;
        let mut at144 = start;
        let a = AdjustWindowRectEx(&mut classic, WS_OVERLAPPEDWINDOW, 0, 0);
        let b = AdjustWindowRectExForDpi(&mut at96, WS_OVERLAPPEDWINDOW, 0, 0, 96);
        let c = AdjustWindowRectExForDpi(&mut at144, WS_OVERLAPPEDWINDOW, 0, 0, 144);
        check(a != 0 && b != 0 && at96 == classic, b"AdjustWindowRectExForDpi at 96 agrees with AdjustWindowRectEx");
        check(c != 0 && at144 == start, b"AdjustWindowRectExForDpi at 144: no decoration here, so unchanged");
        check(AdjustWindowRectExForDpi(core::ptr::null_mut(), 0, 0, 0, 96) == 0,
              b"AdjustWindowRectExForDpi with no rectangle fails");

        check(GetSystemMetricsForDpi(2, 96) == GetSystemMetrics(2),
              b"GetSystemMetricsForDpi(SM_CXVSCROLL, 96) is GetSystemMetrics(SM_CXVSCROLL)");
        let scaled = GetSystemMetricsForDpi(2, 144);
        check_val(scaled == GetSystemMetrics(2) * 3 / 2,
                  b"GetSystemMetricsForDpi(SM_CXVSCROLL, 144) is half as big again", scaled as u64);
        check(GetSystemMetricsForDpi(0, 144) == GetSystemMetrics(0),
              b"GetSystemMetricsForDpi(SM_CXSCREEN, 144) is the screen, unscaled");

        check(GetAwarenessFromDpiAwarenessContext(UNAWARE) == 0
              && GetAwarenessFromDpiAwarenessContext(SYSTEM_AWARE) == 1
              && GetAwarenessFromDpiAwarenessContext(PER_MONITOR) == 2
              && GetAwarenessFromDpiAwarenessContext(PER_MONITOR_V2) == 2
              && GetAwarenessFromDpiAwarenessContext(GDI_SCALED) == 0
              && GetAwarenessFromDpiAwarenessContext(-6) == -1,
              b"GetAwarenessFromDpiAwarenessContext maps each context, and -1 for none");
        check(IsValidDpiAwarenessContext(PER_MONITOR_V2) != 0 && IsValidDpiAwarenessContext(0) == 0
              && IsValidDpiAwarenessContext(-6) == 0,
              b"IsValidDpiAwarenessContext knows the five contexts and nothing else");
        check(AreDpiAwarenessContextsEqual(UNAWARE, UNAWARE) != 0
              && AreDpiAwarenessContextsEqual(UNAWARE, GDI_SCALED) == 0
              && AreDpiAwarenessContextsEqual(-7, -7) == 0,
              b"AreDpiAwarenessContextsEqual: same context, not merely same awareness; never an invalid one");

        // The process declares once. Something earlier in this program
        // may already have declared, in which case the first call here
        // is the second declaration and is refused too.
        set_last_error(0);
        check(refused(SetProcessDpiAwarenessContext(-6) == 0, ERROR_INVALID_PARAMETER),
              b"SetProcessDpiAwarenessContext of no context fails with ERROR_INVALID_PARAMETER");
        let was_aware = IsProcessDPIAware() != 0;
        set_last_error(0);
        let first = SetProcessDpiAwarenessContext(PER_MONITOR_V2);
        check((first != 0 && !was_aware) || refused(first == 0, ERROR_ACCESS_DENIED),
              b"SetProcessDpiAwarenessContext succeeds the first time");
        check(IsProcessDPIAware() != 0, b"IsProcessDPIAware afterwards");
        set_last_error(0);
        check(refused(SetProcessDpiAwarenessContext(SYSTEM_AWARE) == 0, ERROR_ACCESS_DENIED),
              b"a second SetProcessDpiAwarenessContext fails with ERROR_ACCESS_DENIED");
        check(SetProcessDPIAware() != 0, b"SetProcessDPIAware reports success");

        let before = SetThreadDpiAwarenessContext(SYSTEM_AWARE);
        check(IsValidDpiAwarenessContext(before) != 0,
              b"SetThreadDpiAwarenessContext returns the context the thread had");
        let mine = SetThreadDpiAwarenessContext(before);
        check(AreDpiAwarenessContextsEqual(mine, SYSTEM_AWARE) != 0,
              b"SetThreadDpiAwarenessContext gives back the one just set");
        check(SetThreadDpiAwarenessContext(-6) == 0, b"SetThreadDpiAwarenessContext of no context is NULL");
    }
}

unsafe fn preferences() {
    unsafe {
        const SPI_GETSCREENSAVEACTIVE: u32 = 0x0010;
        const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
        const SPI_GETWORKAREA: u32 = 0x0030;
        const SPI_GETFILTERKEYS: u32 = 0x0032;
        const SPI_GETTOGGLEKEYS: u32 = 0x0034;
        const SPI_GETSTICKYKEYS: u32 = 0x003A;
        const SPI_SETSTICKYKEYS: u32 = 0x003B;
        const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
        const SPI_GETMOUSESPEED: u32 = 0x0070;

        // The work area is the monitor's, as GetMonitorInfo reports it.
        let mut work = Rect { left: -1, top: -1, right: -1, bottom: -1 };
        let ok = SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut Rect as *mut c_void, 0);
        let mut info = [0u8; 40];
        info[0] = 40;
        let monitor = MonitorFromWindow(core::ptr::null_mut(), 1);
        let got = GetMonitorInfoW(monitor, info.as_mut_ptr());
        let at = |o: usize| i32::from_le_bytes([info[o], info[o + 1], info[o + 2], info[o + 3]]);
        let monitor_work = Rect { left: at(20), top: at(24), right: at(28), bottom: at(32) };
        check(ok != 0 && got != 0 && work == monitor_work,
              b"SystemParametersInfoW(SPI_GETWORKAREA) is the monitor's work area");
        check(work == Rect { left: 0, top: 0, right: GetSystemMetrics(0), bottom: GetSystemMetrics(1) },
              b"and that is the whole screen");
        let mut narrow = Rect { left: -1, top: -1, right: -1, bottom: -1 };
        check(SystemParametersInfoA(SPI_GETWORKAREA, 0, &mut narrow as *mut Rect as *mut c_void, 0) != 0
              && narrow == work, b"SystemParametersInfoA(SPI_GETWORKAREA) answers the same");

        // The accessibility features do not exist: reported off, turning
        // them off succeeds, turning them on is refused.
        let mut sticky = [8u32, 0xFFFF];
        check(SystemParametersInfoW(SPI_GETSTICKYKEYS, 8, sticky.as_mut_ptr() as *mut c_void, 0) != 0
              && sticky[1] == 0, b"SPI_GETSTICKYKEYS: no flags set");
        check(SystemParametersInfoW(SPI_SETSTICKYKEYS, 8, sticky.as_mut_ptr() as *mut c_void, 0) != 0,
              b"SPI_SETSTICKYKEYS with everything off succeeds");
        let mut on = [8u32, 1];
        set_last_error(0);
        check(refused(SystemParametersInfoW(SPI_SETSTICKYKEYS, 8, on.as_mut_ptr() as *mut c_void, 0) == 0,
                      ERROR_NOT_SUPPORTED),
              b"SPI_SETSTICKYKEYS turning Sticky Keys on fails with ERROR_NOT_SUPPORTED");
        let mut short = [4u32, 0];
        set_last_error(0);
        check(refused(SystemParametersInfoW(SPI_GETSTICKYKEYS, 4, short.as_mut_ptr() as *mut c_void, 0) == 0,
                      ERROR_INVALID_PARAMETER),
              b"SPI_GETSTICKYKEYS with a wrong cbSize fails with ERROR_INVALID_PARAMETER");
        let mut toggle = [8u32, 0xFFFF];
        check(SystemParametersInfoW(SPI_GETTOGGLEKEYS, 8, toggle.as_mut_ptr() as *mut c_void, 0) != 0
              && toggle[1] == 0, b"SPI_GETTOGGLEKEYS: no flags set");
        let mut filter = [24u32, 9, 9, 9, 9, 9];
        check(SystemParametersInfoW(SPI_GETFILTERKEYS, 24, filter.as_mut_ptr() as *mut c_void, 0) != 0
              && filter[1..] == [0, 0, 0, 0, 0], b"SPI_GETFILTERKEYS: no flags and no timings");

        let mut value = 0u32;
        check(SystemParametersInfoW(SPI_GETMOUSESPEED, 0, &mut value as *mut u32 as *mut c_void, 0) != 0
              && value == 10, b"SPI_GETMOUSESPEED is 10, the unscaled middle");
        check(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut value as *mut u32 as *mut c_void, 0) != 0
              && value == 3, b"SPI_GETWHEELSCROLLLINES is 3");
        value = 7;
        check(SystemParametersInfoW(SPI_GETSCREENSAVEACTIVE, 0, &mut value as *mut u32 as *mut c_void, 0) != 0
              && value == 0, b"SPI_GETSCREENSAVEACTIVE is FALSE");

        // NONCLIENTMETRICSW, 504 bytes: the sizes from GetSystemMetrics,
        // the fonts of normal weight.
        let metrics = cleared::<u32>(0, 126);
        metrics[0] = 504;
        let ok = SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, 504, metrics.as_mut_ptr() as *mut c_void, 0);
        check(ok != 0 && metrics[1] as i32 == GetSystemMetrics(5) && metrics[2] as i32 == GetSystemMetrics(2)
              && metrics[3] as i32 == GetSystemMetrics(3),
              b"SPI_GETNONCLIENTMETRICS: border and scroll bar sizes agree with GetSystemMetrics");
        check(metrics[(408 + 16) / 4] == 400, b"SPI_GETNONCLIENTMETRICS: the message font is of normal weight");

        set_last_error(0);
        check(refused(SystemParametersInfoW(0x7FFF, 0, &mut value as *mut u32 as *mut c_void, 0) == 0,
                      ERROR_INVALID_SPI_VALUE),
              b"an unknown SPI action fails with ERROR_INVALID_SPI_VALUE");
    }
}

unsafe fn display_devices() {
    unsafe {
        let device = cleared::<u8>(0, 424);
        device[0..4].copy_from_slice(&424u32.to_le_bytes());
        let ok = EnumDisplayDevicesA(core::ptr::null(), 0, device.as_mut_ptr(), 0);
        let flags = u32::from_le_bytes([device[164], device[165], device[166], device[167]]);
        check(ok != 0 && &device[4..17] == b"\\\\.\\DISPLAY1\0",
              b"EnumDisplayDevicesA(NULL, 0) is \\\\.\\DISPLAY1");
        check(flags & 0x5 == 0x5, b"it is attached to the desktop and the primary device");
        check(EnumDisplayDevicesA(core::ptr::null(), 1, device.as_mut_ptr(), 0) == 0,
              b"EnumDisplayDevicesA(NULL, 1) is the end of the list");
        let monitor = cleared::<u8>(1, 424);
        monitor[0..4].copy_from_slice(&424u32.to_le_bytes());
        let ok = EnumDisplayDevicesA(b"\\\\.\\DISPLAY1\0".as_ptr(), 0, monitor.as_mut_ptr(), 0);
        check(ok != 0 && &monitor[4..26] == b"\\\\.\\DISPLAY1\\Monitor0\0",
              b"EnumDisplayDevicesA(\\\\.\\DISPLAY1, 0) is its monitor");
        let no_size = cleared::<u8>(2, 424);
        check(EnumDisplayDevicesA(core::ptr::null(), 0, no_size.as_mut_ptr(), 0) == 0,
              b"EnumDisplayDevicesA with no cb set fails");
    }
}

unsafe fn keyboard() {
    unsafe {
        check(MapVirtualKeyW(0x41, 0) == 0x1E, b"MapVirtualKeyW(VK_A, MAPVK_VK_TO_VSC) is 0x1E");
        check(MapVirtualKeyW(0x1E, 1) == 0x41, b"MapVirtualKeyW(0x1E, MAPVK_VSC_TO_VK) is VK_A");
        check(MapVirtualKeyW(0x41, 2) == 0x41, b"MapVirtualKeyW(VK_A, MAPVK_VK_TO_CHAR) is 'A'");
        check(MapVirtualKeyW(0xBA, 2) == b';' as u32, b"MapVirtualKeyW(VK_OEM_1, MAPVK_VK_TO_CHAR) is ';'");
        check(MapVirtualKeyW(0x2A, 1) == 0x10, b"MapVirtualKeyW(0x2A, MAPVK_VSC_TO_VK) is VK_SHIFT");
        check(MapVirtualKeyW(0x2A, 3) == 0xA0 && MapVirtualKeyW(0x36, 3) == 0xA1,
              b"MAPVK_VSC_TO_VK_EX tells the shifts apart");
        check(MapVirtualKeyW(0xA3, 0) == 0x1D && MapVirtualKeyW(0xA3, 4) == 0xE01D,
              b"VK_RCONTROL is 0x1D, and 0xE01D with the prefix");
        // Windows answers the keypad's 8 for VK_UP, which comes first in
        // its table, and not the arrow with its prefix; the arrow's own
        // scan code is still VK_UP coming back.
        check(MapVirtualKeyW(0x26, 4) == 0x48 && MapVirtualKeyW(0xE048, 3) == 0x26 && MapVirtualKeyW(0x13, 4) == 0xE11D,
              b"VK_UP is 0x48 as Windows answers, 0xE048 is VK_UP, and Pause is 0xE11D");
        check(MapVirtualKeyA(0x0D, 0) == 0x1C, b"MapVirtualKeyA(VK_RETURN, MAPVK_VK_TO_VSC) is 0x1C");
        check(MapVirtualKeyExA(0x5A, 0, 0x0409 as Handle) == 0x2C, b"MapVirtualKeyExA(VK_Z) on 0409 is 0x2C");
        check(MapVirtualKeyW(0x41, 9) == 0 && MapVirtualKeyW(0x07, 0) == 0,
              b"MapVirtualKeyW is 0 for an unknown kind or an unassigned key");

        let state = cleared::<u8>(0, 256);
        let mut out = [0u16; 4];
        let n = ToUnicode(0x41, 0x1E, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'a' as u16, b"ToUnicode(VK_A) with nothing held is 'a'");
        state[0x10] = 0x80;
        let n = ToUnicode(0x41, 0x1E, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'A' as u16, b"ToUnicode(VK_A) with Shift is 'A'");
        let n = ToUnicode(0x31, 0x02, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'!' as u16, b"ToUnicode(VK_1) with Shift is '!'");
        state[0x14] = 0x01;
        let n = ToUnicode(0x41, 0x1E, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'a' as u16, b"ToUnicode(VK_A) with Shift and Caps Lock is 'a'");
        state[0x10] = 0;
        let n = ToUnicode(0x41, 0x1E, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'A' as u16, b"ToUnicode(VK_A) with Caps Lock is 'A'");
        state[0x14] = 0;
        state[0x11] = 0x80;
        let n = ToUnicode(0x41, 0x1E, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == 1, b"ToUnicode(VK_A) with Ctrl is 0x01");
        state[0x11] = 0;
        check(ToUnicode(0x70, 0x3B, state.as_ptr(), out.as_mut_ptr(), 4, 0) == 0,
              b"ToUnicode(VK_F1) makes no character");
        let n = ToUnicode(0x65, 0x4C, state.as_ptr(), out.as_mut_ptr(), 4, 0);
        check(n == 1 && out[0] == b'5' as u16, b"ToUnicode(VK_NUMPAD5) is '5'");

        let name = cleared::<u16>(1, 32);
        check(GetKeyNameTextW(0x1E << 16, name.as_mut_ptr(), 32) == 1 && wide_eq(name.as_ptr(), "A"),
              b"GetKeyNameTextW(scan 0x1E) is \"A\"");
        check(GetKeyNameTextW(0x01 << 16, name.as_mut_ptr(), 32) == 3 && wide_eq(name.as_ptr(), "Esc"),
              b"GetKeyNameTextW(scan 0x01) is \"Esc\"");
        check(GetKeyNameTextW(0x48 << 16 | 1 << 24, name.as_mut_ptr(), 32) == 2 && wide_eq(name.as_ptr(), "Up"),
              b"GetKeyNameTextW(extended 0x48) is \"Up\"");
        check(GetKeyNameTextW(0x36 << 16, name.as_mut_ptr(), 32) == 11 && wide_eq(name.as_ptr(), "Right Shift"),
              b"GetKeyNameTextW(scan 0x36) is \"Right Shift\"");
        check(GetKeyNameTextW(0x36 << 16 | 1 << 25, name.as_mut_ptr(), 32) == 5 && wide_eq(name.as_ptr(), "Shift"),
              b"GetKeyNameTextW(scan 0x36, left and right alike) is \"Shift\"");
        check(GetKeyNameTextW(0x0E << 16, name.as_mut_ptr(), 3) == 2 && wide_eq(name.as_ptr(), "Ba"),
              b"GetKeyNameTextW cuts \"Backspace\" to fit three characters, NUL included");
        check(GetKeyNameTextW(0x55 << 16, name.as_mut_ptr(), 32) == 0, b"GetKeyNameTextW of no key is 0");

        let mut layout = [0u16; 9];
        check(GetKeyboardLayoutNameW(layout.as_mut_ptr()) != 0 && wide_eq(layout.as_ptr(), "00000409"),
              b"GetKeyboardLayoutNameW is \"00000409\"");

        // Nobody is typing while this runs. What the two say of a key
        // that is held is INPUTT.EXE's to check, with the kernel pressing.
        check(GetKeyState(0x41) == 0 && GetKeyState(0x10) == 0 && GetAsyncKeyState(0x41) == 0,
              b"GetKeyState and GetAsyncKeyState: no key is held when none is");
        check(GetAsyncKeyState(0x01) as u16 & 0x7FFF == 0,
              b"GetAsyncKeyState(VK_LBUTTON) carries at most the down bit");
        check(GetKeyState(0x1234) == 0, b"GetKeyState of no key is 0");
    }
}

unsafe fn raw_input() {
    unsafe {
        let mut count = 0u32;
        check(GetRawInputDeviceList(core::ptr::null_mut(), &mut count, 16) == 0 && count == 2,
              b"GetRawInputDeviceList counts two devices");
        let mut list = [0u64; 4];
        count = 1;
        set_last_error(0);
        check(refused(GetRawInputDeviceList(list.as_mut_ptr() as *mut u8, &mut count, 16) == u32::MAX,
                      ERROR_INSUFFICIENT_BUFFER) && count == 2,
              b"GetRawInputDeviceList with room for one fails with ERROR_INSUFFICIENT_BUFFER and says two");
        set_last_error(0);
        check(refused(GetRawInputDeviceList(list.as_mut_ptr() as *mut u8, &mut count, 8) == u32::MAX,
                      ERROR_INVALID_PARAMETER),
              b"GetRawInputDeviceList with a wrong entry size fails with ERROR_INVALID_PARAMETER");
        count = 2;
        let got = GetRawInputDeviceList(list.as_mut_ptr() as *mut u8, &mut count, 16);
        let kinds = [list[1] as u32, list[3] as u32];
        check(got == 2 && kinds.contains(&0) && kinds.contains(&1),
              b"GetRawInputDeviceList: one keyboard and one mouse");

        for n in 0..2 {
            let device = list[2 * n] as usize as Handle;
            let kind = kinds[n];
            let mut size = 0u32;
            let asked = GetRawInputDeviceInfoW(device, 0x2000_000B, core::ptr::null_mut(), &mut size);
            let mut info = [0u32; 8];
            info[0] = 32;
            let got = GetRawInputDeviceInfoW(device, 0x2000_000B, info.as_mut_ptr() as *mut u8, &mut size);
            check(asked == 0 && size == 32 && got == 32 && info[1] == kind,
                  b"RIDI_DEVICEINFO is 32 bytes and gives the type the list gave");
            if kind == 1 {
                check(info[2] == 4 && info[5] == 12,
                      b"the keyboard is the enhanced 101/102-key type, twelve function keys");
            } else {
                check(info[3] == 3, b"the mouse has the three buttons a mouse's first report format has");
            }
            let mut chars = 0u32;
            let asked = GetRawInputDeviceInfoW(device, 0x2000_0007, core::ptr::null_mut(), &mut chars);
            let name = cleared::<u16>(0, 128);
            let mut room = 128u32;
            let got = GetRawInputDeviceInfoW(device, 0x2000_0007, name.as_mut_ptr() as *mut u8, &mut room);
            let len = name.iter().position(|&c| c == 0).unwrap_or(128) as u32;
            check(asked == 0 && got == chars && len + 1 == chars
                  && name[..4] == [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16],
                  b"RIDI_DEVICENAME is a \\\\?\\ path, its length as asked");
            let mut tiny = 4u32;
            set_last_error(0);
            check(refused(GetRawInputDeviceInfoW(device, 0x2000_0007, name.as_mut_ptr() as *mut u8, &mut tiny)
                          == u32::MAX, ERROR_INSUFFICIENT_BUFFER) && tiny == chars,
                  b"RIDI_DEVICENAME into four characters fails with ERROR_INSUFFICIENT_BUFFER");
        }
        let mut size = 32u32;
        let mut info = [0u32; 8];
        set_last_error(0);
        check(refused(GetRawInputDeviceInfoW(BOGUS, 0x2000_000B, info.as_mut_ptr() as *mut u8, &mut size)
                      == u32::MAX, ERROR_INVALID_HANDLE),
              b"GetRawInputDeviceInfoW of no device fails with ERROR_INVALID_HANDLE");
    }
}

unsafe fn cursor_and_resources() {
    unsafe {
        let mut was = [0i32; 2];
        let mut at = [0i32; 2];
        check(GetCursorPos(was.as_mut_ptr()) != 0 && SetCursorPos(3, 5) != 0 && GetCursorPos(at.as_mut_ptr()) != 0
              && at == [3, 5], b"SetCursorPos puts the pointer where it says, and GetCursorPos finds it there");
        SetCursorPos(was[0], was[1]);
        // The pointer is the machine's: only the program in front may
        // confine it, and this one has no window up.
        let area = Rect { left: 0, top: 0, right: 100, bottom: 100 };
        set_last_error(0);
        check(refused(ClipCursor(&area) == 0, 5),
              b"ClipCursor from a program that is not in front fails with ERROR_ACCESS_DENIED");
        let mut held = Rect { left: 1, top: 1, right: 1, bottom: 1 };
        check(GetClipCursor(&mut held) != 0 && held.left == 0 && held.top == 0
              && held.right == GetSystemMetrics(0) && held.bottom == GetSystemMetrics(1),
              b"GetClipCursor is the whole screen while the pointer is not confined");
        check(ClipCursor(core::ptr::null()) != 0, b"ClipCursor(NULL) succeeds: the pointer is not confined");

        const IDI_APPLICATION: usize = 32512;
        check(!LoadIconW(core::ptr::null_mut(), IDI_APPLICATION as *const u16).is_null(),
              b"LoadIconW(IDI_APPLICATION) gives the stock icon handle");
        let cursor = LoadImageW(core::ptr::null_mut(), IDI_APPLICATION as *const u16, 2, 0, 0, 0x8000);
        check(!cursor.is_null(), b"LoadImageW gives the stock image handle");
        check(DestroyCursor(cursor) != 0, b"DestroyCursor of that handle succeeds");
        set_last_error(0);
        check(refused(DestroyCursor(BOGUS) == 0, ERROR_INVALID_CURSOR_HANDLE),
              b"DestroyCursor of no cursor fails with ERROR_INVALID_CURSOR_HANDLE");
    }
}

unsafe fn refusals() {
    unsafe {
        check(AllowSetForegroundWindow(0xFFFF_FFFF) != 0,
              b"AllowSetForegroundWindow succeeds: every process may already");
        set_last_error(0);
        check(!GetThreadDesktop(GetCurrentThreadId()).is_null(), b"GetThreadDesktop gives this thread's desktop");
        let mut name = [0u8; 64];
        let mut needed = 0u32;
        set_last_error(0);
        check(refused(GetUserObjectInformationA(core::ptr::null_mut(), 2, name.as_mut_ptr(), 64, &mut needed) == 0,
                      ERROR_INVALID_HANDLE),
              b"GetUserObjectInformationA fails with ERROR_INVALID_HANDLE");

        // The clipboard holds text when text was put there, and nothing
        // else ever.
        OpenClipboard(core::ptr::null_mut());
        EmptyClipboard();
        check(IsClipboardFormatAvailable(1) == 0, b"an empty clipboard has no CF_TEXT");
        SetClipboardData(1, b"hi\0".as_ptr() as Handle);
        check(IsClipboardFormatAvailable(1) != 0, b"after SetClipboardData(CF_TEXT), CF_TEXT is available");
        check(IsClipboardFormatAvailable(13) == 0, b"CF_UNICODETEXT is never held");
        EmptyClipboard();
        CloseClipboard();

        set_last_error(0);
        check(refused(MessageBoxW(core::ptr::null_mut(), crate::w!("x").as_ptr(), crate::w!("y").as_ptr(), 7) == 0,
                      ERROR_INVALID_MSGBOX_STYLE),
              b"MessageBoxW with no such button set fails with ERROR_INVALID_MSGBOX_STYLE, showing nothing");

        let instance = GetModuleHandleW(core::ptr::null());
        let proc_ = no_dialog as extern "system" fn(Handle, u32, usize, isize) -> isize as usize;
        set_last_error(0);
        check(refused(DialogBoxParamW(instance, 999 as *const u16, core::ptr::null_mut(), proc_, 0) == -1,
                      ERROR_RESOURCE_NAME_NOT_FOUND),
              b"DialogBoxParamW of a template the program does not have fails with ERROR_RESOURCE_NAME_NOT_FOUND");
        set_last_error(0);
        check(refused(DialogBoxParamW(instance, crate::w!("NAMED").as_ptr(), core::ptr::null_mut(), proc_, 0) == -1,
                      ERROR_RESOURCE_NAME_NOT_FOUND),
              b"DialogBoxParamW of a template named by string fails the same way");

        set_last_error(0);
        check(refused(UnregisterDeviceNotification(BOGUS) == 0, ERROR_INVALID_HANDLE),
              b"UnregisterDeviceNotification fails with ERROR_INVALID_HANDLE: none was ever given");

        set_last_error(0);
        check(refused(EnableMouseInPointer(1) == 0, ERROR_NOT_SUPPORTED),
              b"EnableMouseInPointer(TRUE) fails with ERROR_NOT_SUPPORTED");
        check(EnableMouseInPointer(0) != 0, b"EnableMouseInPointer(FALSE) succeeds: it is off");
        check(IsMouseInPointerEnabled() == 0, b"IsMouseInPointerEnabled is FALSE");
        let mut count = 9u32;
        check(GetPointerDevices(&mut count, core::ptr::null_mut()) != 0 && count == 0,
              b"GetPointerDevices: no touch or pen devices");
        let mut kind = 0u32;
        let b = cleared::<u64>(0, 64).as_mut_ptr() as *mut u8;
        let mut n = 1u32;
        let no_pointer = |r: i32| {
            let ok = refused(r == 0, ERROR_INVALID_PARAMETER);
            set_last_error(0);
            ok
        };
        set_last_error(0);
        let all = no_pointer(GetPointerType(1, &mut kind))
            & no_pointer(GetPointerInfo(1, b))
            & no_pointer(GetPointerTouchInfo(1, b))
            & no_pointer(GetPointerTouchInfoHistory(1, &mut n, b))
            & no_pointer(GetPointerPenInfo(1, b))
            & no_pointer(GetPointerPenInfoHistory(1, &mut n, b));
        check(all, b"the GetPointer* calls fail with ERROR_INVALID_PARAMETER: no pointer id exists");
    }
}
