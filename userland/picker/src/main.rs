//! The file picker: Muninn's one way of asking the person at the machine
//! for a file, several files, a folder, or a name to save under.
//!
//! It is a program of its own and belongs to the desktop, not to any one
//! kind of guest. A program that needs a file chosen does not draw a
//! dialog: the library it calls for one - `comdlg32` for a Windows
//! program - starts this, says what is wanted over a pipe, and waits to
//! be told what was chosen (wire.rs; ARCHITECTURE.md, "Choosing a file").
//! So every program's dialog is the same one, and looks like the desktop
//! it is on and not like the system the program was written for.
//!
//! It is built on `user32` and `gdi32` because those are the windows and
//! the drawing Muninn has; nothing in what it says to the asker is theirs.
//!
//! One window, drawn whole each time something changes: a title, the
//! folder's path with each part to be pressed, the places a person goes
//! down the left, what is in the folder, a box for the name, the kinds of
//! file, and two buttons. There is one place typing goes - the name -
//! and the arrows move through the list whatever is typed, so nothing
//! has to be given the keyboard first. state.rs has what the keys and the
//! pointer do; look.rs draws it.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;

mod files;
#[path = "../../common/heap.rs"]
mod heap;
mod look;
mod state;
mod text;
mod wire;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use state::State;

pub type Handle = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

#[repr(C)]
struct WndClassEx {
    size: u32,
    style: u32,
    proc_: extern "win64" fn(Handle, u32, usize, isize) -> isize,
    extra_class: i32,
    extra_window: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u16,
    class_name: *const u16,
    small_icon: Handle,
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
pub struct PaintStruct {
    pub dc: Handle,
    erase: i32,
    paint: Rect,
    restore: i32,
    incremental: i32,
    reserved: [u8; 32],
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ExitProcess(code: u32) -> !;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn CreateThread(
        security: *mut c_void, stack: usize, start: extern "system" fn(*mut c_void) -> u32, with: *mut c_void,
        flags: u32, id: *mut u32,
    ) -> Handle;
    fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassEx) -> u16;
    fn CreateWindowExW(
        extended: u32, class_name: *const u16, window_name: *const u16, style: u32, x: i32, y: i32, width: i32,
        height: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn DestroyWindow(window: Handle) -> i32;
    fn GetMessageW(msg: *mut Msg, window: Handle, first: u32, last: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn MoveWindow(window: Handle, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    pub fn InvalidateRect(window: Handle, rect: *const Rect, erase: i32) -> i32;
    pub fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle;
    fn EndPaint(window: Handle, paint: *const PaintStruct) -> i32;
    fn GetSystemMetrics(which: i32) -> i32;
    pub fn GetKeyState(key: i32) -> i16;
    pub fn SetCapture(window: Handle) -> Handle;
    pub fn ReleaseCapture() -> i32;
    pub fn SetForegroundWindow(window: Handle) -> i32;
    fn SetWindowTextW(window: Handle, text: *const u16) -> i32;
    fn muninn_glass(window: Handle) -> u64;
    fn muninn_owned_by(window: Handle, glass: u64) -> i32;
}

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_MOUSEWHEEL: u32 = 0x020A;
/// A line from the asker, in a box the window frees.
const WM_LINE: u32 = 0x8001;
/// The asker's pipe has closed.
const WM_ASKER_GONE: u32 = 0x8002;

const CS_DBLCLKS: u32 = 0x0008;
/// A window with a title: the desktop puts its frame round it.
const WS_CAPTIONED: u32 = 0x00C8_0000;
const SW_SHOW: i32 = 5;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

/// How the picker ended, for whoever waits on it: something was chosen,
/// nothing was, or the request made no sense.
pub const CHOSEN: u32 = 0;
pub const NOTHING: u32 = 1;
const NO_REQUEST: u32 = 2;

/// The one window's state. Touched only by the thread that has the
/// window; the thread that reads the pipe posts what it reads.
static mut STATE: *mut State = core::ptr::null_mut();
static mut WINDOW: Handle = core::ptr::null_mut();
/// The request, as it comes in, until `show`.
static mut REQUEST: wire::Request = wire::Request::new();

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // Whoever asked finds the pipe closed with nothing chosen.
    unsafe { ExitProcess(3) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize) <= from as usize {
        return unsafe { memcpy(to, from, n) };
    }
    for i in (0..n).rev() {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

/// What the compiler calls on entering a function whose frame is more
/// than a page - sorting a folder's entries has one: each page of the new
/// frame is touched in turn, top down, so a stack that grows on touch
/// grows in order. `rax` is the frame's size, and every register but the
/// flags comes back as it went in.
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn __chkstk() {
    core::arch::naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]",
        "2:",
        "cmp rax, 0x1000",
        "jb 3f",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "jmp 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    );
}

/// The thread that listens to the asker. Each line goes to the window as
/// a message; when there are no more the window is told that too.
extern "system" fn listener(_: *mut c_void) -> u32 {
    wire::listen(|word, rest| {
        let line: Box<(Vec<u8>, Vec<u8>)> = Box::new((word.to_vec(), rest.to_vec()));
        unsafe { PostMessageW(WINDOW, WM_LINE, 0, Box::into_raw(line) as isize) };
    });
    unsafe { PostMessageW(WINDOW, WM_ASKER_GONE, 0, 0) };
    0
}

/// Ends the picker: the window goes, and the loop after it.
fn end(code: u32) {
    unsafe {
        DestroyWindow(WINDOW);
        PostQuitMessage(code as i32);
    }
}

/// The request is whole: the window is sized, placed and shown.
unsafe fn show() {
    unsafe {
        let request = core::mem::replace(&mut *(&raw mut REQUEST), wire::Request::new());
        if request.version.is_none_or(|v| v < wire::VERSION) || request.want.is_none() {
            wire::say("error", &text::w("the request names no version of this, or nothing that is wanted"));
            end(NO_REQUEST);
            return;
        }
        let (screen_w, screen_h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (w, h) = (look::WIDTH.min(screen_w - 24).max(320), look::HEIGHT.min(screen_h - 64).max(240));
        // Over the window it is for, where that is known; else in the
        // middle of the screen. Never off it.
        let for_window = request.for_window;
        let mut over = [0i32; 4];
        let (mut x, mut y) = ((screen_w - w) / 2, (screen_h - h) / 2);
        if let Some(n) = request.for_window
            && muninn_window(8, n, over.as_mut_ptr() as u64, 0) == 0
        {
            x = over[0] + (over[2] - w) / 2;
            y = over[1] + (over[3] - h) / 2;
        }
        // With room above for the frame the desktop puts round it.
        let (spare_w, spare_h) = ((screen_w - w).max(0), (screen_h - h).max(0));
        x = x.clamp(spare_w.min(8), spare_w - spare_w.min(8));
        y = y.clamp(spare_h.min(36), (spare_h - 8).max(spare_h.min(36)));
        let state = Box::into_raw(Box::new(State::new(WINDOW, request)));
        STATE = state;
        let title: Vec<u16> = (*state).title().iter().copied().chain([0]).collect();
        SetWindowTextW(WINDOW, title.as_ptr());
        MoveWindow(WINDOW, x, y, w, h, 0);
        ShowWindow(WINDOW, SW_SHOW);
        SetForegroundWindow(WINDOW);
        // The window it is for owns it, as far as the desktop goes: this
        // one stays above that one, whichever is brought to the front.
        if let Some(n) = for_window {
            muninn_owned_by(WINDOW, n);
        }
        wire::say("shown", &text::number(muninn_glass(WINDOW)));
        (*state).begin();
    }
}

extern "win64" fn window_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        let state = STATE;
        match message {
            WM_LINE => {
                let line = Box::from_raw(lparam as *mut (Vec<u8>, Vec<u8>));
                if state.is_null() {
                    if (*(&raw mut REQUEST)).take(&line.0, &line.1) {
                        show();
                    }
                } else if let Some(code) = (*state).told(&line.0, &line.1) {
                    end(code);
                }
                0
            }
            WM_ASKER_GONE => {
                // Nobody is left to tell.
                end(NOTHING);
                0
            }
            WM_CLOSE => {
                wire::say("none", &[]);
                end(NOTHING);
                0
            }
            WM_DESTROY => 0,
            WM_ERASEBKGND => 1,
            _ if state.is_null() => DefWindowProcW(window, message, wparam, lparam),
            WM_PAINT => {
                let mut paint: PaintStruct = core::mem::zeroed();
                let dc = BeginPaint(window, &mut paint);
                if !dc.is_null() {
                    look::paint(&mut *state, dc);
                }
                EndPaint(window, &paint);
                0
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let alt = message == WM_SYSKEYDOWN;
                match (*state).key(wparam as u32, alt) {
                    state::Did::Ended(code) => end(code),
                    state::Did::Nothing if alt => return DefWindowProcW(window, message, wparam, lparam),
                    _ => {}
                }
                0
            }
            WM_CHAR => {
                (*state).letter(wparam as u16);
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
                if let state::Did::Ended(code) = (*state).press(x, y, message == WM_LBUTTONDBLCLK) {
                    end(code);
                }
                0
            }
            WM_MOUSEMOVE => {
                (*state).drag((lparam >> 16) as i16 as i32);
                0
            }
            WM_LBUTTONUP => {
                (*state).let_go();
                0
            }
            WM_MOUSEWHEEL => {
                (*state).wheel((wparam >> 16) as i16 as i32);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let class_name: Vec<u16> = "MuninnPicker\0".encode_utf16().collect();
        let instance = GetModuleHandleW(core::ptr::null());
        let class = WndClassEx {
            size: size_of::<WndClassEx>() as u32,
            style: CS_DBLCLKS,
            proc_: window_proc,
            extra_class: 0,
            extra_window: 0,
            instance,
            icon: core::ptr::null_mut(),
            cursor: core::ptr::null_mut(),
            background: core::ptr::null_mut(),
            menu_name: core::ptr::null(),
            class_name: class_name.as_ptr(),
            small_icon: core::ptr::null_mut(),
        };
        RegisterClassExW(&class);
        // Made now and shown when the request is whole, so that the
        // lines of it have a window to be posted to.
        WINDOW = CreateWindowExW(
            0, class_name.as_ptr(), class_name.as_ptr(), WS_CAPTIONED, 0, 0, look::WIDTH, look::HEIGHT,
            core::ptr::null_mut(), core::ptr::null_mut(), instance, core::ptr::null_mut(),
        );
        if WINDOW.is_null() {
            wire::say("error", &text::w("no window could be made"));
            ExitProcess(NO_REQUEST);
        }
        CreateThread(core::ptr::null_mut(), 0, listener, core::ptr::null_mut(), 0, core::ptr::null_mut());
        let mut msg: Msg = core::mem::zeroed();
        while GetMessageW(&mut msg, core::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        ExitProcess(msg.wparam as u32)
    }
}
