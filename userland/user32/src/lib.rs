//! `user32.dll`: windows, and now there are some.
//!
//! A real window system, in the smallest form that deserves the name. A
//! program registers a class, creates a window, is handed a buffer of
//! its own, draws into it, and asks for it to be shown. The kernel owns
//! where the window is and puts the buffer on the screen; the program
//! owns what is in it.
//!
//! Classes, windows of every kind - top-level, owned, children, and those
//! only for messages - and their words are wm.rs. Each thread's queue,
//! sending between threads, timers and waiting are queue.rs; window
//! stations and desktops are station.rs. All three are held to what
//! Windows answered to the same checks (apitest/src/windows.rs). A window
//! costs the kernel nothing until it is first shown or drawn on, and only
//! then has a surface (`wm::glass_made`), of which a process has eight.
//!
//! Sizing and showing follow Windows' order of messages (`set_window_pos`
//! below). The keyboard and the pointer are the machine's, told to this
//! process as events and made into messages in events.rs; which window
//! is active and which has the keys is focus.rs, the layout keyboard.rs,
//! raw input input.rs and the low-level hooks hooks.rs. What is not, said
//! plainly rather than discovered: no frame or title bar of a window's
//! own (the desktop draws the pane around it), and no controls outside a
//! dialog. A top-level window is where it is on the screen, and a program
//! may move it; a child is a place in its parent with messages of its
//! own, and nothing clips or composes what it draws.
//!
//! Which surface a device context draws on is draw.rs's to say, with the
//! frames and edges user32 draws; the contexts themselves are gdi32's.
//! Cursors and icons are pictures.rs.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

use core::ffi::c_void;

use wm::{WS_CAPTION, WS_CHILD, WS_POPUP, WS_THICKFRAME, WS_VISIBLE};

mod clip;
mod dialog;
mod display;
mod dpi;
mod draw;
mod events;
mod extras;
mod focus;
mod game;
mod hooks;
mod input;
mod keyboard;
mod layout;
mod letters;
mod menus;
mod notice;
mod pictures;
mod points;
mod queue;
mod resource;
// The order of windows that own others: the kernel's own file, so that
// what this library answers of the order is what the screen shows.
#[path = "../../../kernel/src/stack.rs"]
#[allow(dead_code)]
mod stack;
mod station;
mod wanted_by_chromium;
mod wm;

/// The compiler emits calls to these when a structure is copied or
/// cleared, and there is no C runtime here to provide them. Dialogs
/// brought the first ones: a control carries its text as an array, so
/// moving one is a `memcpy` whether or not anybody wrote the word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize)
    -> *mut u8
{
    // The processor's own copy, which it makes as fast as it can; a byte
    // at a time is what this did when all it moved was a dialog's control.
    unsafe {
        core::arch::asm!("rep movsb", inout("rcx") n => _, inout("rdi") dst => _, inout("rsi") src => _,
                         options(nostack, preserves_flags));
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize)
    -> *mut u8
{
    unsafe {
        core::arch::asm!("rep stosb", inout("rcx") n => _, inout("rdi") dst => _, in("al") value as u8,
                         options(nostack, preserves_flags));
    }
    dst
}

/// And one the compiler uses when the two runs may overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize)
    -> *mut u8
{
    unsafe {
        if (dst as usize) < src as usize {
            return memcpy(dst, src, n);
        }
        let mut i = n;
        while i > 0 {
            i -= 1;
            dst.add(i).write_volatile(src.add(i).read_volatile());
        }
    }
    dst
}

/// What comparing two runs of names or numbers comes down to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe {
        for i in 0..n {
            let (x, y) = (a.add(i).read_volatile(), b.add(i).read_volatile());
            if x != y {
                return x as i32 - y as i32;
            }
        }
    }
    0
}

pub(crate) type Handle = *mut c_void;

/// The process's heap, for what has no fixed size: windows, their text,
/// the messages waiting for each thread.
struct Heap;

unsafe impl core::alloc::GlobalAlloc for Heap {
    // The heap gives sixteen-byte alignment, and nothing here asks for
    // more.
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 0, l.size()) }
    }
    unsafe fn alloc_zeroed(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 8, l.size()) }
    }
    unsafe fn dealloc(&self, p: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, p) };
    }
    unsafe fn realloc(&self, p: *mut u8, _: core::alloc::Layout, n: usize) -> *mut u8 {
        unsafe { HeapReAlloc(GetProcessHeap(), 0, p, n) }
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

// How `user32` reaches the kernel. Not Windows functions - see the
// shim, which is the only path from a library here to a system call.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, n: usize) -> *mut u8;
    fn HeapReAlloc(heap: Handle, flags: u32, p: *mut u8, n: usize) -> *mut u8;
    fn HeapFree(heap: Handle, flags: u32, p: *mut u8) -> i32;
    fn muninn_log(text: *const u8, len: u64);
    fn muninn_net_event(out: *mut u64) -> u64;
    fn ExitProcess(code: u32) -> !;
    fn SetLastError(code: u32);
}

/// Says why a call failed, the way every Windows function does: the
/// code goes where `GetLastError` reads it, and the caller's return
/// value carries the failure itself.
pub(crate) fn fail(code: u32) {
    unsafe { SetLastError(code) }
}

pub(crate) const ERROR_INVALID_HANDLE: u32 = 6;
pub(crate) const ERROR_NOT_SUPPORTED: u32 = 50;
pub(crate) const ERROR_INVALID_PARAMETER: u32 = 87;
pub(crate) const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub(crate) const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_CANNOT_FIND_WND_CLASS: u32 = 1407;
const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;
const ERROR_CLASS_HAS_WINDOWS: u32 = 1412;

pub(crate) const MAKE: u64 = 0;
pub(crate) const SHOW: u64 = 2;
pub(crate) const PRESENT: u64 = 3;
/// A new size for a window, `b` packing width and height.
pub(crate) const RESIZE: u64 = 6;
/// Where a window is on the screen and its size, as four i32s at `b`.
pub(crate) const PLACE: u64 = 8;
/// A window moved on the screen, `b` packing x and y.
pub(crate) const MOVE: u64 = 9;
/// How a window is put over what is under it: `b` as draw.rs packs it.
pub(crate) const COMPOSE: u64 = 10;
/// Which window owns a window, `b` its number or all ones for none.
pub(crate) const OWNER: u64 = 11;
/// What this program calls a window: `b` its handle.
pub(crate) const KNOWN_AS: u64 = 12;
/// The window that a program which started this one calls `a`.
pub(crate) const STARTED_BY: u64 = 13;
pub(crate) const WM_SIZE: u32 = 0x0005;

/// The display as the kernel describes it: the panel's mode (width and
/// height in pixels), its refresh rate in millihertz - zero when nothing
/// has measured it. Every monitor, metric and mode answer in this library is
/// made from this one question, so none can disagree with another or
/// with the glass. Zeros when there is no screen at all.
#[derive(Clone, Copy)]
pub(crate) struct Screen {
    pub w: i32,
    pub h: i32,
    pub millihertz: u32,
}

/// The smallest a window with a caption is made or sized, wide and high:
/// Windows' own at this scale. The desktop stops a drag sooner (320 by
/// 200), but that is its hand on the edge and not the window's limit:
/// taken for one, a program asking for 256 by 160 was given 320 by 200.
pub(crate) const MIN_TRACK: (i32, i32) = (136, 39);

/// The kernel's "what is the display" (SYS_WINDOW 7).
const DISPLAY: u64 = 7;

pub(crate) fn screen() -> Screen {
    let mut v = [0u32; 5];
    if unsafe { muninn_window(DISPLAY, v.as_mut_ptr() as u64, 0, 0) } == REFUSED {
        return Screen { w: 0, h: 0, millihertz: 0 };
    }
    Screen { w: v[0] as i32, h: v[1] as i32, millihertz: v[2] }
}

pub(crate) const WM_MOVE: u32 = 0x0003;
pub(crate) const WM_SHOWWINDOW: u32 = 0x0018;
pub(crate) const WM_GETMINMAXINFO: u32 = 0x0024;
pub(crate) const WM_WINDOWPOSCHANGING: u32 = 0x0046;
pub(crate) const WM_WINDOWPOSCHANGED: u32 = 0x0047;

pub(crate) const SWP_NOSIZE: u32 = 0x0001;
pub(crate) const SWP_NOMOVE: u32 = 0x0002;
pub(crate) const SWP_NOZORDER: u32 = 0x0004;
pub(crate) const SWP_NOACTIVATE: u32 = 0x0010;
pub(crate) const SWP_SHOWWINDOW: u32 = 0x0040;
pub(crate) const SWP_HIDEWINDOW: u32 = 0x0080;
pub(crate) const SWP_NOSENDCHANGING: u32 = 0x0400;
/// Set by the system, never by a caller, in the WINDOWPOS of
/// WM_WINDOWPOSCHANGED: the client area kept its size, or its place.
/// DefWindowProc sends WM_SIZE and WM_MOVE only when they are clear.
pub(crate) const SWP_NOCLIENTSIZE: u32 = 0x0800;
pub(crate) const SWP_NOCLIENTMOVE: u32 = 0x1000;
const SWP_STATECHANGED: u32 = 0x8000;

/// `WINDOWPOS`, as a program compiles against it: two handles, then x,
/// y, cx, cy and the flags - forty bytes on x64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WindowPos {
    pub window: Handle,
    pub after: Handle,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub flags: u32,
}

/// Puts a window on the glass or takes it off, telling the kernel only
/// when that changes, and keeps WS_VISIBLE in its style in step - the
/// style bit is what IsWindowVisible and GetWindowLong report. A child is
/// drawn by its parent, and a message-only window by nobody: for them the
/// bit is all there is.
///
/// `quiet` is a window shown without being activated (SWP_NOACTIVATE,
/// SW_SHOWNOACTIVATE, SW_SHOWNA): the desktop puts it on top and leaves
/// the front where it was. A window with WS_POPUP and no caption is one
/// with no frame, and the desktop is told that too.
unsafe fn set_shown(window: Handle, show: bool, quiet: bool) -> bool {
    let glass = if show { wm::glass_made(window) } else { wm::glass(window) };
    let mut bare = false;
    let changed = wm::with(|s| s.window(window).is_some_and(|w| {
        w.style = if show { w.style | WS_VISIBLE } else { w.style & !WS_VISIBLE };
        if show { w.dirty = true; }
        bare = w.style & WS_POPUP != 0 && w.style & WS_CAPTION != WS_CAPTION;
        core::mem::replace(&mut w.shown, show) != show
    }));
    if let Some(g) = glass.filter(|_| changed) {
        unsafe {
            let how = if show { 1 | (quiet as u64) << 1 | (bare as u64) << 2 } else { 0 };
            muninn_window(SHOW, g as u64, how, 0);
            if show {
                muninn_window(PRESENT, g as u64, 0, 0);
            }
        }
    }
    if changed {
        notice::window_did(if show { notice::EVENT_OBJECT_SHOW } else { notice::EVENT_OBJECT_HIDE }, window);
    }
    changed
}

/// `SetWindowPos`, in the order Windows does it:
///
/// 1. WM_WINDOWPOSCHANGING with the request, which the procedure may
///    change (unless SWP_NOSENDCHANGING). DefWindowProc's part is to hold
///    the size within WM_GETMINMAXINFO's track sizes.
/// 2. The change: the window is its new size, on the glass too if it is
///    there, and is shown or hidden for SWP_SHOWWINDOW and
///    SWP_HIDEWINDOW.
/// 3. WM_WINDOWPOSCHANGED with what happened. DefWindowProc turns that
///    into WM_SIZE when the client area changed size, and WM_MOVE when
///    it moved - so a program that answers WM_WINDOWPOSCHANGED itself
///    without passing it on hears no WM_SIZE, as on Windows.
///
/// A window here has no frame, so the window and its client area are the
/// same rectangle (AdjustWindowRectEx says so too). A top-level window is
/// where it is on the screen - its pane's picture, on the desktop - and
/// moves when it is asked to; a child is where it was put in its parent.
/// Nothing happens to the size a window already has - which is what ends
/// the loop when a program answers WM_SIZE by asking for the size it was
/// just given.
///
/// Without SWP_NOACTIVATE a top-level window that can be seen is made the
/// active one and brought to the front, after the change and before
/// WM_WINDOWPOSCHANGED, which is where Windows' WM_ACTIVATEAPP,
/// WM_NCACTIVATE, WM_ACTIVATE and WM_SETFOCUS come when a window is
/// first shown.
pub(crate) unsafe fn set_window_pos(window: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool {
    unsafe {
        let Some((is_x, is_y, is_w, is_h)) = place_of(window) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return false;
        };
        let child = wm::style(window) & WS_CHILD != 0;
        let mut pos = WindowPos {
            window, after: core::ptr::null_mut(),
            x: if flags & SWP_NOMOVE != 0 { is_x } else { x },
            y: if flags & SWP_NOMOVE != 0 { is_y } else { y },
            cx: if flags & SWP_NOSIZE != 0 { is_w } else { w },
            cy: if flags & SWP_NOSIZE != 0 { is_h } else { h },
            flags: flags & 0x7FF,
        };
        if flags & SWP_NOSENDCHANGING == 0 {
            queue::send(window, WM_WINDOWPOSCHANGING, 0, &raw mut pos as isize, true);
        }
        let mut changed = pos.flags & (SWP_NOZORDER | SWP_NOACTIVATE);
        if pos.flags & SWP_NOMOVE == 0 && (pos.x != is_x || pos.y != is_y) {
            wm::with(|s| if let Some(w) = s.window(window) { w.x = pos.x; w.y = pos.y; });
            if let Some(g) = wm::glass(window).filter(|_| !child) {
                muninn_window(MOVE, g as u64, pos.x as u32 as u64 | (pos.y as u32 as u64) << 32, 0);
            }
        } else {
            changed |= SWP_NOMOVE | SWP_NOCLIENTMOVE;
        }
        if pos.flags & SWP_NOSIZE == 0 && (pos.cx != is_w || pos.cy != is_h) {
            let glass = wm::glass(window);
            if pos.cx < 0 || pos.cy < 0 || pos.cx > 0xFFFF || pos.cy > 0xFFFF
                || glass.is_some_and(|g| pos.cx == 0 || pos.cy == 0 || pos.cx > 4095 || pos.cy > 4095
                    || muninn_window(RESIZE, g as u64,
                                     (pos.cx as u64 & 0xFFFF) | ((pos.cy as u64 & 0xFFFF) << 16), 0) == REFUSED)
            {
                fail(ERROR_INVALID_PARAMETER);
                return false;
            }
            // Said, because a window that changes size changes a
            // swapchain's: M&M asked for 1280x720 and presented at
            // 2560x1440 with nothing in the log saying who resized it.
            if let Some(g) = glass {
                say(&[b"window ", b" resized to ", b"x", b" (was ", b"x", b")"],
                    &[g as i64, pos.cx as i64, pos.cy as i64, is_w as i64, is_h as i64, i64::MIN]);
            }
            wm::with(|s| if let Some(w) = s.window(window) { w.w = pos.cx; w.h = pos.cy; w.dirty = true; });
        } else {
            changed |= SWP_NOSIZE | SWP_NOCLIENTSIZE;
        }
        if pos.flags & SWP_SHOWWINDOW != 0 && set_shown(window, true, pos.flags & SWP_NOACTIVATE != 0) {
            changed |= SWP_SHOWWINDOW;
        } else if pos.flags & SWP_HIDEWINDOW != 0 && set_shown(window, false, false) {
            changed |= SWP_HIDEWINDOW;
        }
        if pos.flags & SWP_NOACTIVATE == 0 && !child && wm::style(window) & WS_VISIBLE != 0 {
            focus::activate(window, focus::WA_ACTIVE, true);
        }
        let first = wm::with(|s| s.window(window).is_some_and(|w| {
            let first = !w.sized && w.shown;
            if first || changed & SWP_NOCLIENTSIZE == 0 { w.sized = true; }
            first
        }));
        if first {
            // The first time a shown window is told where it is.
            changed &= !(SWP_NOCLIENTSIZE | SWP_NOCLIENTMOVE);
            changed |= SWP_STATECHANGED;
        }
        let Some((x, y, w, h)) = place_of(window) else { return true };
        let mut done = WindowPos { window, after: core::ptr::null_mut(), x, y, cx: w, cy: h, flags: changed };
        queue::send(window, WM_WINDOWPOSCHANGED, 0, &raw mut done as isize, true);
        true
    }
}

/// Where a window is and its size: a top-level one on the screen, a
/// child in its parent. For one on the glass both are the kernel's word:
/// the desktop may have moved its pane.
pub(crate) fn place_of(window: Handle) -> Option<(i32, i32, i32, i32)> {
    let (glass, r) = wm::with(|s| s.window(window).map(|w| (w.glass, (w.x, w.y, w.w, w.h))))?;
    if let Some(g) = glass {
        let mut at = [0i32; 4];
        if unsafe { muninn_window(PLACE, g as u64, at.as_mut_ptr() as u64, 0) } != REFUSED {
            return Some((at[0], at[1], at[2], at[3]));
        }
    }
    Some(r)
}

/// A top-level window made a new size, as `MoveWindow` and a user's drag
/// of its pane do: `SetWindowPos` with the size alone.
pub(crate) unsafe fn resize_window(window: Handle, w: i32, h: i32) -> bool {
    unsafe { set_window_pos(window, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }
}

/// `MINMAXINFO`'s defaults, as DefWindowProc fills it before sending
/// WM_GETMINMAXINFO: the maximized size and place (the whole screen - a
/// window here has no frame to hang off its edges), and the smallest and
/// largest sizes a window may be - `MIN_TRACK` and the screen. Five POINTs: reserved, max size, max position, min
/// track, max track.
pub(crate) fn min_max_defaults() -> [i32; 10] {
    let s = screen();
    [0, 0, s.w, s.h, 0, 0, MIN_TRACK.0, MIN_TRACK.1, s.w, s.h]
}

/// The desktop window: the value Windows has always given it, and a
/// rectangle the size of the screen.
pub(crate) const DESKTOP: Handle = 0x0001_0010 as Handle;
/// Hidden for good and its surface given back, for a window that will
/// not be shown again.
pub(crate) const RELEASE: u64 = 5;
pub(crate) const REFUSED: u64 = u64::MAX;

/// How many windows of one process's can be on the glass at once.
pub(crate) const MAX_GLASS: usize = 8;

/// Whether each dialog's window, by its number on the glass, has changed
/// since the dialog manager last drew it.
pub(crate) static mut WINDOW_DIRTY: [bool; MAX_GLASS] = [false; MAX_GLASS];

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowExA(
    extended: u32, class_name: *const u8, window_name: *const u8, style: u32,
    x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
    instance: Handle, param: *mut c_void,
) -> Handle {
    unsafe {
        // A child of a dialog is one of its controls, not a window of
        // its own. (The menu argument is the control's id for a child.)
        if style & WS_CHILD != 0 && dialog::dialog_of_window(parent).is_some() {
            let control = dialog::create_control(
                parent, class_name, window_name, style, x, y, width, height,
                menu as usize as u16);
            if !control.is_null() {
                return control;
            }
        }
        wm::create(wm::Making {
            ex: extended, class: class_name as *const c_void, name: window_name as *const c_void, style,
            x, y, w: width, h: height, parent, menu: menu as usize, instance: instance as usize, param,
            wide: false,
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowExW(
    extended: u32, class_name: *const u16, window_name: *const u16, style: u32,
    x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
    instance: Handle, param: *mut c_void,
) -> Handle {
    unsafe {
        if style & WS_CHILD != 0 && dialog::dialog_of_window(parent).is_some() {
            // The dialog manager keeps its controls' text narrow.
            let narrow = |p: *const u16| {
                let mut t = wm::narrowed(&wm::wide_at(p));
                t.push(0);
                t
            };
            let class = if (class_name as usize) > 0xFFFF { Some(narrow(class_name)) } else { None };
            let name = if window_name.is_null() { None } else { Some(narrow(window_name)) };
            let control = dialog::create_control(
                parent, class.as_ref().map_or(class_name as *const u8, |c| c.as_ptr()),
                name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()), style, x, y, width, height,
                menu as usize as u16);
            if !control.is_null() {
                return control;
            }
        }
        wm::create(wm::Making {
            ex: extended, class: class_name as *const c_void, name: window_name as *const c_void, style,
            x, y, w: width, h: height, parent, menu: menu as usize, instance: instance as usize, param,
            wide: true,
        })
    }
}

/// A line on the program's console/// Where the pointer is right now, as the kernel packs it.
/// A line on the program's console about something structural - a
/// window made, a dialog begun or ended - so that a program with no
/// console output of its own still leaves a trail. Each part is
/// followed by the number at its index, if there is one.
pub(crate) fn say(parts: &[&[u8]], numbers: &[i64]) {
    let mut line = [0u8; 512];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() {
                line[n] = c;
                n += 1;
            }
        }
    };
    put(b"user32: ");
    for (i, part) in parts.iter().enumerate() {
        put(part);
        if i < numbers.len() && numbers[i] != i64::MIN {
            let mut digits = [0u8; 21];
            let mut k = digits.len();
            let mut v = numbers[i].unsigned_abs();
            loop {
                k -= 1;
                digits[k] = b'0' + (v % 10) as u8;
                v /= 10;
                if v == 0 { break; }
            }
            if numbers[i] < 0 {
                k -= 1;
                digits[k] = b'-';
            }
            put(&digits[k..]);
        }
    }
    unsafe { muninn_log(line.as_ptr(), n as u64) };
}

/// Shows or hides a window, and answers whether it was visible before -
/// nonzero if it was, zero if it was hidden - as Windows does.
///
/// Every showing command is the same showing here: there is no
/// minimised or maximised state, so SW_MINIMIZE and SW_MAXIMIZE show
/// the window at its size like SW_SHOWNORMAL. A window that changes
/// state hears WM_SHOWWINDOW first and then, through `SetWindowPos`,
/// WM_WINDOWPOSCHANGING and WM_WINDOWPOSCHANGED - which an overlapped
/// window shown for the first time turns into its first WM_SIZE and
/// WM_MOVE. Showing a shown window (or hiding a hidden one) sends nothing
/// and asks the kernel nothing.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ShowWindow(window: Handle, how: i32) -> i32 {
    unsafe {
        if dialog::show_control(window, how != 0) {
            return 1;
        }
        if dialog::dialog_of_window(window).is_some() {
            // A dialog's window is the dialog manager's; it is shown and
            // hidden as before, and is the active window while it shows.
            let Some(i) = wm::glass(window) else { return 0 };
            muninn_window(SHOW, i as u64, (how != 0) as u64, 0);
            muninn_window(PRESENT, i as u64, 0, 0);
            if how != 0 { focus::activate(window, focus::WA_ACTIVE, true); } else { focus::leaving(window) }
            return 1;
        }
        let Some((was, shown)) = wm::with(|s| s.window(window).map(|w| (w.style & WS_VISIBLE != 0, w.shown))) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        let show = how != 0;
        if show == shown && was == show {
            return was as i32;
        }
        queue::send(window, WM_SHOWWINDOW, show as usize, 0, true);
        let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER
            | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW }
            | if how == 4 || how == 8 || how == 7 { SWP_NOACTIVATE } else { 0 };
        set_window_pos(window, 0, 0, 0, 0, flags);
        if !show {
            focus::leaving(window);
        }
        was as i32
    }
}

/// Paints what a window is owed now, rather than when its thread next
/// has nothing else to do.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UpdateWindow(window: Handle) -> i32 {
    unsafe {
        let Some((dirty, seen, dialog)) = wm::with(|s| s.window(window).map(|w| (w.dirty, w.style & WS_VISIBLE != 0, w.dialog)))
        else { return 0 };
        if dirty && seen && !dialog {
            queue::send(window, WM_PAINT, 0, 0, true);
        }
        if let Some(g) = wm::glass(window) {
            muninn_window(PRESENT, g as u64, 0, 0);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsIconic(_window: Handle) -> i32 { 0 }

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// The window's own coordinates, which start at zero: a program draws
/// relative to its window and does not know where on the screen it is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClientRect(window: Handle, into: *mut Rect) -> i32 {
    if window == DESKTOP {
        if into.is_null() { return 0; }
        unsafe {
            (*into).left = 0;
            (*into).top = 0;
            (*into).right = extras::GetSystemMetrics(0);
            (*into).bottom = extras::GetSystemMetrics(1);
        }
        return 1;
    }
    if let Some((_, _, w, h)) = dialog::control_rect(window) {
        if into.is_null() { return 0; }
        unsafe {
            (*into).left = 0;
            (*into).top = 0;
            (*into).right = w;
            (*into).bottom = h;
        }
        return 1;
    }
    unsafe {
        let Some((_, _, w, h)) = place_of(window) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        if into.is_null() {
            return 0;
        }
        into.write_unaligned(Rect { left: 0, top: 0, right: w, bottom: h });
        1
    }
}

/// Where a window is on the screen: a top-level one where it is, a child
/// past everything it is in.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowRect(window: Handle, into: *mut Rect) -> i32 {
    if window == DESKTOP || into.is_null() {
        return unsafe { GetClientRect(window, into) };
    }
    if let Some((x, y, w, h)) = dialog::control_rect(window) {
        unsafe { into.write_unaligned(Rect { left: x, top: y, right: x + w, bottom: y + h }) };
        return 1;
    }
    let Some((mut x, mut y, w, h)) = place_of(window) else {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    let mut up = window;
    while wm::style(up) & WS_CHILD != 0 {
        up = wm::GetParent(up);
        let Some((px, py, _, _)) = place_of(up) else { break };
        x += px;
        y += py;
    }
    unsafe { into.write_unaligned(Rect { left: x, top: y, right: x + w, bottom: y + h }) };
    1
}

// ---- what is to be painted ---------------------------------------------

/// `PAINTSTRUCT`, enough of it to be the right size. A program reads
/// `hdc` and sometimes `rcPaint`; the rest it passes back unchanged.
#[repr(C)]
pub struct PaintStruct {
    pub hdc: Handle,
    pub erase: i32,
    pub paint: Rect,
    pub restore: i32,
    pub incremental: i32,
    pub reserved: [u8; 32],
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InvalidateRect(
    window: Handle, _rect: *const Rect, _erase: i32,
) -> i32 {
    if window.is_null() {
        // No window at all means every one of them.
        wm::with(|s| s.all().for_each(|w| w.dirty = !w.message_only));
        return 1;
    }
    set_dirty(window, true) as i32
}

// ---- messages --------------------------------------------------------

pub(crate) const WM_PAINT: u32 = 0x000F;
pub(crate) const WM_CHAR: u32 = 0x0102;
/// `MSG`, in the layout a program compiles against.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Msg {
    pub window: Handle,
    pub message: u32,
    pub wparam: usize,
    pub lparam: isize,
    pub time: u32,
    pub x: i32,
    pub y: i32,
    pub private: u32,
}

pub(crate) const WM_MOUSEMOVE: u32 = 0x0200;
pub(crate) const WM_LBUTTONDOWN: u32 = 0x0201;
pub(crate) const WM_LBUTTONUP: u32 = 0x0202;
pub(crate) const WM_TIMER: u32 = 0x0113;
pub(crate) const WM_CLOSE: u32 = 0x0010;

#[unsafe(no_mangle)]
pub extern "win64" fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    default_procedure(window, message, wparam, lparam, false)
}

/// What a window procedure returns for a message it does not handle.
/// Zero for almost everything, which is what the real one does.
fn default_procedure(window: Handle, message: u32, wparam: usize, lparam: isize, wide: bool) -> isize {
    if let Some(answer) = unsafe { wm::default_text(window, message, wparam, lparam, wide) } {
        return answer;
    }
    if let Some(answer) = unsafe { default_input(window, message, wparam, lparam) } {
        return answer;
    }
    // The size a window is being given is held within the track sizes
    // WM_GETMINMAXINFO settles on, for a window the user could size -
    // an overlapped one, or any with a sizing border - as Windows'
    // default does. The procedure has had its say in WM_GETMINMAXINFO.
    if message == WM_WINDOWPOSCHANGING && lparam != 0 {
        let style = wm::style(window);
        let pos = lparam as *mut WindowPos;
        unsafe {
            // A dialog's window is the size its template gives it, and one
            // for messages alone is no size anybody drags.
            if (*pos).flags & SWP_NOSIZE == 0
                && (style & WS_THICKFRAME != 0 || style & (WS_POPUP | WS_CHILD) == 0)
                && wm::with(|s| s.window(window).is_some_and(|w| !w.dialog && !w.message_only))
            {
                let mut mm = min_max_defaults();
                queue::send(window, WM_GETMINMAXINFO, 0, mm.as_mut_ptr() as isize, true);
                let (lo_w, lo_h, hi_w, hi_h) = (mm[6], mm[7], mm[8], mm[9]);
                if hi_w >= lo_w && hi_h >= lo_h {
                    (*pos).cx = (*pos).cx.clamp(lo_w, hi_w);
                    (*pos).cy = (*pos).cy.clamp(lo_h, hi_h);
                }
            }
        }
        return 0;
    }
    // The change made: WM_MOVE if the client area moved, WM_SIZE if it
    // changed size, each with the client area's new place or size - the
    // messages a program usually lays itself out on.
    if message == WM_WINDOWPOSCHANGED && lparam != 0 {
        let pos = unsafe { (lparam as *const WindowPos).read() };
        let pair = |a: i32, b: i32| ((b as isize & 0xFFFF) << 16) | (a as isize & 0xFFFF);
        if pos.flags & SWP_NOCLIENTMOVE == 0 {
            queue::send(window, WM_MOVE, 0, pair(pos.x, pos.y), true);
        }
        if pos.flags & SWP_NOCLIENTSIZE == 0 {
            queue::send(window, WM_SIZE, 0, pair(pos.cx, pos.cy), true);
        }
        return 0;
    }
    // Closing a window that does not handle WM_CLOSE itself destroys
    // it, which is what the default does on Windows.
    if message == WM_CLOSE {
        unsafe { wm::DestroyWindow(window) };
    }
    // A window that does not paint itself is painted by the default,
    // which on Windows means it is no longer owed a paint. Ours left it
    // dirty, so PuTTY's hidden timer window - which hands WM_PAINT
    // straight here - was offered WM_PAINT forever, ahead of every
    // timer, and the terminal, which PuTTY redraws from a timer, stayed
    // black.
    if message == WM_PAINT {
        set_dirty(window, false);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    default_procedure(window, message, wparam, lparam, true)
}

/// What `DefWindowProc` does with the messages the keyboard, the pointer
/// and activation bring, as Microsoft documents each. None for any other
/// message.
///
/// - WM_ACTIVATE: a window made active is given the keyboard.
/// - WM_NCACTIVATE: TRUE, which lets the change go on.
/// - WM_NCHITTEST: the client area, inside the window - it has no frame -
///   and nowhere outside it.
/// - WM_MOUSEACTIVATE and WM_SETCURSOR: a child's parent is asked first.
///   Left to itself a press activates the window (MA_ACTIVATE), and the
///   cursor over a client area is the class's.
/// - WM_MOUSEWHEEL and WM_MOUSEHWHEEL: passed to the parent, so a wheel
///   turned over a child scrolls what the child is in.
/// - WM_RBUTTONUP and WM_NCRBUTTONUP: WM_CONTEXTMENU, to the window; left
///   alone, that goes to the parent.
/// - WM_SYSKEYDOWN of F4 with Alt: WM_SYSCOMMAND with SC_CLOSE, which is
///   WM_CLOSE.
/// - WM_CANCELMODE: the pointer, if this window captured it, is let go.
///
/// A window has no menu bar and no frame here, so the rest of what Alt,
/// F10 and a press on a frame do on Windows - the menu loop, moving and
/// sizing by the frame - has nothing to act on and is not done.
unsafe fn default_input(window: Handle, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_SETCURSOR: u32 = 0x0020;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_CANCELMODE: u32 = 0x001F;
    const WM_CONTEXTMENU: u32 = 0x007B;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCACTIVATE: u32 = 0x0086;
    const WM_NCRBUTTONUP: u32 = 0x00A5;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const WM_SYSCOMMAND: u32 = 0x0112;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_MOUSEHWHEEL: u32 = 0x020E;
    const SC_CLOSE: usize = 0xF060;
    const VK_F4: usize = 0x73;
    let parent = || {
        let p = if wm::style(window) & WS_CHILD != 0 { wm::GetParent(window) } else { core::ptr::null_mut() };
        (!p.is_null()).then_some(p)
    };
    unsafe {
        Some(match message {
            WM_ACTIVATE => {
                if wparam & 0xFFFF != 0 && wparam >> 16 == 0 {
                    focus::set_focus(window);
                }
                0
            }
            WM_NCACTIVATE => 1,
            WM_NCHITTEST => {
                let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
                let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
                (GetWindowRect(window, &mut r) != 0 && x >= r.left && x < r.right && y >= r.top && y < r.bottom) as isize
            }
            WM_MOUSEACTIVATE => match parent() {
                Some(p) => queue::send(p, message, wparam, lparam, true),
                None => 1,
            },
            WM_SETCURSOR => {
                if let Some(p) = parent() {
                    if queue::send(p, message, wparam, lparam, true) != 0 {
                        return Some(1);
                    }
                }
                if lparam & 0xFFFF == 1 {
                    let cursor = wm::GetClassLongPtrW(window, -12);
                    if cursor != 0 {
                        pictures::SetCursor(cursor as Handle);
                        return Some(1);
                    }
                }
                0
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => match parent() {
                Some(p) => queue::send(p, message, wparam, lparam, true),
                None => 0,
            },
            WM_RBUTTONUP => {
                let mut at = [lparam as i16 as i32, (lparam >> 16) as i16 as i32];
                points::ClientToScreen(window, &mut at);
                queue::send(window, WM_CONTEXTMENU, window as usize, events::point(at[0], at[1]), true);
                0
            }
            WM_NCRBUTTONUP => {
                queue::send(window, WM_CONTEXTMENU, window as usize, lparam, true);
                0
            }
            WM_CONTEXTMENU => match parent() {
                Some(p) => queue::send(p, message, wparam, lparam, true),
                None => 0,
            },
            WM_SYSKEYDOWN if wparam == VK_F4 && lparam & (1 << 29) != 0 => {
                queue::send(window, WM_SYSCOMMAND, SC_CLOSE, 0, true);
                0
            }
            WM_SYSCOMMAND if wparam & 0xFFF0 == SC_CLOSE => {
                queue::send(window, WM_CLOSE, 0, 0, true);
                0
            }
            WM_CANCELMODE => {
                if focus::GetCapture() == window {
                    focus::ReleaseCapture();
                }
                0
            }
            _ => return None,
        })
    }
}

/// Whether a window is owed a paint. A dialog's is the dialog manager's
/// to know. False for a handle that is no window.
fn set_dirty(window: Handle, dirty: bool) -> bool {
    let r = wm::with(|s| s.window(window).map(|w| {
        w.dirty = dirty && !w.message_only;
        w.glass.filter(|_| w.dialog)
    }));
    match r {
        Some(Some(g)) => {
            unsafe { (&raw mut WINDOW_DIRTY as *mut bool).add(g).write(dirty) };
            true
        }
        Some(None) => true,
        None => {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            false
        }
    }
}

/// Marks a window as painted without painting it, which is what a
/// program that draws some other way - a game through Direct3D - says
/// in answer to WM_PAINT so it is not asked again.
///
/// The paint owed is kept as one flag per window, not a region, so only
/// a rectangle covering the whole client area (or none, which means all
/// of it) settles it; part of a window leaves the window still owed a
/// paint, which is true. No window at all asks Windows to invalidate
/// and redraw every window, and that is what happens.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ValidateRect(window: Handle, rect: *const Rect) -> i32 {
    unsafe {
        if window.is_null() {
            return InvalidateRect(window, rect, 1);
        }
        if !rect.is_null() {
            let mut client = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(window, &mut client);
            let r = &*rect;
            if r.left > 0 || r.top > 0 || r.right < client.right || r.bottom < client.bottom {
                return 1;
            }
        }
        set_dirty(window, false) as i32
    }
}

/// The extra value a device driver or `SendInput` attached to the last/// The extra value a device driver or `SendInput` attached to the last
/// input message. Nothing here attaches one, so it is zero, which is
/// what Windows gives for input that came from a plain keyboard or
/// mouse.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMessageExtraInfo() -> isize {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    const THREAD_DETACH: u32 = 3;
    if reason == THREAD_DETACH {
        unsafe { wm::thread_ends() };
        clip::thread_ends();
        notice::thread_ends();
        station::thread_ends(wm::this_thread());
    }
    1
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // A library that panics has no caller to tell. Spinning here would
    // hang the program that loaded it with nothing to say why - the
    // dialog manager did exactly that once, and it took a run with
    // narration on both sides to find. So it says where, on the log,
    // and ends the program with a number no program uses for itself.
    let mut line = [0u8; 512];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() {
                line[n] = c;
                n += 1;
            }
        }
    };
    put(b"user32 panicked");
    if let Some(at) = info.location() {
        put(b" at ");
        put(at.file().as_bytes());
        put(b":");
        let mut digits = [0u8; 10];
        let mut v = at.line();
        let mut k = digits.len();
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 { break; }
        }
        put(&digits[k..]);
    }
    unsafe {
        muninn_log(line.as_ptr(), n as u64);
        ExitProcess(101)
    }
}
