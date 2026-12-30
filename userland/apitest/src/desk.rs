//! What a program asks of the desktop around its windows: the clipboard
//! and who is told when it changes, power and session notices, event
//! hooks, hot keys, points between windows, and small questions about the
//! keyboard. Every answer expected here is the one Windows 11 gave when
//! this was run there.

use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
    fn GlobalLock(h: Handle) -> *mut u8;
    fn GlobalUnlock(h: Handle) -> i32;
    fn GlobalSize(h: Handle) -> usize;
    fn GetTickCount() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcess() -> Handle;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(c: *const Class) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                       parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, m: u32, wp: usize, lp: isize) -> isize;
    fn PeekMessageW(m: *mut Msg, window: Handle, first: u32, last: u32, how: u32) -> i32;
    fn DispatchMessageW(m: *const Msg) -> isize;

    fn OpenClipboard(owner: Handle) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardOwner() -> Handle;
    fn GetOpenClipboardWindow() -> Handle;
    fn SetClipboardData(format: u32, data: Handle) -> Handle;
    fn GetClipboardData(format: u32) -> Handle;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn EnumClipboardFormats(format: u32) -> u32;
    fn CountClipboardFormats() -> i32;
    fn GetClipboardSequenceNumber() -> u32;
    fn AddClipboardFormatListener(window: Handle) -> i32;
    fn RemoveClipboardFormatListener(window: Handle) -> i32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;

    fn RegisterSuspendResumeNotification(to: Handle, flags: u32) -> Handle;
    fn UnregisterSuspendResumeNotification(h: Handle) -> i32;
    fn RegisterPowerSettingNotification(to: Handle, setting: *const [u32; 4], flags: u32) -> Handle;
    fn UnregisterPowerSettingNotification(h: Handle) -> i32;

    fn SetWinEventHook(first: u32, last: u32, module: Handle, f: usize, process: u32, thread: u32, flags: u32) -> Handle;
    fn UnhookWinEvent(h: Handle) -> i32;
    fn NotifyWinEvent(event: u32, window: Handle, object: i32, child: i32);
    fn RegisterHotKey(window: Handle, id: i32, mods: u32, key: u32) -> i32;
    fn UnregisterHotKey(window: Handle, id: i32) -> i32;

    fn MapWindowPoints(from: Handle, to: Handle, points: *mut [i32; 2], n: u32) -> i32;
    fn ScreenToClient(window: Handle, point: *mut [i32; 2]) -> i32;
    fn ClientToScreen(window: Handle, point: *mut [i32; 2]) -> i32;
    fn WindowFromPoint(point: u64) -> Handle;
    fn BringWindowToTop(window: Handle) -> i32;
    fn CharUpperW(text: *mut u16) -> *mut u16;
    fn CharLowerW(text: *mut u16) -> *mut u16;
    fn CharToOemBuffW(from: *const u16, into: *mut u8, n: u32) -> i32;
    fn OemToCharBuffA(from: *const u8, into: *mut u8, n: u32) -> i32;
    fn OemToCharA(from: *const u8, into: *mut u8) -> i32;
    fn MapVirtualKeyExW(code: u32, kind: u32, layout: Handle) -> u32;
    fn IsWindowArranged(window: Handle) -> i32;
    fn FlashWindowEx(info: *const u32) -> i32;
    fn GetDesktopWindow() -> Handle;
    fn RedrawWindow(window: Handle, rect: *const c_void, region: Handle, flags: u32) -> i32;
    fn GetWindowDisplayAffinity(window: Handle, affinity: *mut u32) -> i32;
    fn SetWindowDisplayAffinity(window: Handle, affinity: u32) -> i32;
    fn CloseTouchInputHandle(handle: Handle) -> i32;
    fn GetPointerDevice(device: Handle, info: *mut u8) -> i32;
    fn RegisterPointerDeviceNotifications(window: Handle, range: i32) -> i32;
    fn GetAutoRotationState(state: *mut u32) -> i32;
    fn SendInput(count: u32, inputs: *const u8, size: i32) -> u32;
    fn DdeInitializeW(instance: *mut u32, callback: *const c_void, flags: u32, reserved: u32) -> u32;
    fn DdeUninitialize(instance: u32) -> i32;
    fn DdeGetLastError(instance: u32) -> u32;
    fn DdeCreateStringHandleW(instance: u32, text: *const u16, page: i32) -> Handle;
    fn DdeFreeStringHandle(instance: u32, string: Handle) -> i32;
    fn DdeConnect(instance: u32, service: Handle, topic: Handle, context: *const c_void) -> Handle;
    fn DdeDisconnect(conversation: Handle) -> i32;
    fn DdeClientTransaction(data: *const u8, size: u32, conversation: Handle, item: Handle, format: u32, kind: u32,
                            timeout: u32, result: *mut u32) -> Handle;
    fn GetKeyboardLayoutList(n: i32, into: *mut Handle) -> i32;
    fn GetKeyboardLayout(thread: u32) -> Handle;
    fn ToUnicodeEx(vk: u32, scan: u32, state: *const u8, into: *mut u16, room: i32, flags: u32, layout: Handle) -> i32;
    fn GetLastInputInfo(info: *mut [u32; 2]) -> i32;
    fn GetGuiResources(process: Handle, which: u32) -> u32;
    fn DefRawInputProc(data: *const *const c_void, n: i32, header: u32) -> isize;
}

#[repr(C)]
struct Class {
    size: u32, style: u32, f: usize, extra_class: i32, extra: i32, instance: Handle, icon: Handle, cursor: Handle,
    brush: Handle, menu: *const u16, name: *const u16, small: Handle,
}

#[repr(C)]
struct Msg { window: Handle, message: u32, wp: usize, lp: isize, time: u32, x: i32, y: i32, private: u32 }

const WM_CLIPBOARDUPDATE: u32 = 0x31D;
const WM_POWERBROADCAST: u32 = 0x218;
const WM_RENDERFORMAT: u32 = 0x305;
const WM_DESTROYCLIPBOARD: u32 = 0x307;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;
const CF_LOCALE: u32 = 16;
const MESSAGE_ONLY: Handle = -3isize as Handle;

static UPDATES: AtomicU32 = AtomicU32::new(0);
static RENDER: AtomicU32 = AtomicU32::new(0);
static EMPTIED: AtomicU32 = AtomicU32::new(0);
static POWER: AtomicU32 = AtomicU32::new(0);
static POWER_WHAT: AtomicUsize = AtomicUsize::new(0);
static POWER_LEN: AtomicU32 = AtomicU32::new(0);
static POWER_IS: AtomicU32 = AtomicU32::new(0);
static EVENTS: AtomicU32 = AtomicU32::new(0);
static EVENT: AtomicU32 = AtomicU32::new(0);
static EVENT_WHERE: AtomicUsize = AtomicUsize::new(0);
static EVENT_THREAD: AtomicU32 = AtomicU32::new(0);
static EVENT_OBJECT: AtomicU32 = AtomicU32::new(0);

extern "system" fn hears(window: Handle, m: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        match m {
            WM_CLIPBOARDUPDATE => { UPDATES.fetch_add(1, SeqCst); }
            WM_DESTROYCLIPBOARD => { EMPTIED.fetch_add(1, SeqCst); }
            WM_RENDERFORMAT => {
                RENDER.store(wp as u32, SeqCst);
                SetClipboardData(wp as u32, block(b"late\0"));
            }
            WM_POWERBROADCAST => {
                POWER.fetch_add(1, SeqCst);
                POWER_WHAT.store(wp, SeqCst);
                if lp != 0 {
                    POWER_LEN.store((lp as *const u32).add(4).read_unaligned(), SeqCst);
                    POWER_IS.store((lp as *const u32).add(5).read_unaligned(), SeqCst);
                }
                return 1;
            }
            _ => return DefWindowProcW(window, m, wp, lp),
        }
        0
    }
}

extern "system" fn event(_hook: Handle, what: u32, window: Handle, object: i32, _child: i32, thread: u32, _time: u32) {
    EVENTS.fetch_add(1, SeqCst);
    EVENT.store(what, SeqCst);
    EVENT_WHERE.store(window as usize, SeqCst);
    EVENT_THREAD.store(thread, SeqCst);
    EVENT_OBJECT.store(object as u32, SeqCst);
}

unsafe fn block(bytes: &[u8]) -> Handle {
    unsafe {
        let h = GlobalAlloc(2, bytes.len());
        let p = GlobalLock(h);
        for (i, &b) in bytes.iter().enumerate() {
            p.add(i).write_volatile(b);
        }
        GlobalUnlock(h);
        h
    }
}

/// Whether a clipboard handle starts with those bytes.
unsafe fn holds(h: Handle, bytes: &[u8]) -> bool {
    unsafe {
        if h.is_null() || GlobalSize(h) < bytes.len() {
            return false;
        }
        let p = GlobalLock(h);
        let same = !p.is_null() && (0..bytes.len()).all(|i| p.add(i).read_volatile() == bytes[i]);
        GlobalUnlock(h);
        same
    }
}

unsafe fn pump() {
    unsafe {
        let mut m: Msg = core::mem::zeroed();
        while PeekMessageW(&mut m, null_mut(), 0, 0, 1) != 0 {
            DispatchMessageW(&m);
        }
    }
}

unsafe fn listener() -> Handle {
    unsafe {
        CreateWindowExW(0, w!("ApiTestDesk").as_ptr(), null(), 0, 0, 0, 0, 0, MESSAGE_ONLY, null_mut(), null_mut(), null_mut())
    }
}

unsafe fn clipboard() {
    unsafe {
        section(b"the clipboard");
        let me = listener();
        set_last_error(0);
        check_val(SetClipboardData(CF_TEXT, null_mut()).is_null() && last_error() == 1418,
                  b"nothing is put on a clipboard not open: ERROR_CLIPBOARD_NOT_OPEN", last_error() as u64);
        set_last_error(0);
        check_val(GetClipboardData(CF_TEXT).is_null() && last_error() == 1418, b"  nor taken off", last_error() as u64);
        set_last_error(0);
        check_val(EmptyClipboard() == 0 && last_error() == 1418, b"  nor emptied", last_error() as u64);
        set_last_error(0);
        check_val(CloseClipboard() == 0 && last_error() == 1418, b"  nor closed", last_error() as u64);

        check(AddClipboardFormatListener(me) != 0, b"AddClipboardFormatListener");
        set_last_error(0);
        check_val(AddClipboardFormatListener(me) == 0 && last_error() == 87, b"  once only", last_error() as u64);
        let before = GetClipboardSequenceNumber();
        check(OpenClipboard(me) != 0, b"OpenClipboard");
        check(GetOpenClipboardWindow() == me, b"  and whose it is");
        check(OpenClipboard(me) != 0, b"  again, by the same window");
        set_last_error(0);
        check_val(OpenClipboard(null_mut()) == 0 && last_error() == 5, b"  but not by another", last_error() as u64);
        check(EmptyClipboard() != 0 && GetClipboardOwner() == me, b"EmptyClipboard makes the opener its owner");
        check(CountClipboardFormats() == 0, b"  with nothing on it");
        set_last_error(7);
        check_val(EnumClipboardFormats(0) == 0 && last_error() == 0, b"  so no formats, and no error", last_error() as u64);
        let mine = RegisterClipboardFormatW(w!("ApiTest Format").as_ptr());
        let h = block(b"one two");
        check(SetClipboardData(mine, h) == h, b"a format of our own");
        let wide = block(&[b'h', 0, 0xE9, 0, 0, 0]);
        check(SetClipboardData(CF_UNICODETEXT, wide) == wide, b"  and text");
        check(GetClipboardData(mine) == h && holds(h, b"one two"), b"  the same block comes back");
        check(GetClipboardData(CF_UNICODETEXT) == wide, b"  and the text's");
        check(IsClipboardFormatAvailable(CF_TEXT) == 0 && CountClipboardFormats() == 2, b"  and nothing it converts to, yet");
        pump();
        check(UPDATES.load(SeqCst) == 0, b"a listener hears nothing while it is open");
        check(CloseClipboard() != 0 && GetOpenClipboardWindow().is_null(), b"CloseClipboard");
        pump();
        check_val(UPDATES.load(SeqCst) == 1, b"  and then WM_CLIPBOARDUPDATE, once", UPDATES.load(SeqCst) as u64);
        OpenClipboard(null_mut());
        let narrow = GetClipboardData(CF_TEXT);
        check(!narrow.is_null() && narrow != wide && holds(narrow, &[b'h', 0xE9, 0]), b"closed, it is there as CF_TEXT too, converted");
        check(IsClipboardFormatAvailable(CF_TEXT) != 0 && IsClipboardFormatAvailable(CF_OEMTEXT) != 0, b"  and as CF_OEMTEXT");
        check(IsClipboardFormatAvailable(2) == 0, b"  and a picture is not");
        let mut list = [0u32; 8];
        let mut n = 0;
        let mut f = EnumClipboardFormats(0);
        while f != 0 && n < 8 {
            list[n] = f;
            n += 1;
            f = EnumClipboardFormats(f);
        }
        check_val(n == 5 && list[..5] == [mine, CF_UNICODETEXT, CF_LOCALE, CF_TEXT, CF_OEMTEXT],
                  b"formats in the order put there, then what they convert to", (list[2] as u64) << 32 | (n as u64) << 16 | list[3] as u64);
        check_val(CountClipboardFormats() == 5, b"  five of them", CountClipboardFormats() as u64);
        CloseClipboard();
        let after = GetClipboardSequenceNumber();
        check_val(after > before, b"the sequence number has gone up", after as u64);
        OpenClipboard(me);
        CloseClipboard();
        pump();
        check(GetClipboardSequenceNumber() == after && UPDATES.load(SeqCst) == 1, b"  and does not when nothing was changed");

        // Promised, and made when it is asked for.
        OpenClipboard(me);
        EmptyClipboard();
        check(EMPTIED.load(SeqCst) == 1, b"the old owner hears WM_DESTROYCLIPBOARD");
        check(SetClipboardData(CF_TEXT, null_mut()).is_null(), b"text promised");
        CloseClipboard();
        check(IsClipboardFormatAvailable(CF_TEXT) != 0, b"  is there");
        OpenClipboard(null_mut());
        let h = GetClipboardData(CF_TEXT);
        check_val(RENDER.load(SeqCst) == CF_TEXT && holds(h, b"late\0"), b"  and made by WM_RENDERFORMAT when taken", RENDER.load(SeqCst) as u64);
        CloseClipboard();
        check(RemoveClipboardFormatListener(me) != 0, b"RemoveClipboardFormatListener");
        set_last_error(0);
        check_val(RemoveClipboardFormatListener(me) == 0 && last_error() == 87, b"  once only", last_error() as u64);
        DestroyWindow(me);
        check(GetClipboardOwner().is_null(), b"a window gone owns nothing");
    }
}

unsafe fn notices() {
    unsafe {
        section(b"power, events and hot keys");
        let me = listener();
        let h = RegisterSuspendResumeNotification(me, 0);
        check(!h.is_null(), b"RegisterSuspendResumeNotification to a window");
        check(UnregisterSuspendResumeNotification(h) != 0, b"  and back");
        set_last_error(0);
        let h = RegisterSuspendResumeNotification(null_mut(), 0);
        check(!h.is_null() && UnregisterSuspendResumeNotification(h) != 0, b"  to no window too");
        set_last_error(0);
        check_val(RegisterSuspendResumeNotification(me, 7).is_null() && last_error() == 87, b"  nor with flags it has not", last_error() as u64);

        // GUID_CONSOLE_DISPLAY_STATE: 0 off, 1 on, 2 dimmed.
        let display = [0x6fe6_9556u32, 0x47a0_704a, 0x8dc2_248f, 0x47da_6f93];
        pump();
        POWER.store(0, SeqCst);
        let h = RegisterPowerSettingNotification(me, &display, 0);
        check(!h.is_null(), b"RegisterPowerSettingNotification for the display");
        let until = GetTickCount() + 500;
        while POWER.load(SeqCst) == 0 && GetTickCount() < until {
            pump();
        }
        check_val(POWER.load(SeqCst) == 1 && POWER_WHAT.load(SeqCst) == 0x8013, b"  which says at once how it is", POWER_WHAT.load(SeqCst) as u64);
        check_val(POWER_LEN.load(SeqCst) == 4 && POWER_IS.load(SeqCst) == 1, b"  on", POWER_IS.load(SeqCst) as u64);
        check(UnregisterPowerSettingNotification(h) != 0, b"  and back");

        EVENTS.store(0, SeqCst);
        let hook = SetWinEventHook(1, 0x7FFF_FFFF, null_mut(), event as usize, 0, GetCurrentThreadId(), 0);
        check(!hook.is_null(), b"SetWinEventHook for this thread");
        EVENTS.store(0, SeqCst);
        NotifyWinEvent(2, me, -25, 0);
        check(EVENTS.load(SeqCst) == 0, b"an event is not told at once");
        pump();
        check_val(EVENTS.load(SeqCst) == 1 && EVENT.load(SeqCst) == 2 && EVENT_WHERE.load(SeqCst) == me as usize,
                  b"  but when the thread looks for messages", EVENT.load(SeqCst) as u64);
        check(EVENT_THREAD.load(SeqCst) == GetCurrentThreadId() && EVENT_OBJECT.load(SeqCst) == -25i32 as u32, b"  with whose it was");
        check(UnhookWinEvent(hook) != 0, b"UnhookWinEvent");
        check(UnhookWinEvent(hook) == 0, b"  once only");
        NotifyWinEvent(2, me, -25, 0);
        pump();
        check(EVENTS.load(SeqCst) == 1, b"  and nothing more is heard");
        set_last_error(0);
        check_val(SetWinEventHook(9, 2, null_mut(), event as usize, 0, 0, 0).is_null() && last_error() == 1426, b"a range backwards", last_error() as u64);
        set_last_error(0);
        check_val(SetWinEventHook(1, 2, null_mut(), event as usize, 0, 0, 4).is_null() && last_error() == 1428, b"in context with no library", last_error() as u64);

        // Ctrl+Alt+Shift+Win+F24: nobody's.
        check(RegisterHotKey(me, 5, 0xF, 0x87) != 0, b"RegisterHotKey");
        set_last_error(0);
        check_val(RegisterHotKey(me, 6, 0xF, 0x87) == 0 && last_error() == 1409, b"  one owner to a key", last_error() as u64);
        check(UnregisterHotKey(me, 5) != 0, b"UnregisterHotKey");
        set_last_error(0);
        check_val(UnregisterHotKey(me, 5) == 0 && last_error() == 1419, b"  once only", last_error() as u64);
        DestroyWindow(me);
    }
}

unsafe fn places() {
    unsafe {
        section(b"points between windows");
        let top = CreateWindowExW(0, w!("ApiTestDesk").as_ptr(), null(), 0x8000_0000, 0, 0, 300, 200, null_mut(), null_mut(), null_mut(), null_mut());
        let child = CreateWindowExW(0, w!("ApiTestDesk").as_ptr(), null(), 0x5000_0000, 20, 30, 100, 80, top, null_mut(), null_mut(), null_mut());
        let mut p = [[1, 2], [11, 12]];
        let r = MapWindowPoints(child, top, p.as_mut_ptr(), 2);
        check_val(p == [[21, 32], [31, 42]] && r == 30 << 16 | 20, b"MapWindowPoints from a child to its parent", r as u32 as u64);
        MapWindowPoints(top, child, p.as_mut_ptr(), 2);
        check(p == [[1, 2], [11, 12]], b"  and back");
        MapWindowPoints(child, null_mut(), p.as_mut_ptr(), 1);
        check(p[0] == [21, 32], b"  and to the screen");
        let mut q = [21, 32];
        check(ScreenToClient(child, &mut q) != 0 && q == [1, 2], b"ScreenToClient of a child");
        check(ClientToScreen(child, &mut q) != 0 && q == [21, 32], b"ClientToScreen");
        set_last_error(0);
        check_val(ClientToScreen(0x7F7F_7F00usize as Handle, &mut q) == 0 && last_error() == 1400, b"  of no window", last_error() as u64);
        set_last_error(0);
        check_val(MapWindowPoints(0x7F7F_7F00usize as Handle, top, p.as_mut_ptr(), 1) == 0 && last_error() == 1400, b"MapWindowPoints from no window", last_error() as u64);
        check(BringWindowToTop(top) != 0, b"BringWindowToTop");
        set_last_error(0);
        check_val(BringWindowToTop(0x7F7F_7F00usize as Handle) == 0 && last_error() == 1400, b"  of no window", last_error() as u64);
        check(WindowFromPoint(0xFFFF_8000_FFFF_8000).is_null(), b"WindowFromPoint far off the screen");
        DestroyWindow(top);
    }
}

/// What Chromium's browser names of user32 and may never call.
unsafe fn named_by_a_browser() {
    unsafe {
        section(b"redrawing, capture, touch and DDE");
        let top = CreateWindowExW(0, w!("STATIC").as_ptr(), w!("top").as_ptr(), 0x8000_0000, 0, 0, 60, 60, null_mut(), null_mut(), null_mut(), null_mut());
        let child = CreateWindowExW(0, w!("STATIC").as_ptr(), w!("child").as_ptr(), 0x4000_0000, 0, 0, 5, 5, top, null_mut(), null_mut(), null_mut());
        set_last_error(0);
        let r = [RedrawWindow(top, null(), null_mut(), 0x101), RedrawWindow(top, null(), null_mut(), 0),
                 RedrawWindow(0x7F7F_7F00usize as Handle, null(), null_mut(), 1)];
        check_val(r == [1, 1, 0] && last_error() == 1400, b"RedrawWindow of a window, with nothing asked, and of no window",
                  last_error() as u64);
        check(RedrawWindow(top, null(), null_mut(), 0x008) == 1 && RedrawWindow(null_mut(), null(), null_mut(), 0x1) == 1,
              b"  to validate one, and of every window");

        let mut affinity = 77;
        set_last_error(0);
        let r = [GetWindowDisplayAffinity(top, &mut affinity), SetWindowDisplayAffinity(top, 0)];
        check_val(r == [1, 1] && affinity == 0, b"a window is in pictures of the screen, and may be told to be", affinity as u64);
        set_last_error(0);
        let of_child = (SetWindowDisplayAffinity(child, 1), last_error(), GetWindowDisplayAffinity(child, &mut affinity), last_error());
        check_val(of_child == (0, 87, 0, 87), b"  a child has no say: ERROR_INVALID_PARAMETER", of_child.1 as u64);
        set_last_error(0);
        let none = (SetWindowDisplayAffinity(null_mut(), 0), last_error());
        let desktop = (SetWindowDisplayAffinity(GetDesktopWindow(), 0), last_error());
        check_val(none == (0, 1400) && desktop == (0, 5), b"  no window, and the desktop, which is not this program's",
                  desktop.1 as u64);

        set_last_error(0);
        check_val(CloseTouchInputHandle(0x1234 as Handle) == 0 && last_error() == 6, b"CloseTouchInputHandle of no such handle",
                  last_error() as u64);
        let mut device = [0u8; 1200];
        set_last_error(0);
        let r = (GetPointerDevice(0x1234 as Handle, device.as_mut_ptr()), last_error(), GetPointerDevice(null_mut(), device.as_mut_ptr()), last_error());
        check_val(r == (0, 6, 0, 87), b"GetPointerDevice of no such device, and of none", r.1 as u64);
        set_last_error(0);
        let r = [RegisterPointerDeviceNotifications(top, 0), RegisterPointerDeviceNotifications(top, 1),
                 RegisterPointerDeviceNotifications(0x7F7F_7F00usize as Handle, 0)];
        check_val(r == [1, 0, 0] && last_error() == 1400, b"RegisterPointerDeviceNotifications: once for a window, and of no window",
                  last_error() as u64);
        set_last_error(0);
        check_val(GetAutoRotationState(null_mut()) == 0 && last_error() == 87, b"GetAutoRotationState with nowhere to say",
                  last_error() as u64);
        let input = [0u8; 40];
        set_last_error(0);
        let r = (SendInput(0, input.as_ptr(), 40), last_error(), SendInput(1, input.as_ptr(), 39), last_error(),
                 SendInput(1, null(), 40), last_error());
        check_val(r == (0, 87, 0, 87, 0, 998), b"SendInput of nothing, of a wrong size, from nowhere", r.5 as u64);
        DestroyWindow(top);

        let mut dde = 0;
        let r = [DdeInitializeW(&mut dde, null(), 0x10, 5), DdeInitializeW(&mut dde, null(), 0x10, 0)];
        check_val(r == [0x4006, 0] && dde != 0 && DdeGetLastError(dde) == 0, b"DdeInitializeW: an instance, with no error yet", r[0] as u64);
        let service = DdeCreateStringHandleW(dde, w!("muninn-no-such-service").as_ptr(), 1200);
        let again = DdeCreateStringHandleW(dde, w!("MUNINN-no-such-SERVICE").as_ptr(), 1200);
        let topic = DdeCreateStringHandleW(dde, w!("Topic").as_ptr(), 0);
        check_val(!service.is_null() && service == again && !topic.is_null() && topic != service && service as usize >= 0xC000,
                  b"DdeCreateStringHandleW: one handle for the same letters in either case", service as u64);
        let r = (DdeCreateStringHandleW(dde, w!("").as_ptr(), 1200), DdeGetLastError(dde),
                 DdeCreateStringHandleW(dde, w!("x").as_ptr(), 7), DdeGetLastError(dde));
        check_val(r == (null_mut(), 0, null_mut(), 0x4006), b"  none for no text, nor for a code page there is not", r.3 as u64);
        let r = (DdeConnect(dde, service, topic, null()), DdeGetLastError(dde), DdeGetLastError(dde));
        check_val(r == (null_mut(), 0x400A, 0), b"DdeConnect: nobody answers, DMLERR_NO_CONV_ESTABLISHED, said once", r.1 as u64);
        let mut result = 77;
        let r = (DdeClientTransaction(null(), 0, null_mut(), topic, 1, 0x20B0, 1000, &mut result), DdeGetLastError(dde), result);
        check_val(r == (null_mut(), 0x4006, 77), b"DdeClientTransaction in no conversation", r.1 as u64);
        let r = (DdeDisconnect(null_mut()), DdeGetLastError(dde));
        check_val(r == (0, 0x4006), b"DdeDisconnect of none", r.1 as u64);
        let r = [DdeFreeStringHandle(dde, service), DdeFreeStringHandle(dde, again), DdeFreeStringHandle(dde, service),
                 DdeFreeStringHandle(dde, null_mut()), DdeFreeStringHandle(dde, 0x1234 as Handle)];
        check_val(r == [1, 1, 1, 1, 0], b"DdeFreeStringHandle, and of what is no string handle", r[4] as u64);
        let r = (DdeUninitialize(dde), DdeUninitialize(dde), DdeGetLastError(dde));
        check_val(r == (1, 0, 0x4006), b"DdeUninitialize, once", r.2 as u64);
    }
}

unsafe fn small() {
    unsafe {
        section(b"letters, layouts and counts");
        let mut t = [b'a' as u16, 0xE9, 0xFF, b'1' as u16, 0x3B1, 0x451, 0];
        check(CharUpperW(t.as_mut_ptr()) == t.as_mut_ptr() && t == [b'A' as u16, 0xC9, 0x178, b'1' as u16, 0x391, 0x401, 0],
              b"CharUpperW of a string, in place");
        check(CharUpperW(b'q' as usize as *mut u16) as usize == b'Q' as usize, b"  of one letter");
        check(CharLowerW(0xC9 as *mut u16) as usize == 0xE9, b"CharLowerW of one");
        CharLowerW(t.as_mut_ptr());
        check(t == [b'a' as u16, 0xE9, 0xFF, b'1' as u16, 0x3B1, 0x451, 0], b"  of a string");
        // The OEM page, 437: what it has, what it has something like, and `_`.
        let wide = [b'A' as u16, 0xE9, 0x20AC, 0x263A, 0xF1, 0xA0, b'z' as u16, 0xD83D, 0xDE00];
        let mut oem = [0xAAu8; 10];
        let ok = CharToOemBuffW(wide.as_ptr(), oem.as_mut_ptr(), 9);
        check_val(ok == 1 && oem == [0x41, 0x82, 0x5F, 0x01, 0xA4, 0xFF, 0x7A, 0x5F, 0x5F, 0xAA],
                  b"CharToOemBuffW: page 437's bytes, and _ for what it has not got", oem[2] as u64);
        let from = [0x41u8, 0x82, 0xA4, 0xFF, 0x01, 0xB0, 0xE1, 0x0F, 0x14, 0x15, 0];
        let mut ansi = [0xAAu8; 12];
        let ok = OemToCharBuffA(from.as_ptr(), ansi.as_mut_ptr(), 10);
        check_val(ok == 1 && ansi == [0x41, 0xE9, 0xF1, 0xA0, 0x01, 0xA6, 0xDF, 0xA4, 0xB6, 0xA7, 0xAA, 0xAA],
                  b"OemToCharBuffA: the ANSI page's, three control bytes as their pictures", ansi[7] as u64);
        let mut ansi = [0xAAu8; 12];
        let ok = OemToCharA(from.as_ptr(), ansi.as_mut_ptr());
        check_val(ok == 1 && ansi[9..] == [0xA7, 0, 0xAA], b"OemToCharA: a string, with its end", ansi[10] as u64);
        check(CharToOemBuffW(null_mut(), oem.as_mut_ptr(), 1) == 0 && CharToOemBuffW(wide.as_ptr(), oem.as_mut_ptr(), 0) == 1,
              b"  nothing from nowhere, and none is done at once");
        let keys = [MapVirtualKeyExW(0x41, 0, null_mut()), MapVirtualKeyExW(0x1E, 1, null_mut()), MapVirtualKeyExW(0x41, 2, null_mut())];
        check_val(keys == [0x1E, 0x41, 0x41], b"MapVirtualKeyExW: A is scan code 0x1E and back", keys[0] as u64);
        set_last_error(0);
        check_val(IsWindowArranged(null_mut()) == 0 && last_error() == 87, b"IsWindowArranged of no window", last_error() as u64);
        set_last_error(0);
        let short = [16u32, 0, 0, 0];
        check_val(FlashWindowEx(short.as_ptr()) == 0 && last_error() == 87, b"FlashWindowEx wants its record's size",
                  last_error() as u64);
        let n = GetKeyboardLayoutList(0, null_mut());
        let mut all = [null_mut(); 16];
        check(n > 0 && GetKeyboardLayoutList(16, all.as_mut_ptr()) == n.min(16), b"GetKeyboardLayoutList");
        let mine = GetKeyboardLayout(0);
        check_val(mine as usize == 0x0409_0409 && all.contains(&mine), b"  this thread's, US English, among them", mine as u64);
        let mut keys = [0u8; 256];
        let mut out = [0u16; 4];
        check(ToUnicodeEx(b'A' as u32, 0x1E, keys.as_ptr(), out.as_mut_ptr(), 4, 0, mine) == 1 && out[0] == b'a' as u16, b"ToUnicodeEx");
        keys[0x10] = 0x80;
        check(ToUnicodeEx(b'A' as u32, 0x1E, keys.as_ptr(), out.as_mut_ptr(), 4, 0, mine) == 1 && out[0] == b'A' as u16, b"  with Shift");
        let mut info = [8u32, 0];
        check(GetLastInputInfo(&mut info) != 0 && info[1] <= GetTickCount(), b"GetLastInputInfo is in the past");
        info[0] = 4;
        check(GetLastInputInfo(&mut info) == 0, b"  and wants its size right");
        let was = GetGuiResources(GetCurrentProcess(), 1);
        let one = listener();
        check_val(GetGuiResources(GetCurrentProcess(), 1) == was + 1, b"GetGuiResources counts a window made", was as u64);
        DestroyWindow(one);
        check(DefRawInputProc(null(), 0, 24) == 0, b"DefRawInputProc");
        check(DefRawInputProc(null(), 0, 20) == -1, b"  with a header of the wrong size");
    }
}

pub fn run() {
    unsafe {
        let mut c: Class = core::mem::zeroed();
        c.size = core::mem::size_of::<Class>() as u32;
        c.f = hears as usize;
        c.name = w!("ApiTestDesk").as_ptr();
        RegisterClassExW(&c);
        clipboard();
        notices();
        places();
        small();
        named_by_a_browser();
    }
}
