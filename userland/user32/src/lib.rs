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
//! below); the mouse is the pointer the kernel reports (input.rs); the
//! low-level hooks are hooks.rs's. What is not, said plainly rather than
//! discovered: no frame or title bar of a window's own (the desktop draws
//! the pane around it), no position a program can set - the desktop
//! places panes - and no controls outside a dialog. A child is a place
//! in its parent with messages of its own; nothing clips or composes what
//! it draws.
//!
//! The device context a program is handed is not a drawing interface:
//! it is the address of the window's own pixels, four bytes each in
//! blue-green-red order. `gdi32` is where drawing *into* that belongs,
//! and a program that writes the pixels itself - which is what a game or
//! any software renderer does - needs nothing else.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use wm::{WS_CHILD, WS_POPUP, WS_THICKFRAME, WS_VISIBLE};

mod clip;
mod dialog;
mod display;
mod dpi;
mod extras;
mod game;
mod hooks;
mod input;
mod keyboard;
mod letters;
mod notice;
mod points;
mod queue;
mod resource;
mod station;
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
    pub(crate) fn muninn_key() -> u64;
    fn muninn_mouse() -> u64;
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

// `FillRect` is a `user32` call that does `gdi32` work, which is where
// Windows draws the line too - the brush is a GDI object and the
// rectangle is a window idea. There are no brushes here, so the colour
// goes across directly.
#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32;
}

pub(crate) const MAKE: u64 = 0;
pub(crate) const LOCATE: u64 = 1;
pub(crate) const SHOW: u64 = 2;
pub(crate) const PRESENT: u64 = 3;
/// A new size for a window, `b` packing width and height.
pub(crate) const RESIZE: u64 = 6;
pub(crate) const WM_SIZE: u32 = 0x0005;
/// The kernel's code for "the user resized this window's pane". Must
/// match RESIZE_FLAG in kernel/src/window.rs.
pub(crate) const RESIZE_FLAG: u32 = 0x4000_0000;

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
unsafe fn set_shown(window: Handle, show: bool) -> bool {
    let glass = if show { wm::glass_made(window) } else { wm::glass(window) };
    let changed = wm::with(|s| s.window(window).is_some_and(|w| {
        w.style = if show { w.style | WS_VISIBLE } else { w.style & !WS_VISIBLE };
        if show { w.dirty = true; }
        core::mem::replace(&mut w.shown, show) != show
    }));
    if let Some(g) = glass.filter(|_| changed) {
        unsafe {
            muninn_window(SHOW, g as u64, show as u64, 0);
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
/// same rectangle (AdjustWindowRectEx says so too). Where a top-level
/// window is on the screen belongs to the desktop, which places and moves
/// its pane: such a window is at the origin of its own coordinates, so a
/// requested position is offered to the procedure and then not taken,
/// and the change reports no move. A child is where it was put in its
/// parent. Nothing happens to the size a window already has - which is
/// what ends the loop when a program answers WM_SIZE by asking for the
/// size it was just given.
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
        if child && pos.flags & SWP_NOMOVE == 0 && (pos.x != is_x || pos.y != is_y) {
            wm::with(|s| if let Some(w) = s.window(window) { w.x = pos.x; w.y = pos.y; });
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
        if pos.flags & SWP_SHOWWINDOW != 0 && set_shown(window, true) {
            changed |= SWP_SHOWWINDOW;
            if let Some(g) = wm::glass(window) { set_active(g) }
        } else if pos.flags & SWP_HIDEWINDOW != 0 && set_shown(window, false) {
            changed |= SWP_HIDEWINDOW;
            if let Some(g) = wm::glass(window) { clear_active(g) }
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

/// Where a window is and its size: a top-level one at the origin of its
/// own coordinates, a child where it is in its parent. The kernel's word
/// for the size of one on the glass.
pub(crate) fn place_of(window: Handle) -> Option<(i32, i32, i32, i32)> {
    let (glass, r) = wm::with(|s| s.window(window).map(|w| {
        let own = w.style & WS_CHILD != 0 || w.message_only;
        (w.glass, (if own { w.x } else { 0 }, if own { w.y } else { 0 }, w.w, w.h))
    }))?;
    if let Some(g) = glass {
        let mut size = [0u32; 2];
        if unsafe { muninn_window(LOCATE, g as u64, size.as_mut_ptr() as u64, 0) } != REFUSED {
            return Some((r.0, r.1, size[0] as i32, size[1] as i32));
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

/// The window in front, as far as this process knows: the one last
/// shown, or any it has on the glass.
pub(crate) fn first_window() -> Handle {
    let active = GetActiveWindow();
    if !active.is_null() {
        return active;
    }
    (0..MAX_GLASS).map(wm::handle_of).find(|h| !h.is_null()).unwrap_or(core::ptr::null_mut())
}

/// Where the pointer is right now, as the kernel packs it.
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

pub(crate) fn pointer_now() -> u64 {
    unsafe { muninn_mouse() }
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
            // hidden as before.
            let Some(i) = wm::glass(window) else { return 0 };
            if how != 0 { set_active(i) } else { clear_active(i) }
            muninn_window(SHOW, i as u64, (how != 0) as u64, 0);
            muninn_window(PRESENT, i as u64, 0, 0);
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
        if show && flags & SWP_NOACTIVATE == 0 {
            if let Some(g) = wm::glass(window) { set_active(g) }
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

/// Where a window is: a top-level one at the origin, which is where its
/// own coordinates start; a child past everything it is in.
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

// ---- drawing ---------------------------------------------------------
//
// A device context here is the window's pixels and nothing else. There
// is no drawing interface behind it: a program writes the bytes. That is
// what a software renderer does anyway, and it is the honest shape of
// what this provides.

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

/// The address of a window's pixels, which is what this system's device
/// context is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDC(window: Handle) -> Handle {
    unsafe {
        let Some(i) = wm::glass_made(window) else {
            return core::ptr::null_mut();
        };
        let at = muninn_window(LOCATE, i as u64, 0, 0);
        if at == REFUSED { core::ptr::null_mut() } else { at as Handle }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReleaseDC(window: Handle, _dc: Handle) -> i32 {
    // Drawing done outside WM_PAINT becomes visible here, which is
    // where a program that draws that way expects it to.
    unsafe {
        if let Some(i) = wm::glass(window) {
            muninn_window(PRESENT, i as u64, 0, 0);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle {
    unsafe {
        let dc = GetDC(window);
        if !paint.is_null() {
            core::ptr::write_bytes(paint as *mut u8, 0, core::mem::size_of::<PaintStruct>());
            (*paint).hdc = dc;
            GetClientRect(window, &raw mut (*paint).paint);
        }
        dc
    }
}

/// Ends a paint, and puts what was painted on the screen.
///
/// The showing happens here rather than on every write, which is the
/// reason a program draws into its own buffer: a half-drawn frame is
/// never on the glass.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EndPaint(window: Handle, _paint: *const PaintStruct) -> i32 {
    unsafe {
        if !set_dirty(window, false) {
            return 0;
        }
        if let Some(i) = wm::glass(window) {
            muninn_window(PRESENT, i as u64, 0, 0);
        }
        1
    }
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

/// Fills a rectangle with a brush's colour.
///
/// A brush here is its colour and nothing else: `CreateSolidBrush`
/// returns the `COLORREF` as a handle, and this reads it back. That
/// works for a solid brush, which is the only kind anything makes, and
/// would be wrong for a hatched or pattern brush - of which there are
/// none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        let colour = (brush as usize & 0x00FF_FFFF) as u32;
        muninn_fill(dc, (*rect).left, (*rect).top,
                    (*rect).right - (*rect).left,
                    (*rect).bottom - (*rect).top, colour)
    }
}

/// A brush is its colour. The handle is the `COLORREF` with a bit set so
/// a null brush and black are not the same handle.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateSolidBrush(colour: u32) -> Handle {
    ((colour & 0x00FF_FFFF) as usize | 0x0100_0000) as Handle
}

/// The stock objects, as far as they are colours. A program asking for a
/// font or a pen gets a handle that means black, which is wrong for a
/// font and harmless for a pen that nothing draws with.
#[unsafe(no_mangle)]
pub extern "win64" fn GetStockObject(which: i32) -> Handle {
    let colour: u32 = match which {
        0 => 0x00FF_FFFF,  // WHITE_BRUSH
        4 => 0x0000_0000,  // BLACK_BRUSH
        5 => 0x0080_8080,  // DKGRAY_BRUSH, near enough
        _ => 0x0000_0000,
    };
    (colour as usize | 0x0100_0000) as Handle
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
/// The kernel's code for "the user asked this window to close", past
/// the end of Unicode. Must match CLOSE_CODE in kernel/src/window.rs.
pub(crate) const CLOSE_CODE: u32 = 0x11_0000;

/// The window input goes to when the kernel does not say - on the bare
/// console, where there are no panes and no focus to follow: the one
/// most recently shown. Its index plus one; zero for none.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_active(i: usize) {
    if ACTIVE.swap(i + 1, Ordering::Relaxed) != i + 1 {
        notice::window_did(notice::EVENT_SYSTEM_FOREGROUND, wm::handle_of(i));
    }
}

pub(crate) fn clear_active(i: usize) {
    let _ = ACTIVE.compare_exchange(i + 1, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Which window a key or click is for: the one the kernel named (its
/// number plus one), or the active one, or any there is.
pub(crate) fn input_window(named: u64) -> Handle {
    let named = named as usize;
    if named != 0 && named - 1 < MAX_GLASS {
        let h = wm::handle_of(named - 1);
        if !h.is_null() {
            return h;
        }
    }
    first_window()
}

/// What the pointer was doing last time anybody asked.
static POINTER_WAS: AtomicU64 = AtomicU64::new(0);

/// The pointer as the program has last been told of it - the state a
/// message-driven question like `GetKeyState` answers from.
pub(crate) fn pointer_was() -> u64 {
    POINTER_WAS.load(Ordering::Relaxed)
}

/// Turns the pointer's state into the events a program expects.
///
/// The kernel keeps a state because that is what a pointer is; a
/// program wants to be told when it changed. The difference between
/// the two readings is the message: moved, pressed, released - and
/// nothing at all when nothing happened, which is the common case
/// and costs one atomic load.
pub(crate) unsafe fn mouse_message(msg: *mut Msg) -> bool {
    unsafe {
        const HERE: u64 = 1 << 63;
        let now = muninn_mouse();
        let was = POINTER_WAS.swap(now, Ordering::Relaxed);
        // What the change means beyond the classic messages: a leave or
        // a hover a window asked to hear about, and a raw-input record
        // for a program that registered for the mouse. Those are queued
        // and come out of the next poll.
        input::pointer_changed(was, now);
        if now & HERE == 0 {
            return false;
        }
        let (x, y) = ((now & 0xFFFF) as i32, ((now >> 16) & 0xFFFF) as i32);
        let down = now >> 32 & 1 != 0;
        let was_down = was & HERE != 0 && was >> 32 & 1 != 0;
        let moved = was & HERE == 0 || (was & 0xFFFF_FFFF) != (now & 0xFFFF_FFFF);

        let message = if down && !was_down {
            WM_LBUTTONDOWN
        } else if !down && was_down {
            WM_LBUTTONUP
        } else if moved {
            WM_MOUSEMOVE
        } else {
            return false;
        };
        // A low-level mouse hook sees it first, and may stop it.
        if hooks::mouse(message, x, y) {
            return false;
        }
        // A program that registered the mouse with RIDEV_NOLEGACY hears
        // it only as raw input, which `pointer_changed` has queued.
        if input::mouse_without_legacy() {
            return false;
        }
        (*msg).message = message;
        (*msg).wparam = if down { 1 } else { 0 };
        // The position goes where Windows puts it: y in the high half
        // of lparam, x in the low.
        (*msg).lparam = ((y << 16) | (x & 0xFFFF)) as isize;
        (*msg).x = x;
        (*msg).y = y;
        (*msg).window = input_window((now >> 48) & 0xFF);
        true
    }
}

/// Turns a key message into a character message. There is no separate
/// key-down message here - the kernel reports characters, not scan codes
/// - so the translation has already happened and this has nothing to do.
#[unsafe(no_mangle)]
pub extern "win64" fn TranslateMessage(_msg: *const Msg) -> i32 { 0 }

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

/// The window this process last activated by showing it, or none. The
/// same window input goes to when the kernel does not name one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetActiveWindow() -> Handle {
    let active = ACTIVE.load(Ordering::Relaxed);
    if active != 0 { wm::handle_of(active - 1) } else { core::ptr::null_mut() }
}

/// The extra value a device driver or `SendInput` attached to the last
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
