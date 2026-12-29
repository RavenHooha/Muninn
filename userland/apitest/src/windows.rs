//! Windows no one sees, and messages: classes, the messages a window is
//! made and ended with, a queue for each thread, posting and sending
//! between threads, timers, waiting for messages, and window stations
//! (user32/src/wm.rs, queue.rs, station.rs). Every answer expected here
//! is the one Windows 11 gave when this was run there.

use crate::{last_error, section, set_last_error, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering::SeqCst};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn Sleep(ms: u32);
    fn GetTickCount64() -> u64;
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(c: *const Class) -> u16;
    fn UnregisterClassW(name: *const u16, instance: Handle) -> i32;
    fn GetClassInfoExW(instance: Handle, name: *const u16, c: *mut Class) -> i32;
    fn GetClassNameW(window: Handle, into: *mut u16, room: i32) -> i32;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn IsWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, m: u32, wp: usize, lp: isize) -> isize;
    fn GetWindowLongPtrW(window: Handle, index: i32) -> isize;
    fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize;
    fn GetClassLongPtrW(window: Handle, index: i32) -> usize;
    fn SetPropW(window: Handle, name: *const u16, value: Handle) -> i32;
    fn GetPropW(window: Handle, name: *const u16) -> Handle;
    fn RemovePropW(window: Handle, name: *const u16) -> Handle;
    fn GetParent(window: Handle) -> Handle;
    fn GetAncestor(window: Handle, how: u32) -> Handle;
    fn SetParent(window: Handle, parent: Handle) -> Handle;
    fn IsChild(parent: Handle, window: Handle) -> i32;
    fn GetWindow(window: Handle, how: u32) -> Handle;
    fn GetWindowThreadProcessId(window: Handle, process: *mut u32) -> u32;
    fn FindWindowExW(parent: Handle, after: Handle, class: *const u16, name: *const u16) -> Handle;
    fn EnumThreadWindows(thread: u32, f: usize, data: isize) -> i32;
    fn GetWindowTextW(window: Handle, into: *mut u16, room: i32) -> i32;
    fn SetWindowTextW(window: Handle, text: *const u16) -> i32;
    fn GetWindowTextLengthW(window: Handle) -> i32;
    fn EnableWindow(window: Handle, on: i32) -> i32;
    fn IsWindowEnabled(window: Handle) -> i32;
    fn IsWindowVisible(window: Handle) -> i32;

    fn PeekMessageW(m: *mut Msg, window: Handle, first: u32, last: u32, how: u32) -> i32;
    fn GetMessageW(m: *mut Msg, window: Handle, first: u32, last: u32) -> i32;
    fn DispatchMessageW(m: *const Msg) -> isize;
    fn PostMessageW(window: Handle, m: u32, wp: usize, lp: isize) -> i32;
    fn PostThreadMessageW(thread: u32, m: u32, wp: usize, lp: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn SendMessageW(window: Handle, m: u32, wp: usize, lp: isize) -> isize;
    fn SendMessageTimeoutW(window: Handle, m: u32, wp: usize, lp: isize, how: u32, ms: u32, out: *mut usize) -> isize;
    fn SendNotifyMessageW(window: Handle, m: u32, wp: usize, lp: isize) -> i32;
    fn InSendMessage() -> i32;
    fn ReplyMessage(answer: isize) -> i32;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn GetQueueStatus(which: u32) -> u32;
    fn GetMessageTime() -> i32;
    fn SetTimer(window: Handle, id: usize, ms: u32, f: usize) -> usize;
    fn KillTimer(window: Handle, id: usize) -> i32;
    fn MsgWaitForMultipleObjectsEx(n: u32, h: *const Handle, ms: u32, mask: u32, flags: u32) -> u32;

    fn GetProcessWindowStation() -> Handle;
    fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, security: *mut c_void) -> Handle;
    fn SetProcessWindowStation(h: Handle) -> i32;
    fn CloseWindowStation(h: Handle) -> i32;
    fn GetThreadDesktop(thread: u32) -> Handle;
    fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> Handle;
    fn CreateDesktopW(name: *const u16, device: *const u16, mode: *const c_void, flags: u32, access: u32, security: *mut c_void) -> Handle;
    fn SetThreadDesktop(h: Handle) -> i32;
    fn CloseDesktop(h: Handle) -> i32;
    fn GetUserObjectInformationW(h: Handle, what: i32, into: *mut c_void, room: u32, need: *mut u32) -> i32;
}

#[repr(C)]
struct Class {
    size: u32, style: u32, proc_: usize, extra_class: i32, extra_window: i32, instance: Handle,
    icon: Handle, cursor: Handle, background: Handle, menu: *const u16, name: *const u16, small: Handle,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Msg { window: Handle, message: u32, wp: usize, lp: isize, time: u32, x: i32, y: i32, private: u32 }
const NO_MSG: Msg = Msg { window: null_mut(), message: 0, wp: 0, lp: 0, time: 0, x: 0, y: 0, private: 0 };

#[repr(C)]
struct Create { param: *mut c_void, instance: Handle, menu: Handle, parent: Handle, cy: i32, cx: i32, y: i32, x: i32, style: i32, name: *const u16, class: *const u16, ex: u32 }

fn check(what: &[u8], ok: bool) -> bool { crate::check(ok, what) }
fn check_val(what: &[u8], ok: bool, value: u64) -> bool { crate::check_val(ok, what, value) }

/// Text in UTF-16 with its end, short enough to keep on the stack.
struct Wide { text: [u16; 96], n: usize }
impl core::ops::Deref for Wide {
    type Target = [u16];
    fn deref(&self) -> &[u16] { &self.text[..self.n] }
}
fn w(s: &str) -> Wide {
    let mut out = Wide { text: [0; 96], n: 0 };
    for c in s.encode_utf16() { out.text[out.n] = c; out.n += 1; }
    out.n += 1;
    out
}

const MESSAGE_ONLY: Handle = -3isize as Handle;
const USER: u32 = 0x400;
const QUIT: u32 = 0x12;
const TIMER: u32 = 0x113;
const REMOVE: u32 = 1;
const ALLINPUT: u32 = 0x4FF;

/// The messages the procedure below was given, in order.
static HEARD: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];
static HEARD_N: AtomicUsize = AtomicUsize::new(0);
static PARAM: AtomicUsize = AtomicUsize::new(0);
static ON_NCCREATE: AtomicIsize = AtomicIsize::new(1);
static ON_CREATE: AtomicIsize = AtomicIsize::new(0);
static IN_SEND: AtomicU32 = AtomicU32::new(99);
static SEND_THREAD: AtomicU32 = AtomicU32::new(0);

fn hear(m: u32) {
    let n = HEARD_N.fetch_add(1, SeqCst);
    if n < 64 { HEARD[n].store(m, SeqCst); }
}
fn forget() { HEARD_N.store(0, SeqCst); }
fn heard(want: &[u32]) -> bool {
    let n = HEARD_N.load(SeqCst);
    let ok = n == want.len() && want.iter().enumerate().all(|(i, &m)| HEARD[i].load(SeqCst) == m);
    if !ok { for i in 0..n.min(64) { check_val(b"  heard instead", false, HEARD[i].load(SeqCst) as u64); } }
    ok
}

unsafe extern "system" fn procedure(window: Handle, m: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        // 0x90 is the visual styles' own message, sent and documented by
        // nobody else.
        if m != 0x90 { hear(m); }
        match m {
            0x81 => {
                PARAM.store((*(lp as *const Create)).param as usize, SeqCst);
                if ON_NCCREATE.load(SeqCst) == 0 { return 0; }
            }
            1 => return ON_CREATE.load(SeqCst),
            0x401 => return (wp as isize) + lp,
            0x402 => { IN_SEND.store(InSendMessage() as u32, SeqCst); SEND_THREAD.store(GetCurrentThreadId(), SeqCst); return 77; }
            0x403 => { let r = ReplyMessage(5); Sleep(120); return r as isize + 100; }
            0x404 => { Sleep(400); return 1; }
            0x405 => return SendMessageW(wp as Handle, 0x401, 20, lp),
            _ => {}
        }
        DefWindowProcW(window, m, wp, lp)
    }
}

fn class(name: *const u16, extra_class: i32, extra_window: i32) -> Class {
    Class {
        size: 80, style: 0, proc_: procedure as *const () as usize, extra_class, extra_window,
        instance: unsafe { GetModuleHandleW(null()) }, icon: null_mut(), cursor: null_mut(),
        background: null_mut(), menu: null(), name, small: null_mut(),
    }
}

unsafe fn hidden(name: *const u16, parent: Handle, style: u32, param: usize) -> Handle {
    unsafe { CreateWindowExW(0, name, null(), style, 0, 0, 0, 0, parent, null_mut(), GetModuleHandleW(null()), param as *mut c_void) }
}

/// Takes everything waiting, and says how many there were.
unsafe fn drain() -> usize {
    unsafe {
        let mut m = NO_MSG;
        let mut n = 0;
        while PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 { n += 1; }
        n
    }
}

pub fn run() {
    unsafe {
        classes();
        making();
        belonging();
        queue();
        threads();
        timers();
        waiting();
        stations();
    }
}

unsafe fn classes() {
    unsafe {
        section(b"window classes");
        let me = GetModuleHandleW(null());
        let long = w("Chrome_a_name_well_past_thirty_one_characters_long_MessageWindow");
        let atom = RegisterClassExW(&class(long.as_ptr(), 8, 16));
        check_val(b"RegisterClassExW", atom >= 0xC000, atom as u64);
        set_last_error(0);
        check(b"the same class twice", RegisterClassExW(&class(long.as_ptr(), 8, 16)) == 0);
        check_val(b"  is ERROR_CLASS_ALREADY_EXISTS", last_error() == 1410, last_error() as u64);
        let near = w("Chrome_a_name_well_past_thirty_one_characters_long_Other");
        let other = RegisterClassExW(&class(near.as_ptr(), 0, 0));
        check(b"a name that differs after thirty-one characters is another class", other != 0 && other != atom);
        let mut c = class(null(), 0, 0);
        c.style = 7; c.proc_ = 0;
        check_val(b"GetClassInfoExW", GetClassInfoExW(me, long.as_ptr(), &mut c) == atom as i32, 0);
        check(b"  gives what was registered", c.proc_ == procedure as *const () as usize && c.extra_window == 16 && c.extra_class == 8 && c.style == 0);
        check(b"  by atom too", GetClassInfoExW(me, atom as usize as *const u16, &mut c) == atom as i32);
        set_last_error(0);
        check(b"a class nobody registered", GetClassInfoExW(me, w("NoSuchClassAnywhere").as_ptr(), &mut c) == 0);
        check_val(b"  is ERROR_CLASS_DOES_NOT_EXIST", last_error() == 1411, last_error() as u64);
        let mut bad = class(w("Bad").as_ptr(), 0, 0);
        bad.size = 12;
        set_last_error(0);
        check_val(b"a wrong size is refused", RegisterClassExW(&bad) == 0 && last_error() == 87, last_error() as u64);
        set_last_error(0);
        check(b"a window of a class nobody registered", hidden(w("NoSuchClassAnywhere").as_ptr(), MESSAGE_ONLY, 0, 0).is_null());
        check_val(b"  is ERROR_CANNOT_FIND_WND_CLASS", last_error() == 1407, last_error() as u64);
        let win = hidden(w("CHROME_A_NAME_WELL_PAST_THIRTY_ONE_CHARACTERS_LONG_MESSAGEWINDOW").as_ptr(), MESSAGE_ONLY, 0, 0);
        check(b"class names match in any case", !win.is_null());
        let mut name = [0u16; 80];
        let n = GetClassNameW(win, name.as_mut_ptr(), 80);
        check_val(b"GetClassNameW gives the registered name", n == 64 && name[0] == b'C' as u16 && name[1] == b'h' as u16, n as u64);
        let n = GetClassNameW(win, name.as_mut_ptr(), 7);
        check_val(b"  cut to fit", n == 6 && name[6] == 0, n as u64);
        check_val(b"GetClassLongPtrW GCW_ATOM", GetClassLongPtrW(win, -32) == atom as usize, GetClassLongPtrW(win, -32) as u64);
        check(b"  GCLP_WNDPROC", GetClassLongPtrW(win, -24) == procedure as *const () as usize);
        set_last_error(0);
        check(b"a class with a window cannot be unregistered", UnregisterClassW(long.as_ptr(), me) == 0);
        check_val(b"  ERROR_CLASS_HAS_WINDOWS", last_error() == 1412, last_error() as u64);
        DestroyWindow(win);
        check(b"  and can once it has none", UnregisterClassW(atom as usize as *const u16, me) != 0);
        set_last_error(0);
        check_val(b"  but not twice", UnregisterClassW(long.as_ptr(), me) == 0 && last_error() == 1411, last_error() as u64);
        UnregisterClassW(near.as_ptr(), me);
        let a = RegisterWindowMessageW(w("Muninn check one").as_ptr());
        let b = RegisterWindowMessageW(w("Muninn check two").as_ptr());
        check(b"RegisterWindowMessageW gives each name its own number", a >= 0xC000 && b >= 0xC000 && a != b);
        check(b"  the same for the same name in any case", RegisterWindowMessageW(w("MUNINN CHECK ONE").as_ptr()) == a);
        check(b"  and clipboard formats share the table", RegisterClipboardFormatW(w("Muninn check two").as_ptr()) == b);
    }
}

unsafe fn making() {
    unsafe {
        section(b"making and ending a window");
        let name = w("MuninnHidden");
        RegisterClassExW(&class(name.as_ptr(), 0, 16));
        drain();
        forget();
        let win = hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0x1234_5678_9ABC);
        check(b"a message-only window", !win.is_null());
        check(b"  hears WM_NCCREATE, WM_NCCALCSIZE, WM_CREATE", heard(&[0x24, 0x81, 0x83, 1]) );
        check_val(b"  with the caller's parameter", PARAM.load(SeqCst) == 0x1234_5678_9ABC, PARAM.load(SeqCst) as u64);
        check(b"a handle fits in thirty-two bits", win as usize <= u32::MAX as usize);
        check(b"IsWindow", IsWindow(win) != 0);
        check(b"  not visible", IsWindowVisible(win) == 0);
        check(b"  enabled", IsWindowEnabled(win) != 0);
        check_val(b"GWLP_USERDATA starts at nought", GetWindowLongPtrW(win, -21) == 0, 0);
        SetWindowLongPtrW(win, -21, 0x7777_0000_1111);
        check(b"  and keeps sixty-four bits", GetWindowLongPtrW(win, -21) == 0x7777_0000_1111);
        check(b"extra bytes", SetWindowLongPtrW(win, 8, -5) == 0 && GetWindowLongPtrW(win, 8) == -5);
        set_last_error(0);
        check_val(b"  past the end is ERROR_INVALID_INDEX", GetWindowLongPtrW(win, 16) == 0 && last_error() == 1413, last_error() as u64);
        check(b"  and across the end", { set_last_error(0); GetWindowLongPtrW(win, 12) == 0 && last_error() == 1413 });
        check_val(b"GWL_STYLE", GetWindowLongPtrW(win, -16) == 0x04C0_0000, GetWindowLongPtrW(win, -16) as u64);
        let mut pid = 0;
        check(b"GetWindowThreadProcessId", GetWindowThreadProcessId(win, &mut pid) == GetCurrentThreadId() && pid == GetCurrentProcessId());
        let prop = w("a property");
        check(b"SetPropW", SetPropW(win, prop.as_ptr(), 0x55 as Handle) != 0);
        check(b"GetPropW", GetPropW(win, w("A Property").as_ptr()) as usize == 0x55);
        check(b"RemovePropW", RemovePropW(win, prop.as_ptr()) as usize == 0x55 && GetPropW(win, prop.as_ptr()).is_null());
        check(b"no text to begin with", GetWindowTextLengthW(win) == 0);
        let long = w("A title rather longer than any small fixed table would keep, with \u{e9} and \u{4e2d} in it");
        check(b"SetWindowTextW", SetWindowTextW(win, long.as_ptr()) != 0);
        let mut text = [0u16; 128];
        let n = GetWindowTextW(win, text.as_mut_ptr(), 128) as usize;
        check_val(b"  and back whole", n == long.len() - 1 && text[..n] == long[..n], n as u64);
        check_val(b"  or cut", GetWindowTextW(win, text.as_mut_ptr(), 8) == 7 && text[7] == 0, 0);
        forget();
        check(b"DestroyWindow", DestroyWindow(win) != 0);
        check(b"  hears WM_DESTROY, WM_NCDESTROY", heard(&[2, 0x82]));
        check(b"  and is no window", IsWindow(win) == 0);
        set_last_error(0);
        check_val(b"  twice is ERROR_INVALID_WINDOW_HANDLE", DestroyWindow(win) == 0 && last_error() == 1400, last_error() as u64);
        let next = hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0);
        check(b"a new window is not mistaken for the old", next != win && IsWindow(win) == 0);
        DestroyWindow(next);

        ON_NCCREATE.store(0, SeqCst);
        forget();
        check(b"WM_NCCREATE refused makes no window", hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0).is_null());
        check(b"  and WM_NCDESTROY follows", heard(&[0x24, 0x81, 0x82]));
        ON_NCCREATE.store(1, SeqCst);
        ON_CREATE.store(-1, SeqCst);
        forget();
        check(b"WM_CREATE answered -1 makes no window", hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0).is_null());
        check(b"  and it is destroyed", heard(&[0x24, 0x81, 0x83, 1, 2, 0x82]));
        ON_CREATE.store(0, SeqCst);
        // A hidden top-level window, which many programs use for messages.
        forget();
        let top = hidden(name.as_ptr(), null_mut(), 0x8000_0000, 0);
        check(b"a hidden popup hears no WM_GETMINMAXINFO, but its size and place", heard(&[0x81, 0x83, 1, 5, 3]));
        check(b"  parent none", GetParent(top).is_null());
        forget();
        DestroyWindow(top);
        check(b"  ends with WM_DESTROY, WM_NCDESTROY", heard(&[2, 0x82]));
    }
}

static SEEN: AtomicUsize = AtomicUsize::new(0);
static WANTED: AtomicUsize = AtomicUsize::new(0);
extern "system" fn each(window: Handle, data: isize) -> i32 {
    if data == 9 && window as usize == WANTED.load(SeqCst) { SEEN.fetch_add(1, SeqCst); }
    1
}

unsafe fn belonging() {
    unsafe {
        section(b"parents, children and finding");
        let name = w("MuninnHidden");
        let a = hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0);
        let root = GetAncestor(a, 1);
        check(b"a message-only window has a parent to GetAncestor", !root.is_null());
        check(b"  none to GetParent", GetParent(a).is_null());
        let child = hidden(name.as_ptr(), a, 0x4000_0000, 0);
        let second = hidden(name.as_ptr(), a, 0x4000_0000, 0);
        check(b"a child", !child.is_null() && GetParent(child) == a && IsChild(a, child) != 0 && IsChild(child, a) == 0);
        check(b"GetWindow GW_CHILD is the first made", GetWindow(a, 5) == child);
        check(b"  GW_HWNDNEXT", GetWindow(child, 2) == second && GetWindow(second, 2).is_null());
        check(b"  GW_HWNDPREV", GetWindow(second, 3) == child);
        check(b"GetAncestor GA_ROOT", GetAncestor(child, 2) == a);
        check(b"SetParent answers the old one", SetParent(second, child) == a && GetParent(second) == child);
        check(b"  a grandchild is a child", IsChild(a, second) != 0);
        SetWindowTextW(a, w("Muninn find me").as_ptr());
        check(b"FindWindowExW finds a message-only window", FindWindowExW(MESSAGE_ONLY, null_mut(), name.as_ptr(), w("muninn FIND me").as_ptr()) == a);
        check(b"  and so does looking nowhere in particular", FindWindowExW(null_mut(), null_mut(), name.as_ptr(), w("Muninn find me").as_ptr()) == a);
        check(b"  but not in another window", FindWindowExW(child, null_mut(), name.as_ptr(), w("Muninn find me").as_ptr()).is_null());
        forget();
        let sized = CreateWindowExW(0, name.as_ptr(), null(), 0x4000_0000, 3, 4, 50, 60, a, 5 as Handle, null_mut(), null_mut());
        check(b"a child of a size hears", heard(&[0x81, 0x83, 1, 5, 3, 0x210]));
        check_val(b"  GWL_STYLE", GetWindowLongPtrW(sized, -16) == 0x4000_0000, GetWindowLongPtrW(sized, -16) as u64);
        check_val(b"  GWLP_ID", GetWindowLongPtrW(sized, -12) == 5, GetWindowLongPtrW(sized, -12) as u64);
        forget();
        DestroyWindow(sized);
        check(b"  and at its end", heard(&[0x210, 2, 0x82]));
        let popup = hidden(name.as_ptr(), null_mut(), 0x8000_0000, 0);
        WANTED.store(popup as usize, SeqCst);
        SEEN.store(0, SeqCst);
        EnumThreadWindows(GetCurrentThreadId(), each as *const () as usize, 9);
        check_val(b"EnumThreadWindows finds a popup", SEEN.load(SeqCst) == 1, SEEN.load(SeqCst) as u64);
        WANTED.store(a as usize, SeqCst);
        SEEN.store(0, SeqCst);
        EnumThreadWindows(GetCurrentThreadId(), each as *const () as usize, 9);
        check_val(b"  not a message-only window", SEEN.load(SeqCst) == 0, SEEN.load(SeqCst) as u64);
        check(b"EnableWindow answers whether it was off", EnableWindow(child, 0) == 0 && IsWindowEnabled(child) == 0 && EnableWindow(child, 1) != 0);
        DestroyWindow(popup);
        forget();
        DestroyWindow(a);
        check(b"a parent takes its children with it", IsWindow(child) == 0 && IsWindow(second) == 0);
        check(b"  WM_DESTROY from the top down, WM_NCDESTROY from the bottom up", heard(&[2, 2, 2, 0x82, 0x82, 0x82]));
    }
}

unsafe fn queue() {
    unsafe {
        section(b"a thread's messages");
        let name = w("MuninnHidden");
        let a = hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0);
        let b = hidden(name.as_ptr(), MESSAGE_ONLY, 0, 0);
        drain();
        let mut m = NO_MSG;
        check(b"nothing waiting", PeekMessageW(&mut m, null_mut(), 0, 0, 0) == 0);
        PostMessageW(a, USER + 10, 1, 2);
        PostMessageW(b, USER + 11, 3, 4);
        PostThreadMessageW(GetCurrentThreadId(), USER + 12, 5, 6);
        PostMessageW(null_mut(), USER + 13, 7, 8);
        check(b"a look leaves it", PeekMessageW(&mut m, null_mut(), 0, 0, 0) != 0 && m.message == USER + 10 && PeekMessageW(&mut m, null_mut(), 0, 0, 0) != 0 && m.message == USER + 10);
        check(b"for one window", PeekMessageW(&mut m, b, 0, 0, REMOVE) != 0 && m.message == USER + 11 && m.window == b && m.wp == 3 && m.lp == 4);
        check(b"for no window", PeekMessageW(&mut m, -1isize as Handle, 0, 0, REMOVE) != 0 && m.message == USER + 12 && m.window.is_null());
        check(b"by number", PeekMessageW(&mut m, null_mut(), USER + 13, USER + 13, REMOVE) != 0 && m.lp == 8);
        check(b"and the first is still there", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.window == a && m.wp == 1);
        check(b"  with a time", (GetMessageTime() as u32) == m.time && m.time != 0);
        check(b"then nothing", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) == 0);

        for i in 0..500 { PostMessageW(a, USER + 20, i, 0); }
        let mut ok = true;
        for i in 0..500 { ok &= PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.wp == i; }
        check(b"five hundred messages in order", ok);

        PostQuitMessage(42);
        PostMessageW(a, USER + 21, 0, 0);
        check(b"a quit waits for what was posted", GetMessageW(&mut m, null_mut(), 0, 0) != 0 && m.message == USER + 21);
        check(b"  then ends the loop", GetMessageW(&mut m, null_mut(), 0, 0) == 0 && m.message == QUIT && m.wp == 42);
        check(b"  once", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) == 0);

        PostMessageW(a, 0x401, 30, 12);
        PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE);
        check(b"DispatchMessageW gives the procedure's answer", DispatchMessageW(&m) == 42);
        check(b"SendMessageW", SendMessageW(a, 0x401, 5, 6) == 11);
        SendMessageW(a, 0x402, 0, 0);
        check(b"  from the same thread is not InSendMessage", IN_SEND.load(SeqCst) == 0);
        set_last_error(0);
        check_val(b"to no window", SendMessageW(0x7FFF_1234 as Handle, 0x401, 5, 6) == 0 && last_error() == 1400, last_error() as u64);
        set_last_error(0);
        check_val(b"posted to no window", PostMessageW(0x7FFF_1234 as Handle, 0x401, 5, 6) == 0 && last_error() == 1400, last_error() as u64);
        set_last_error(0);
        check_val(b"posted to no thread", PostThreadMessageW(0x7FFF_FFF0, 0x401, 5, 6) == 0 && last_error() == 1444, last_error() as u64);
        set_last_error(0);
        check_val(b"GetMessageW for no window fails", GetMessageW(&mut m, 0x7FFF_1234 as Handle, 0, 0) == -1 && last_error() == 1400, last_error() as u64);

        PostMessageW(b, USER + 22, 0, 0);
        PostMessageW(a, USER + 23, 0, 0);
        DestroyWindow(b);
        check(b"a window's messages go with it", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.message == USER + 23);
        GetQueueStatus(ALLINPUT);
        check_val(b"GetQueueStatus of nothing", GetQueueStatus(ALLINPUT) == 0, GetQueueStatus(ALLINPUT) as u64);
        PostMessageW(a, USER + 24, 0, 0);
        let q = GetQueueStatus(ALLINPUT);
        check_val(b"  of a posted message, new", q == 0x0108_0108 || q == 0x0008_0008, q as u64);
        let q = GetQueueStatus(ALLINPUT);
        check_val(b"  asked again, waiting but not new", q == 0x0108_0000 || q == 0x0008_0000, q as u64);
        drain();
        DestroyWindow(a);
    }
}

static WINDOW: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicUsize = AtomicUsize::new(0);
static TOOK: AtomicU32 = AtomicU32::new(0);
static PUMP: AtomicBool = AtomicBool::new(true);

unsafe extern "system" fn other(_: *mut c_void) -> u32 {
    unsafe {
        WINDOW.store(hidden(w("MuninnHidden").as_ptr(), MESSAGE_ONLY, 0, 0) as usize, SeqCst);
        SetEvent(READY.load(SeqCst) as Handle);
        while !PUMP.load(SeqCst) { Sleep(1); }
        let mut m = NO_MSG;
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == USER + 30 { TOOK.fetch_add(1, SeqCst); }
            DispatchMessageW(&m);
        }
        m.wp as u32
    }
}

unsafe fn threads() {
    unsafe {
        section(b"between threads");
        let ready = CreateEventW(null_mut(), 0, 0, null());
        READY.store(ready as usize, SeqCst);
        let mut id = 0;
        let t = CreateThread(null_mut(), 0, other as *const () as usize, null_mut(), 0, &mut id);
        WaitForSingleObject(ready, 5000);
        let far = WINDOW.load(SeqCst) as Handle;
        check(b"another thread's window", IsWindow(far) != 0 && GetWindowThreadProcessId(far, null_mut()) == id);
        set_last_error(0);
        check_val(b"  is not ours to destroy", DestroyWindow(far) == 0 && last_error() == 5, last_error() as u64);
        let began = GetTickCount64();
        check(b"SendMessageW to it", SendMessageW(far, 0x401, 40, 2) == 42);
        SendMessageW(far, 0x402, 0, 0);
        check_val(b"  runs on its thread, InSendMessage", SEND_THREAD.load(SeqCst) == id && IN_SEND.load(SeqCst) == 1, IN_SEND.load(SeqCst) as u64);
        for _ in 0..200 { SendMessageW(far, 0x401, 1, 1); }
        let took = GetTickCount64() - began;
        check_val(b"  two hundred of them promptly", took < 400, took);
        let near = hidden(w("MuninnHidden").as_ptr(), MESSAGE_ONLY, 0, 0);
        check(b"  and it may send back while we wait", SendMessageW(far, 0x405, near as usize, 3) == 23);
        let began = GetTickCount64();
        let r = SendMessageW(far, 0x403, 0, 0);
        check_val(b"ReplyMessage lets the sender go early", r == 5 && GetTickCount64() - began < 100, r as u64);
        let mut out = 0usize;
        SendMessageW(far, 0x401, 0, 0);
        set_last_error(0);
        let r = SendMessageTimeoutW(far, 0x404, 0, 0, 0, 50, &mut out);
        check_val(b"SendMessageTimeoutW gives up", r == 0 && last_error() == 1460, last_error() as u64);
        let r = SendMessageTimeoutW(far, 0x401, 3, 4, 0, 2000, &mut out);
        check_val(b"  or answers", r != 0 && out == 7, out as u64);
        TOOK.store(0, SeqCst);
        for _ in 0..1000 { PostMessageW(far, USER + 30, 0, 0); }
        SendNotifyMessageW(far, 0x402, 0, 0);
        SendMessageW(far, 0x401, 0, 0);
        let mut tries = 0;
        while TOOK.load(SeqCst) < 1000 && tries < 500 { Sleep(2); tries += 1; }
        check_val(b"a thousand posted all arrive", TOOK.load(SeqCst) == 1000, TOOK.load(SeqCst) as u64);
        PostThreadMessageW(id, QUIT, 9, 0);
        check(b"WM_QUIT posted to a thread ends it", WaitForSingleObject(t, 5000) == 0);
        check(b"  and its windows go", IsWindow(far) == 0);
        CloseHandle(t);
        CloseHandle(ready);
        DestroyWindow(near);
        drain();
    }
}

static TICKS: AtomicU32 = AtomicU32::new(0);
extern "system" fn tick(_: Handle, m: u32, _: usize, _: u32) { if m == TIMER { TICKS.fetch_add(1, SeqCst); } }

unsafe fn timers() {
    unsafe {
        section(b"timers");
        let a = hidden(w("MuninnHidden").as_ptr(), MESSAGE_ONLY, 0, 0);
        drain();
        check(b"SetTimer", SetTimer(a, 7, 20, 0) != 0);
        PostMessageW(a, USER + 40, 0, 0);
        Sleep(120);
        let mut m = NO_MSG;
        check(b"what was posted comes before a timer", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.message == USER + 40);
        check(b"  then the timer", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.message == TIMER && m.wp == 7 && m.window == a);
        check(b"  once however late", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) == 0);
        let began = GetTickCount64();
        check(b"  and again after its time", GetMessageW(&mut m, a, TIMER, TIMER) != 0 && GetTickCount64() - began < 100);
        check(b"KillTimer", KillTimer(a, 7) != 0 && { drain(); Sleep(60); drain() == 0 });
        check(b"  twice", KillTimer(a, 7) == 0);
        let one = SetTimer(null_mut(), 0, 10, tick as *const () as usize);
        let two = SetTimer(null_mut(), 0, 10, tick as *const () as usize);
        check_val(b"timers of no window get their own numbers", one != 0 && two != 0 && one != two, one as u64);
        TICKS.store(0, SeqCst);
        let began = GetTickCount64();
        while TICKS.load(SeqCst) < 4 && GetTickCount64() - began < 2000 {
            if GetMessageW(&mut m, null_mut(), 0, 0) > 0 { DispatchMessageW(&m); }
        }
        check_val(b"  and their procedures are called", TICKS.load(SeqCst) >= 4, TICKS.load(SeqCst) as u64);
        KillTimer(null_mut(), one);
        KillTimer(null_mut(), two);
        for i in 0..40 { SetTimer(a, 100 + i, 10_000, 0); }
        let mut ok = true;
        for i in 0..40 { ok &= KillTimer(a, 100 + i) != 0; }
        check(b"forty timers at once", ok);
        SetTimer(a, 1, 10, 0);
        DestroyWindow(a);
        Sleep(40);
        check(b"a window's timers go with it", drain() == 0);
    }
}

unsafe extern "system" fn poster(window: *mut c_void) -> u32 {
    unsafe { Sleep(60); PostMessageW(window, USER + 50, 0, 0); 0 }
}
unsafe extern "system" fn setter(event: *mut c_void) -> u32 {
    unsafe { Sleep(60); SetEvent(event); 0 }
}
unsafe extern "system" fn sender(window: *mut c_void) -> u32 {
    unsafe { Sleep(60); SendMessageW(window, 0x401, 1, 2) as u32 }
}

unsafe fn waiting() {
    unsafe {
        section(b"waiting for messages");
        let a = hidden(w("MuninnHidden").as_ptr(), MESSAGE_ONLY, 0, 0);
        drain();
        let event = CreateEventW(null_mut(), 0, 0, null());
        let mut m = NO_MSG;
        GetQueueStatus(ALLINPUT);
        // Windows wakes the first wait after a window is made for a
        // reason it does not say.
        MsgWaitForMultipleObjectsEx(1, &event, 10, ALLINPUT, 0);
        let q = GetQueueStatus(ALLINPUT);
        check_val(b"nothing in the queue", q == 0, q as u64);
        let r = MsgWaitForMultipleObjectsEx(1, &event, 10, ALLINPUT, 0);
        check_val(b"nothing: WAIT_TIMEOUT", r == 0x102, r as u64);
        check(b"  with no handles", MsgWaitForMultipleObjectsEx(0, null(), 10, ALLINPUT, 0) == 0x102);
        SetEvent(event);
        check(b"a handle", MsgWaitForMultipleObjectsEx(1, &event, 1000, ALLINPUT, 0) == 0);
        PostMessageW(a, USER + 51, 0, 0);
        check(b"a message", MsgWaitForMultipleObjectsEx(1, &event, 1000, ALLINPUT, 0) == 1);
        check(b"  waiting again, a message again", MsgWaitForMultipleObjectsEx(1, &event, 10, ALLINPUT, 0) == 1);
        PeekMessageW(&mut m, null_mut(), 0, 0, 0);
        check(b"  until it has been looked at", MsgWaitForMultipleObjectsEx(1, &event, 10, ALLINPUT, 0) == 0x102);
        check(b"  but does with MWMO_INPUTAVAILABLE", MsgWaitForMultipleObjectsEx(1, &event, 10, ALLINPUT, 4) == 1);
        check(b"  and it is still there", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) != 0 && m.message == USER + 51);
        PostMessageW(a, USER + 52, 0, 0);
        check(b"a message of a kind not asked for", MsgWaitForMultipleObjectsEx(1, &event, 10, 0x10, 0) == 0x102);
        drain();
        for (what, f, param, want) in [
            (&b"woken by another thread's post"[..], poster as *const () as usize, a, 1u32),
            (&b"woken by another thread's event"[..], setter as *const () as usize, event, 0),
        ] {
            let began = GetTickCount64();
            let t = CreateThread(null_mut(), 0, f, param, 0, null_mut());
            let r = MsgWaitForMultipleObjectsEx(1, &event, 5000, ALLINPUT, 0);
            let took = GetTickCount64() - began;
            check_val(what, r == want && took < 1000, took);
            WaitForSingleObject(t, 5000);
            CloseHandle(t);
            drain();
        }
        let t = CreateThread(null_mut(), 0, sender as *const () as usize, a, 0, null_mut());
        forget();
        let r = MsgWaitForMultipleObjectsEx(1, &event, 5000, ALLINPUT, 0);
        check_val(b"woken by another thread's send", r == 1, r as u64);
        check(b"  which is delivered inside PeekMessageW, not returned by it", PeekMessageW(&mut m, null_mut(), 0, 0, REMOVE) == 0 && heard(&[0x401]));
        WaitForSingleObject(t, 5000);
        CloseHandle(t);
        SetTimer(a, 3, 20, 0);
        let r = MsgWaitForMultipleObjectsEx(1, &event, 5000, ALLINPUT, 0);
        check_val(b"woken by a timer", r == 1, r as u64);
        CloseHandle(event);
        DestroyWindow(a);
        drain();
    }
}

unsafe fn stations() {
    unsafe {
        section(b"window stations and desktops");
        let station = GetProcessWindowStation();
        check(b"GetProcessWindowStation", !station.is_null() && GetProcessWindowStation() == station);
        let mut name = [0u16; 64];
        let mut need = 0;
        let ok = GetUserObjectInformationW(station, 2, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"  is WinSta0", ok != 0 && name[..8] == w("WinSta0")[..] && need == 16, need as u64);
        set_last_error(0);
        need = 0;
        let ok = GetUserObjectInformationW(station, 2, name.as_mut_ptr() as *mut c_void, 4, &mut need);
        check_val(b"  too little room says how much", ok == 0 && last_error() == 122 && need == 16, last_error() as u64);
        let ok = GetUserObjectInformationW(station, 3, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"  of type WindowStation", ok != 0 && name[..14] == w("WindowStation")[..], need as u64);
        let mut flags = [9u32; 3];
        let ok = GetUserObjectInformationW(station, 1, flags.as_mut_ptr() as *mut c_void, 12, &mut need);
        check_val(b"  that can be seen", ok != 0 && flags[2] == 1 && need == 12, flags[2] as u64);
        let desk = GetThreadDesktop(GetCurrentThreadId());
        check(b"GetThreadDesktop", !desk.is_null() && desk == GetThreadDesktop(GetCurrentThreadId()));
        let ok = GetUserObjectInformationW(desk, 2, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"  is Default", ok != 0 && name[..8] == w("Default")[..], need as u64);
        let ok = GetUserObjectInformationW(desk, 3, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"  of type Desktop", ok != 0 && name[..8] == w("Desktop")[..], need as u64);
        set_last_error(0);
        check_val(b"GetThreadDesktop of no thread", GetThreadDesktop(0x7FFF_FFF0).is_null(), last_error() as u64);
        let input = OpenInputDesktop(0, 0, 1);
        check(b"OpenInputDesktop", !input.is_null() && CloseDesktop(input) != 0);
        set_last_error(0);
        check_val(b"the thread's own desktop does not close", CloseDesktop(desk) == 0 && last_error() == 170, last_error() as u64);
        set_last_error(0);
        check_val(b"nor the process's station", CloseWindowStation(station) == 0, last_error() as u64);
        set_last_error(0);
        let ok = GetUserObjectInformationW(null_mut(), 2, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"nothing is not a station", ok == 0, last_error() as u64);
        set_last_error(0);
        let ok = GetUserObjectInformationW(0x1234 as Handle, 2, name.as_mut_ptr() as *mut c_void, 128, &mut need);
        check_val(b"nor is any number", ok == 0, last_error() as u64);
        let mine = CreateWindowStationW(null(), 0, 0x2000000, null_mut());
        check_val(b"CreateWindowStationW with no name", !mine.is_null(), last_error() as u64);
        let ok = GetUserObjectInformationW(mine, 1, flags.as_mut_ptr() as *mut c_void, 12, &mut need);
        check_val(b"  cannot be seen", ok != 0 && flags[2] == 0, flags[2] as u64);
        check(b"SetProcessWindowStation", SetProcessWindowStation(mine) != 0 && GetProcessWindowStation() == mine);
        let d = CreateDesktopW(w("muninn_desk").as_ptr(), null(), null(), 0, 0x1000_0000, null_mut());
        check_val(b"CreateDesktopW in it", !d.is_null(), last_error() as u64);
        check(b"  back again", SetProcessWindowStation(station) != 0);
        if !d.is_null() {
            let ok = GetUserObjectInformationW(d, 2, name.as_mut_ptr() as *mut c_void, 128, &mut need);
            check(b"  has its name", ok != 0 && name[..12] == w("muninn_desk")[..]);
            check(b"  closes", CloseDesktop(d) != 0);
        }
        check(b"CloseWindowStation", CloseWindowStation(mine) != 0);
        let _ = SetThreadDesktop;
    }
}
