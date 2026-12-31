//! What the keyboard and the pointer tell a window, written down.
//!
//! A window with a child in it, and a second window kept hidden until
//! asked for. Every message that input or activation brings to any of the
//! three is recorded with its parameters - and, for a key, with what
//! `GetKeyState` and `GetAsyncKeyState` say of it at that moment - and
//! printed, a line each:
//!
//! ```text
//! IN 1 0100 0000000000000041 00000000001E0001 80008000
//! ```
//!
//! the window (1 the main one, 2 its child, 3 the second), the message,
//! wParam, lParam, and the key's state. A window handle in a parameter is
//! written as a mark for which of the three it is, so that two runs agree;
//! WM_INPUT's lParam is written as what `GetRawInputData` read from it.
//!
//! It is an ordinary Windows program: run on Windows and typed at, it
//! prints what Windows sends. On Muninn the kernel's check plays a fixed
//! piece on the desk (kernel/src/main.rs, `the_desk`) - keys, the mouse,
//! a click off the window and back on - and with `check` on its command
//! line this program holds what it was sent against `EXPECTED` below when
//! F12 ends the piece: 7 if every message was the one expected, in order,
//! and 46 with the first that was not printed otherwise.
//!
//! `EXPECTED` is written from Microsoft's documentation of each message
//! and from the US layout as Windows answered for it; the order of the
//! activation messages is the documented one. It was not captured from
//! Windows, where nothing may put a window up or type on the build
//! machine: a capture of this program there is the check still owed.
//!
//! What the program itself does about input, so that the piece can show
//! it: F2 shows the second window and F3 destroys it; the middle button
//! captures the pointer for as long as it is held; the first time the
//! pointer moves in the main window it asks to be told when it leaves.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct WndClassA {
    style: u32,
    proc_: usize,
    extra_class: i32,
    extra_window: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u8,
    class_name: *const u8,
}

#[repr(C)]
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
    hover: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(handle: Handle, buffer: *const u8, n: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassA(class: *const WndClassA) -> u16;
    fn CreateWindowExA(
        extended: u32, class_name: *const u8, window_name: *const u8, style: u32,
        x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
        instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn DestroyWindow(window: Handle) -> i32;
    fn PeekMessageA(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageA(msg: *const Msg) -> isize;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn GetKeyState(vk: i32) -> i16;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn GetFocus() -> Handle;
    fn GetActiveWindow() -> Handle;
    fn GetForegroundWindow() -> Handle;
    fn SetCapture(window: Handle) -> Handle;
    fn ReleaseCapture() -> i32;
    fn TrackMouseEvent(track: *mut TrackMouse) -> i32;
    fn RegisterRawInputDevices(devices: *const RawInputDevice, n: u32, size: u32) -> i32;
    fn GetRawInputData(handle: isize, command: u32, into: *mut u8, size: *mut u32, header: u32) -> u32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_QUIT: u32 = 0x0012;
const WM_ACTIVATEAPP: u32 = 0x001C;
const WM_SETCURSOR: u32 = 0x0020;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_NCHITTEST: u32 = 0x0084;
const WM_NCACTIVATE: u32 = 0x0086;
const WM_INPUT: u32 = 0x00FF;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_SYSCHAR: u32 = 0x0106;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Not a message: what `GetFocus`, `GetActiveWindow` and
/// `GetForegroundWindow` answer just after the focus came or went - bit 0
/// the focus is this window, bit 1 there is an active window, bit 2 there
/// is a window in front.
const STATE: u32 = 0xF000;

const VK_F2: usize = 0x71;
const VK_F3: usize = 0x72;
const VK_F12: usize = 0x7B;

/// A window handle in a parameter, as it is recorded: which of the three.
const H1: u64 = 0xAAAA_0001;
const H2: u64 = 0xAAAA_0002;
const H3: u64 = 0xAAAA_0003;
/// In `EXPECTED`: whatever it is.
const ANY: u64 = u64::MAX;

#[derive(Clone, Copy)]
struct Record {
    window: u8,
    message: u32,
    wparam: u64,
    lparam: u64,
    state: u32,
}

const MOST: usize = 600;
static mut RECORDS: [Record; MOST] = [Record { window: 0, message: 0, wparam: 0, lparam: 0, state: 0 }; MOST];
static mut COUNT: usize = 0;
static mut WINDOWS: [Handle; 3] = [core::ptr::null_mut(); 3];
static mut TRACKED: bool = false;
static mut CHECKING: bool = false;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(src.add(i).read_volatile());
            i += 1;
        }
    }
    dst
}

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
    }
}

fn hex(into: &mut [u8], at: &mut usize, value: u64, digits: usize) {
    for i in (0..digits).rev() {
        into[*at] = b"0123456789ABCDEF"[((value >> (i * 4)) & 0xF) as usize];
        *at += 1;
    }
    into[*at] = b' ';
    *at += 1;
}

fn print(tag: &[u8], r: &Record) {
    let mut line = [0u8; 80];
    let mut at = 0;
    for &c in tag {
        line[at] = c;
        at += 1;
    }
    hex(&mut line, &mut at, r.window as u64, 1);
    hex(&mut line, &mut at, r.message as u64, 4);
    hex(&mut line, &mut at, r.wparam, 16);
    hex(&mut line, &mut at, r.lparam, 16);
    hex(&mut line, &mut at, r.state as u64, 8);
    line[at - 1] = b'\n';
    say(&line[..at]);
}

/// Which of the three windows a handle is: 1, 2 or 3, or 0 for none of
/// them.
fn which(window: Handle) -> u8 {
    unsafe {
        let all = &raw const WINDOWS as *const Handle;
        for i in 0..3 {
            if !window.is_null() && all.add(i).read() == window {
                return i as u8 + 1;
            }
        }
    }
    0
}

/// A parameter that may be a window handle, as it is recorded.
fn mark(value: u64) -> u64 {
    match which(value as usize as Handle) {
        0 => value,
        n => 0xAAAA_0000 + n as u64,
    }
}

fn record(window: Handle, message: u32, wparam: u64, lparam: u64, state: u32) {
    unsafe {
        let r = Record { window: which(window), message, wparam, lparam, state };
        if COUNT < MOST {
            (&raw mut RECORDS as *mut Record).add(COUNT).write(r);
            COUNT += 1;
        }
        print(b"IN ", &r);
    }
}

/// What the two key-state calls say of a key: `GetKeyState`'s high bit
/// in bit 15, `GetAsyncKeyState`'s in bit 31, and for the three lock keys
/// `GetKeyState`'s toggle in bit 0.
fn key_state(vk: usize) -> u32 {
    unsafe {
        let now = GetKeyState(vk as i32) as u16 as u32;
        let lock = matches!(vk, 0x14 | 0x90 | 0x91);
        (now & 0x8000) | if lock { now & 1 } else { 0 } | ((GetAsyncKeyState(vk as i32) as u16 as u32 & 0x8000) << 16)
    }
}

/// WM_INPUT's lParam as what it holds: for the keyboard the scan code,
/// its flags, the virtual key and the message; for the mouse the button
/// flags, the button data and how far it moved.
fn raw(lparam: isize) -> (u64, u64) {
    let mut data = [0u8; 48];
    let mut size = 48u32;
    let got = unsafe { GetRawInputData(lparam, 0x1000_0003, data.as_mut_ptr(), &mut size, 24) };
    if got == u32::MAX {
        return (ANY - 1, 0);
    }
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as u64;
    let kind = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as u64;
    if kind == 1 {
        (kind, u16_at(24) | u16_at(26) << 16 | u16_at(30) << 32 | u16_at(32) << 48)
    } else {
        (kind, u16_at(28) | u16_at(30) << 16 | u16_at(36) << 32 | u16_at(40) << 48)
    }
}

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        let (wp, lp) = (wparam as u64, lparam as u64);
        match message {
            WM_ACTIVATE | WM_NCACTIVATE | WM_CAPTURECHANGED => record(window, message, wp, mark(lp), 0),
            // lParam is the thread that had or has the front, which is
            // another program's.
            WM_ACTIVATEAPP => record(window, message, wp, 0, 0),
            WM_SETFOCUS | WM_KILLFOCUS => {
                record(window, message, mark(wp), lp, 0);
                let state = (GetFocus() == window) as u64 | (!GetActiveWindow().is_null() as u64) << 1
                    | (!GetForegroundWindow().is_null() as u64) << 2;
                record(window, STATE, state, 0, 0);
            }
            WM_SETCURSOR | WM_MOUSEACTIVATE | WM_CONTEXTMENU => record(window, message, mark(wp), lp, 0),
            WM_NCHITTEST | WM_CHAR | WM_SYSCHAR | WM_MOUSEWHEEL | WM_MOUSELEAVE
            | 0x00A0..=0x00AD | WM_MOUSEMOVE..=WM_LBUTTONDBLCLK | WM_RBUTTONDOWN..=0x0209
            | WM_XBUTTONDOWN..=0x020E => record(window, message, wp, lp, 0),
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => record(window, message, wp, lp, key_state(wparam)),
            WM_INPUT => {
                let (kind, what) = raw(lparam);
                record(window, message, kind, what, 0);
            }
            _ => {}
        }
        let all = &raw mut WINDOWS as *mut Handle;
        match message {
            WM_MOUSEMOVE if window == all.read() && !TRACKED => {
                TRACKED = true;
                let mut track = TrackMouse { size: 24, flags: 2, window, hover: 0 };
                TrackMouseEvent(&mut track);
            }
            WM_MBUTTONDOWN => {
                SetCapture(window);
            }
            WM_MBUTTONUP => {
                ReleaseCapture();
            }
            WM_KEYDOWN if wparam == VK_F2 => {
                ShowWindow(all.add(2).read(), 5);
            }
            WM_KEYDOWN if wparam == VK_F3 => {
                DestroyWindow(all.add(2).read());
            }
            WM_KEYDOWN if wparam == VK_F12 => PostQuitMessage(0),
            _ => {}
        }
        DefWindowProcA(window, message, wparam, lparam)
    }
}

// ---- what the kernel's piece is expected to bring -----------------------

type Expected = (u8, u32, u64, u64, u32);

/// A point as a mouse message carries it.
const fn pt(x: i32, y: i32) -> u64 {
    (x as u16 as u64) | (y as u16 as u64) << 16
}

/// A raw keyboard report: scan code, flags (1 up, 2 the 0xE0 prefix, 4
/// the 0xE1), virtual key, message.
const fn rk(scan: u64, flags: u64, vk: u64, message: u64) -> Expected {
    (1, WM_INPUT, 1, scan | flags << 16 | vk << 32 | message << 48, 0)
}

/// A raw mouse report: button flags, button data, how far.
const fn rm(flags: u64, data: u64, dx: i32, dy: i32) -> Expected {
    (1, WM_INPUT, 0, flags | data << 16 | (dx as u16 as u64) << 32 | (dy as u16 as u64) << 48, 0)
}

/// A key held: down in both tables.
const HELD: u32 = 0x8000_8000;
/// WM_SETCURSOR's and WM_MOUSEACTIVATE's lParam for the client area and
/// a mouse message.
const fn over(message: u32) -> u64 {
    1 | (message as u64) << 16
}

const A: u64 = 0x41;
const MAIN_AT: u64 = pt(74, 74);
const IN_MAIN: u64 = pt(10, 10);
const MAIN_AT_2: u64 = pt(80, 80);
const IN_MAIN_2: u64 = pt(16, 16);
const CHILD_AT: u64 = pt(274, 94);
const AWAY: u64 = pt(-54, -54);

/// The piece, message by message. See `the_desk` in the kernel's checks
/// for what is played; the two are written to agree.
static EXPECTED: &[Expected] = &[
    // The window is shown: the program comes to the front, which every
    // top-level window of it hears, the hidden one too.
    (1, WM_ACTIVATEAPP, 1, 0, 0), (3, WM_ACTIVATEAPP, 1, 0, 0),
    (1, WM_NCACTIVATE, 1, 0, 0), (1, WM_ACTIVATE, 1, 0, 0),
    (1, WM_SETFOCUS, 0, 0, 0), (1, STATE, 7, 0, 0),
    // a
    rk(0x1E, 0, A, 0x100), (1, WM_KEYDOWN, A, 0x001E_0001, HELD), (1, WM_CHAR, 0x61, 0x001E_0001, 0),
    rk(0x1E, 1, A, 0x101), (1, WM_KEYUP, A, 0xC01E_0001, 0),
    // Shift and a
    rk(0x2A, 0, 0x10, 0x100), (1, WM_KEYDOWN, 0x10, 0x002A_0001, HELD),
    rk(0x1E, 0, A, 0x100), (1, WM_KEYDOWN, A, 0x001E_0001, HELD), (1, WM_CHAR, 0x41, 0x001E_0001, 0),
    rk(0x1E, 1, A, 0x101), (1, WM_KEYUP, A, 0xC01E_0001, 0),
    rk(0x2A, 1, 0x10, 0x101), (1, WM_KEYUP, 0x10, 0xC02A_0001, 0),
    // b, held until it repeats
    rk(0x30, 0, 0x42, 0x100), (1, WM_KEYDOWN, 0x42, 0x0030_0001, HELD), (1, WM_CHAR, 0x62, 0x0030_0001, 0),
    rk(0x30, 0, 0x42, 0x100), (1, WM_KEYDOWN, 0x42, 0x4030_0001, HELD), (1, WM_CHAR, 0x62, 0x4030_0001, 0),
    rk(0x30, 1, 0x42, 0x101), (1, WM_KEYUP, 0x42, 0xC030_0001, 0),
    // The right-hand Ctrl and c
    rk(0x1D, 2, 0x11, 0x100), (1, WM_KEYDOWN, 0x11, 0x011D_0001, HELD),
    rk(0x2E, 0, 0x43, 0x100), (1, WM_KEYDOWN, 0x43, 0x002E_0001, HELD), (1, WM_CHAR, 0x03, 0x002E_0001, 0),
    rk(0x2E, 1, 0x43, 0x101), (1, WM_KEYUP, 0x43, 0xC02E_0001, 0),
    rk(0x1D, 3, 0x11, 0x101), (1, WM_KEYUP, 0x11, 0xC11D_0001, 0),
    // Alt and f
    rk(0x38, 0, 0x12, 0x104), (1, WM_SYSKEYDOWN, 0x12, 0x2038_0001, HELD),
    rk(0x21, 0, 0x46, 0x104), (1, WM_SYSKEYDOWN, 0x46, 0x2021_0001, HELD), (1, WM_SYSCHAR, 0x66, 0x2021_0001, 0),
    rk(0x21, 1, 0x46, 0x105), (1, WM_SYSKEYUP, 0x46, 0xE021_0001, 0),
    rk(0x38, 1, 0x12, 0x101), (1, WM_KEYUP, 0x12, 0xC038_0001, 0),
    // Alt alone
    rk(0x38, 0, 0x12, 0x104), (1, WM_SYSKEYDOWN, 0x12, 0x2038_0001, HELD),
    rk(0x38, 1, 0x12, 0x105), (1, WM_SYSKEYUP, 0x12, 0xC038_0001, 0),
    // F10
    rk(0x44, 0, 0x79, 0x104), (1, WM_SYSKEYDOWN, 0x79, 0x0044_0001, HELD),
    rk(0x44, 1, 0x79, 0x105), (1, WM_SYSKEYUP, 0x79, 0xC044_0001, 0),
    // The up arrow
    rk(0x48, 2, 0x26, 0x100), (1, WM_KEYDOWN, 0x26, 0x0148_0001, HELD),
    rk(0x48, 3, 0x26, 0x101), (1, WM_KEYUP, 0x26, 0xC148_0001, 0),
    // Num Lock on, the keypad's 7, Num Lock off, the same key
    rk(0x45, 0, 0x90, 0x100), (1, WM_KEYDOWN, 0x90, 0x0145_0001, HELD | 1),
    rk(0x45, 1, 0x90, 0x101), (1, WM_KEYUP, 0x90, 0xC145_0001, 1),
    rk(0x47, 0, 0x67, 0x100), (1, WM_KEYDOWN, 0x67, 0x0047_0001, HELD), (1, WM_CHAR, 0x37, 0x0047_0001, 0),
    rk(0x47, 1, 0x67, 0x101), (1, WM_KEYUP, 0x67, 0xC047_0001, 0),
    rk(0x45, 0, 0x90, 0x100), (1, WM_KEYDOWN, 0x90, 0x0145_0001, HELD),
    rk(0x45, 1, 0x90, 0x101), (1, WM_KEYUP, 0x90, 0xC145_0001, 0),
    rk(0x47, 0, 0x24, 0x100), (1, WM_KEYDOWN, 0x24, 0x0047_0001, HELD),
    rk(0x47, 1, 0x24, 0x101), (1, WM_KEYUP, 0x24, 0xC047_0001, 0),
    // Caps Lock on, a, Caps Lock off
    rk(0x3A, 0, 0x14, 0x100), (1, WM_KEYDOWN, 0x14, 0x003A_0001, HELD | 1),
    rk(0x3A, 1, 0x14, 0x101), (1, WM_KEYUP, 0x14, 0xC03A_0001, 1),
    rk(0x1E, 0, A, 0x100), (1, WM_KEYDOWN, A, 0x001E_0001, HELD), (1, WM_CHAR, 0x41, 0x001E_0001, 0),
    rk(0x1E, 1, A, 0x101), (1, WM_KEYUP, A, 0xC01E_0001, 0),
    rk(0x3A, 0, 0x14, 0x100), (1, WM_KEYDOWN, 0x14, 0x003A_0001, HELD),
    rk(0x3A, 1, 0x14, 0x101), (1, WM_KEYUP, 0x14, 0xC03A_0001, 0),
    // Pause
    rk(0x1D, 4, 0x13, 0x100), (1, WM_KEYDOWN, 0x13, 0x0045_0001, HELD),
    rk(0x1D, 5, 0x13, 0x101), (1, WM_KEYUP, 0x13, 0xC045_0001, 0),

    // The pointer comes into the window, from wherever it was.
    (1, WM_INPUT, 0, ANY, 0),
    (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_MOUSEMOVE), 0), (1, WM_MOUSEMOVE, 0, IN_MAIN, 0),
    // The left button, and then again at once: a double click.
    rm(0x1, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONDOWN), 0),
    (1, WM_LBUTTONDOWN, 1, IN_MAIN, 0),
    rm(0x2, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONUP), 0),
    (1, WM_LBUTTONUP, 0, IN_MAIN, 0),
    rm(0x1, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONDOWN), 0),
    (1, WM_LBUTTONDBLCLK, 1, IN_MAIN, 0),
    rm(0x2, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONUP), 0),
    (1, WM_LBUTTONUP, 0, IN_MAIN, 0),
    // Six across and six down, and the right button: a context menu.
    rm(0, 0, 6, 6), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_MOUSEMOVE), 0),
    (1, WM_MOUSEMOVE, 0, IN_MAIN_2, 0),
    rm(0x4, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_RBUTTONDOWN), 0),
    (1, WM_RBUTTONDOWN, 2, IN_MAIN_2, 0),
    rm(0x8, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_RBUTTONUP), 0),
    (1, WM_RBUTTONUP, 0, IN_MAIN_2, 0), (1, WM_CONTEXTMENU, H1, MAIN_AT_2, 0),
    // The first side button.
    rm(0x40, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_XBUTTONDOWN), 0),
    (1, WM_XBUTTONDOWN, 0x0001_0020, IN_MAIN_2, 0),
    rm(0x80, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_XBUTTONUP), 0),
    (1, WM_XBUTTONUP, 0x0001_0000, IN_MAIN_2, 0),
    // The wheel, a notch away and two back.
    rm(0x400, 120, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_MOUSEWHEEL, 120 << 16, MAIN_AT_2, 0),
    rm(0x400, 0xFF10, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_MOUSEWHEEL, 0xFF10 << 16, MAIN_AT_2, 0),
    // Shift held and the left button.
    rk(0x2A, 0, 0x10, 0x100), (1, WM_KEYDOWN, 0x10, 0x002A_0001, HELD),
    rm(0x1, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONDOWN), 0),
    (1, WM_LBUTTONDOWN, 5, IN_MAIN_2, 0),
    rm(0x2, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONUP), 0),
    (1, WM_LBUTTONUP, 4, IN_MAIN_2, 0),
    rk(0x2A, 1, 0x10, 0x101), (1, WM_KEYUP, 0x10, 0xC02A_0001, 0),
    // Into the child: it is asked, its parent is asked about the cursor,
    // and the main window hears that the pointer left it.
    rm(0, 0, 194, 14), (2, WM_NCHITTEST, 0, CHILD_AT, 0), (2, WM_SETCURSOR, H2, over(WM_MOUSEMOVE), 0),
    (1, WM_SETCURSOR, H2, over(WM_MOUSEMOVE), 0), (2, WM_MOUSEMOVE, 0, IN_MAIN, 0), (1, WM_MOUSELEAVE, 0, 0, 0),
    rm(0x1, 0, 0, 0), (2, WM_NCHITTEST, 0, CHILD_AT, 0), (2, WM_SETCURSOR, H2, over(WM_LBUTTONDOWN), 0),
    (1, WM_SETCURSOR, H2, over(WM_LBUTTONDOWN), 0), (2, WM_LBUTTONDOWN, 1, IN_MAIN, 0),
    rm(0x2, 0, 0, 0), (2, WM_NCHITTEST, 0, CHILD_AT, 0), (2, WM_SETCURSOR, H2, over(WM_LBUTTONUP), 0),
    (1, WM_SETCURSOR, H2, over(WM_LBUTTONUP), 0), (2, WM_LBUTTONUP, 0, IN_MAIN, 0),
    // Back, and the middle button captures the pointer: it goes off the
    // window and the window is still told, and told when it lets go.
    rm(0, 0, -194, -14), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_MOUSEMOVE), 0),
    (1, WM_MOUSEMOVE, 0, IN_MAIN_2, 0),
    rm(0x10, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT_2, 0), (1, WM_SETCURSOR, H1, over(WM_MBUTTONDOWN), 0),
    (1, WM_MBUTTONDOWN, 0x10, IN_MAIN_2, 0),
    rm(0, 0, -70, -70), (1, WM_MOUSEMOVE, 0x10, AWAY, 0),
    rm(0x20, 0, 0, 0), (1, WM_MBUTTONUP, 0, AWAY, 0), (1, WM_CAPTURECHANGED, 0, 0, 0),
    // Off the window, the mouse is still the program's to read.
    rm(0, 0, 1, 1),
    // A press on the console: the program loses the front.
    (1, WM_NCACTIVATE, 0, 0, 0), (1, WM_ACTIVATE, 0, 0, 0),
    (1, WM_ACTIVATEAPP, 0, 0, 0), (3, WM_ACTIVATEAPP, 0, 0, 0),
    (1, WM_KILLFOCUS, 0, 0, 0), (1, STATE, 0, 0, 0),
    // Back over the window, which hears the pointer and not the mouse.
    (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_MOUSEMOVE), 0), (1, WM_MOUSEMOVE, 0, IN_MAIN, 0),
    // A press on it: it is asked, and comes to the front by the click.
    (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONDOWN), 0),
    (1, WM_MOUSEACTIVATE, H1, over(WM_LBUTTONDOWN), 0),
    (1, WM_ACTIVATEAPP, 1, 0, 0), (3, WM_ACTIVATEAPP, 1, 0, 0),
    (1, WM_NCACTIVATE, 1, 0, 0), (1, WM_ACTIVATE, 2, 0, 0),
    (1, WM_SETFOCUS, 0, 0, 0), (1, STATE, 7, 0, 0), (1, WM_LBUTTONDOWN, 1, IN_MAIN, 0),
    rm(0x2, 0, 0, 0), (1, WM_NCHITTEST, 0, MAIN_AT, 0), (1, WM_SETCURSOR, H1, over(WM_LBUTTONUP), 0),
    (1, WM_LBUTTONUP, 0, IN_MAIN, 0),
    // F2 shows the second window: the first is active no longer.
    rk(0x3C, 0, 0x71, 0x100), (1, WM_KEYDOWN, 0x71, 0x003C_0001, HELD),
    (1, WM_NCACTIVATE, 0, H3, 0), (1, WM_ACTIVATE, 0, H3, 0),
    (3, WM_NCACTIVATE, 1, H1, 0), (3, WM_ACTIVATE, 1, H1, 0),
    (1, WM_KILLFOCUS, H3, 0, 0), (1, STATE, 6, 0, 0), (3, WM_SETFOCUS, H1, 0, 0), (3, STATE, 7, 0, 0),
    rk(0x3C, 1, 0x71, 0x101), (3, WM_KEYUP, 0x71, 0xC03C_0001, 0),
    // F3 destroys it: the first is active again.
    rk(0x3D, 0, 0x72, 0x100), (3, WM_KEYDOWN, 0x72, 0x003D_0001, HELD),
    (3, WM_NCACTIVATE, 0, H1, 0), (3, WM_ACTIVATE, 0, H1, 0),
    (1, WM_NCACTIVATE, 1, H3, 0), (1, WM_ACTIVATE, 1, H3, 0),
    (3, WM_KILLFOCUS, H1, 0, 0), (3, STATE, 6, 0, 0), (1, WM_SETFOCUS, H3, 0, 0), (1, STATE, 7, 0, 0),
    rk(0x3D, 1, 0x72, 0x101), (1, WM_KEYUP, 0x72, 0xC03D_0001, 0),
    // F12 ends it.
    rk(0x58, 0, 0x7B, 0x100), (1, WM_KEYDOWN, 0x7B, 0x0058_0001, HELD),
];

/// Holds what came against what was expected. The number of the first
/// that differs, or nothing.
fn compare() -> Option<usize> {
    unsafe {
        let got = core::slice::from_raw_parts(&raw const RECORDS as *const Record, COUNT);
        for (i, e) in EXPECTED.iter().enumerate() {
            let Some(r) = got.get(i) else { return Some(i) };
            let same = r.window == e.0 && r.message == e.1 && (e.2 == ANY || r.wparam == e.2)
                && (e.3 == ANY || r.lparam == e.3) && r.state == e.4;
            if !same {
                return Some(i);
            }
        }
        if got.len() > EXPECTED.len() { Some(EXPECTED.len()) } else { None }
    }
}

fn class(name: &[u8], style: u32) -> bool {
    let class = WndClassA {
        style,
        proc_: window_proc as *const () as usize,
        extra_class: 0,
        extra_window: 0,
        instance: core::ptr::null_mut(),
        icon: core::ptr::null_mut(),
        cursor: core::ptr::null_mut(),
        background: core::ptr::null_mut(),
        menu_name: core::ptr::null(),
        class_name: name.as_ptr(),
    };
    unsafe { RegisterClassA(&class) != 0 }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        // `check` anywhere on the command line.
        let line = GetCommandLineA();
        let mut i = 0;
        while !line.is_null() && line.add(i).read_volatile() != 0 {
            let at = |k: usize| line.add(i + k).read_volatile().to_ascii_lowercase();
            if at(0) == b'c' && at(1) == b'h' && at(2) == b'e' && at(3) == b'c' && at(4) == b'k' {
                CHECKING = true;
            }
            i += 1;
        }

        const CS_DBLCLKS: u32 = 0x0008;
        const WS_CHILD: u32 = 0x4000_0000;
        const WS_VISIBLE: u32 = 0x1000_0000;
        const WS_POPUP: u32 = 0x8000_0000;
        if !class(b"MuninnInputTest\0", CS_DBLCLKS) || !class(b"MuninnInputChild\0", 0) {
            say(b"  the classes would not register\n");
            ExitProcess(40);
        }
        let null = core::ptr::null_mut();
        let all = &raw mut WINDOWS as *mut Handle;
        let main = CreateWindowExA(0, b"MuninnInputTest\0".as_ptr(), b"input\0".as_ptr(), WS_POPUP,
                                   64, 64, 320, 200, null, null, null, null);
        all.write(main);
        let child = CreateWindowExA(0, b"MuninnInputChild\0".as_ptr(), b"child\0".as_ptr(), WS_CHILD | WS_VISIBLE,
                                    200, 20, 100, 60, main, null, null, null);
        all.add(1).write(child);
        let second = CreateWindowExA(0, b"MuninnInputTest\0".as_ptr(), b"second\0".as_ptr(), WS_POPUP,
                                     420, 64, 200, 100, null, null, null, null);
        all.add(2).write(second);
        if main.is_null() || child.is_null() || second.is_null() {
            say(b"  a window would not be made\n");
            ExitProcess(41);
        }
        ShowWindow(main, 5);
        let devices = [
            RawInputDevice { page: 1, usage: 6, flags: 0, target: main },
            RawInputDevice { page: 1, usage: 2, flags: 0, target: main },
        ];
        if RegisterRawInputDevices(devices.as_ptr(), 2, 16) == 0 {
            say(b"  raw input would not register\n");
            ExitProcess(42);
        }
        say(b"  input: a window to type and point at - F12 ends it\n");

        loop {
            let mut msg = Msg {
                window: null, message: 0, wparam: 0, lparam: 0, time: 0, x: 0, y: 0, private: 0,
            };
            if PeekMessageA(&mut msg, null, 0, 0, 1) != 0 {
                if msg.message == WM_QUIT {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
        if !CHECKING {
            ExitProcess(0);
        }
        match compare() {
            None => ExitProcess(7),
            Some(i) => {
                say(b"  input: not what was expected, at this one - expected, then got:\n");
                if let Some(e) = EXPECTED.get(i) {
                    print(b"  want ", &Record { window: e.0, message: e.1, wparam: e.2, lparam: e.3, state: e.4 });
                } else {
                    say(b"  want nothing more\n");
                }
                if i < COUNT {
                    print(b"  got  ", &(&raw const RECORDS as *const Record).add(i).read());
                } else {
                    say(b"  got  nothing more\n");
                }
                ExitProcess(46)
            }
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
