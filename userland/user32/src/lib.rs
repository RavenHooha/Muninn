//! `user32.dll`: windows, and now there are some.
//!
//! A real window system, in the smallest form that deserves the name. A
//! program registers a class, creates a window, is handed a buffer of
//! its own, draws into it, and asks for it to be shown. The kernel owns
//! where the window is and puts the buffer on the screen; the program
//! owns what is in it.
//!
//! What is here: `RegisterClass`, `CreateWindowEx`, `ShowWindow`,
//! `UpdateWindow`, `GetClientRect`, `BeginPaint`/`EndPaint`,
//! `GetDC`/`ReleaseDC`, a message loop that delivers typed characters
//! and paint requests, `DispatchMessage` calling the class's own window
//! procedure, and `PostQuitMessage`.
//!
//! Sizing and showing follow Windows' order of messages (`set_window_pos`
//! below); the mouse is the pointer the kernel reports (input.rs); the
//! low-level hooks are hooks.rs's. What is not, said plainly rather than
//! discovered: no frame or title bar of a window's own (the desktop draws
//! the pane around it), no position a program can set - the desktop
//! places panes - no overlap management, and no child windows or
//! controls outside a dialog. A program that needs a button has to draw
//! one.
//!
//! The device context a program is handed is not a drawing interface:
//! it is the address of the window's own pixels, four bytes each in
//! blue-green-red order. `gdi32` is where drawing *into* that belongs,
//! and a program that writes the pixels itself - which is what a game or
//! any software renderer does - needs nothing else.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

mod dialog;
mod display;
mod dpi;
mod extras;
mod game;
mod hooks;
mod input;
mod keyboard;
mod resource;

/// The compiler emits calls to these when a structure is copied or
/// cleared, and there is no C runtime here to provide them. Dialogs
/// brought the first ones: a control carries its text as an array, so
/// moving one is a `memcpy` whether or not anybody wrote the word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize)
    -> *mut u8
{
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(src.add(i).read_volatile());
            i += 1;
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize)
    -> *mut u8
{
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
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

// How `user32` reaches the kernel. Not Windows functions - see the
// shim, which is the only path from a library here to a system call.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64;
    pub(crate) fn muninn_key() -> u64;
    fn muninn_mouse() -> u64;
    fn SwitchToThread() -> i32;
    fn muninn_log(text: *const u8, len: u64);
    fn muninn_net_event(out: *mut u64) -> u64;
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(
        file: Handle, buf: *const u8, len: u32, wrote: *mut u32,
        overlapped: *mut core::ffi::c_void,
    ) -> i32;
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
/// has measured it - and the smallest pane the desktop lets the user drag
/// a window to. Every monitor, metric and mode answer in this library is
/// made from this one question, so none can disagree with another or
/// with the glass. Zeros when there is no screen at all.
#[derive(Clone, Copy)]
pub(crate) struct Screen {
    pub w: i32,
    pub h: i32,
    pub millihertz: u32,
    pub min_w: i32,
    pub min_h: i32,
}

/// The kernel's "what is the display" (SYS_WINDOW 7).
const DISPLAY: u64 = 7;

pub(crate) fn screen() -> Screen {
    let mut v = [0u32; 5];
    if unsafe { muninn_window(DISPLAY, v.as_mut_ptr() as u64, 0, 0) } == REFUSED {
        return Screen { w: 0, h: 0, millihertz: 0, min_w: 0, min_h: 0 };
    }
    Screen { w: v[0] as i32, h: v[1] as i32, millihertz: v[2], min_w: v[3] as i32, min_h: v[4] as i32 }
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

/// Calls a window's procedure now, as SendMessage does: the window is
/// this process's and its procedure runs on the calling thread.
pub(crate) unsafe fn send_to(i: usize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        let proc_ = (&raw const WINDOW_PROCS as *const usize).add(i).read();
        if proc_ == 0 {
            return DefWindowProcA((WINDOW_MARK | i) as Handle, message, wparam, lparam);
        }
        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize = core::mem::transmute(proc_);
        f((WINDOW_MARK | i) as Handle, message, wparam, lparam)
    }
}

/// Whether each window has been put on the glass by the kernel - what a
/// SHOW last told it - so that showing a shown window, or hiding a
/// hidden one, asks the kernel nothing. Windows does nothing visible for
/// either, and Unity shows its window more than once.
static mut WINDOW_SHOWN: [bool; MAX_WINDOWS] = [false; MAX_WINDOWS];

/// Whether each window has been told its size at least once: Windows
/// sends the first WM_SIZE and WM_MOVE when a window is first shown,
/// sized or not.
static mut WINDOW_SIZED: [bool; MAX_WINDOWS] = [false; MAX_WINDOWS];

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;

/// Puts a window on the glass or takes it off, telling the kernel only
/// when that changes, and keeps WS_VISIBLE in its style in step - the
/// style bit is what IsWindowVisible and GetWindowLong report.
unsafe fn set_shown(i: usize, show: bool) -> bool {
    unsafe {
        let style = extras::GetWindowLongPtrA((WINDOW_MARK | i) as Handle, -16) as u32;
        let style = if show { style | WS_VISIBLE } else { style & !WS_VISIBLE };
        extras::set_style_word(i, style);
        let was = (&raw const WINDOW_SHOWN as *const bool).add(i).read();
        if was == show {
            return false;
        }
        (&raw mut WINDOW_SHOWN as *mut bool).add(i).write(show);
        muninn_window(SHOW, i as u64, show as u64, 0);
        if show {
            muninn_window(PRESENT, i as u64, 0, 0);
        }
        true
    }
}

/// `SetWindowPos` for a top-level window, in the order Windows does it:
///
/// 1. WM_WINDOWPOSCHANGING with the request, which the procedure may
///    change (unless SWP_NOSENDCHANGING). DefWindowProc's part is to hold
///    the size within WM_GETMINMAXINFO's track sizes.
/// 2. The change: the kernel makes the window the new size, and shows or
///    hides it for SWP_SHOWWINDOW and SWP_HIDEWINDOW.
/// 3. WM_WINDOWPOSCHANGED with what happened. DefWindowProc turns that
///    into WM_SIZE when the client area changed size, and WM_MOVE when
///    it moved - so a program that answers WM_WINDOWPOSCHANGED itself
///    without passing it on hears no WM_SIZE, as on Windows.
///
/// A window here has no frame, so the window and its client area are the
/// same rectangle (AdjustWindowRectEx says so too). Where the window is
/// on the screen belongs to the desktop, which places and moves its
/// pane: a program's window is at the origin of its own coordinates, so a
/// requested position is offered to the procedure and then not taken,
/// and the change reports no move. Nothing happens to the size a window
/// already has - which is what ends the loop when a program answers
/// WM_SIZE by asking for the size it was just given.
pub(crate) unsafe fn set_window_pos(i: usize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> bool {
    unsafe {
        let window = (WINDOW_MARK | i) as Handle;
        let mut size = [0u32; 2];
        if muninn_window(LOCATE, i as u64, size.as_mut_ptr() as u64, 0) == REFUSED {
            return false;
        }
        let mut pos = WindowPos {
            window, after: core::ptr::null_mut(),
            x: if flags & SWP_NOMOVE != 0 { 0 } else { x },
            y: if flags & SWP_NOMOVE != 0 { 0 } else { y },
            cx: if flags & SWP_NOSIZE != 0 { size[0] as i32 } else { w },
            cy: if flags & SWP_NOSIZE != 0 { size[1] as i32 } else { h },
            flags: flags & 0x7FF,
        };
        if flags & SWP_NOSENDCHANGING == 0 {
            send_to(i, WM_WINDOWPOSCHANGING, 0, &raw mut pos as isize);
        }
        let mut changed = SWP_NOMOVE | SWP_NOCLIENTMOVE | (pos.flags & (SWP_NOZORDER | SWP_NOACTIVATE));
        if pos.flags & SWP_NOSIZE == 0
            && (pos.cx != size[0] as i32 || pos.cy != size[1] as i32)
        {
            if pos.cx <= 0 || pos.cy <= 0 || pos.cx > 4095 || pos.cy > 4095
                || muninn_window(RESIZE, i as u64,
                                 (pos.cx as u64 & 0xFFFF) | ((pos.cy as u64 & 0xFFFF) << 16), 0) == REFUSED
            {
                fail(ERROR_INVALID_PARAMETER);
                return false;
            }
            // Said, because a window that changes size changes a
            // swapchain's: M&M asked for 1280x720 and presented at
            // 2560x1440 with nothing in the log saying who resized it.
            say(&[b"window ", b" resized to ", b"x", b" (was ", b"x", b")"],
                &[i as i64, pos.cx as i64, pos.cy as i64, size[0] as i64, size[1] as i64, i64::MIN]);
            (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(true);
        } else {
            changed |= SWP_NOSIZE | SWP_NOCLIENTSIZE;
        }
        if pos.flags & SWP_SHOWWINDOW != 0 && set_shown(i, true) {
            changed |= SWP_SHOWWINDOW;
            set_active(i);
        } else if pos.flags & SWP_HIDEWINDOW != 0 && set_shown(i, false) {
            changed |= SWP_HIDEWINDOW;
            clear_active(i);
        }
        let sized = (&raw const WINDOW_SIZED as *const bool).add(i).read();
        if !sized && (&raw const WINDOW_SHOWN as *const bool).add(i).read() {
            // The first time a shown window is told where it is.
            changed &= !(SWP_NOCLIENTSIZE | SWP_NOCLIENTMOVE);
            changed |= SWP_STATECHANGED;
            (&raw mut WINDOW_SIZED as *mut bool).add(i).write(true);
        } else if changed & SWP_NOCLIENTSIZE == 0 {
            (&raw mut WINDOW_SIZED as *mut bool).add(i).write(true);
        }
        muninn_window(LOCATE, i as u64, size.as_mut_ptr() as u64, 0);
        let mut done = WindowPos {
            window, after: core::ptr::null_mut(), x: 0, y: 0,
            cx: size[0] as i32, cy: size[1] as i32, flags: changed,
        };
        send_to(i, WM_WINDOWPOSCHANGED, 0, &raw mut done as isize);
        true
    }
}

/// A top-level window made a new size, as `MoveWindow` and a user's drag
/// of its pane do: `SetWindowPos` with the size alone.
pub(crate) unsafe fn resize_window(i: usize, w: i32, h: i32) -> bool {
    unsafe { set_window_pos(i, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }
}

/// `MINMAXINFO`'s defaults, as DefWindowProc fills it before sending
/// WM_GETMINMAXINFO: the maximized size and place (the whole screen - a
/// window here has no frame to hang off its edges), and the smallest and
/// largest sizes a window may be dragged to - the desktop's smallest pane
/// and the screen. Five POINTs: reserved, max size, max position, min
/// track, max track.
pub(crate) fn min_max_defaults() -> [i32; 10] {
    let s = screen();
    [0, 0, s.w, s.h, 0, 0, s.min_w, s.min_h, s.w, s.h]
}

/// The desktop window: the value Windows has always given it, and a
/// rectangle the size of the screen.
pub(crate) const DESKTOP: Handle = 0x0001_0010 as Handle;
/// Hidden for good and its surface given back, for a window that will
/// not be shown again.
pub(crate) const RELEASE: u64 = 5;
pub(crate) const REFUSED: u64 = u64::MAX;

/// A window handle is the kernel's small number with a mark, so that
/// passing one to something expecting another kind of handle fails
/// rather than finding the wrong object.
pub(crate) const WINDOW_MARK: usize = 0x1300_0000;

// ---- window classes --------------------------------------------------
//
// A class is mostly a window procedure, which is the one part a program
// cannot do without: `DispatchMessage` has to know what to call. The
// rest of `WNDCLASS` - the cursor, the icon, the background brush - has
// nothing here to act on and is ignored.

/// How many classes a process may have registered at once. Eight was
/// enough for the first programs; a game engine registers several of its
/// own beside the ones its libraries register, and a class that did not
/// fit is now a window that cannot be made (see `CreateWindowExA`).
const MAX_CLASSES: usize = 32;
static mut CLASS_NAMES: [[u8; 32]; MAX_CLASSES] = [[0; 32]; MAX_CLASSES];
static mut CLASS_PROCS: [usize; MAX_CLASSES] = [0; MAX_CLASSES];
static CLASS_COUNT: AtomicUsize = AtomicUsize::new(0);

/// `WNDCLASSA`, in the layout a program compiles against. Only two
/// fields are read; the rest are here so the offsets are right.
#[repr(C)]
pub struct WndClassA {
    pub style: u32,
    pub proc_: usize,
    pub extra_class: i32,
    pub extra_window: i32,
    pub instance: Handle,
    pub icon: Handle,
    pub cursor: Handle,
    pub background: Handle,
    pub menu_name: *const u8,
    pub class_name: *const u8,
}

unsafe fn remember_class(name: *const u8, proc_: usize) -> u16 {
    unsafe {
        if proc_ == 0 {
            return 0;
        }
        // A place a class was unregistered from is used again before the
        // table grows, so a program that registers and unregisters the
        // same class over and over does not run out.
        let count = CLASS_COUNT.load(Ordering::Relaxed);
        let mut at = count;
        for i in 0..count {
            if (&raw const CLASS_PROCS as *const usize).add(i).read() == 0 {
                at = i;
                break;
            }
        }
        if at >= MAX_CLASSES {
            return 0;
        }
        let names = &raw mut CLASS_NAMES as *mut [u8; 32];
        let slot = names.add(at) as *mut u8;
        let mut i = 0usize;
        while i < 31 && !name.is_null() && *name.add(i) != 0 {
            slot.add(i).write(*name.add(i));
            i += 1;
        }
        slot.add(i).write(0);
        (&raw mut CLASS_PROCS as *mut usize).add(at).write(proc_);
        if at == count {
            CLASS_COUNT.store(count + 1, Ordering::Relaxed);
        }
        // A class atom is any non-zero number that identifies the class.
        (at + 1) as u16
    }
}

/// Where a registered class is kept, by name or by atom. None for a
/// class nobody registered, or one that has been unregistered.
unsafe fn class_slot(name: *const u8) -> Option<usize> {
    unsafe {
        // A class may be named by its atom rather than its string: the
        // value `RegisterClass` returned, passed as a pointer with
        // nothing but a small number in it. Both forms are in use and a
        // program picks whichever it kept.
        let as_atom = name as usize;
        if as_atom <= 0xFFFF {
            if as_atom == 0 || as_atom > MAX_CLASSES {
                return None;
            }
            let proc_ = (&raw const CLASS_PROCS as *const usize).add(as_atom - 1).read();
            return if proc_ != 0 { Some(as_atom - 1) } else { None };
        }
        let names = &raw const CLASS_NAMES as *const [u8; 32];
        for i in 0..CLASS_COUNT.load(Ordering::Relaxed) {
            if (&raw const CLASS_PROCS as *const usize).add(i).read() == 0 {
                continue;
            }
            // Compared without regard to case, as Windows compares
            // class names.
            let stored = names.add(i) as *const u8;
            let mut k = 0usize;
            loop {
                let a = *stored.add(k);
                let b = *name.add(k);
                if a == 0 {
                    // The table keeps 31 characters; a longer name is
                    // the class whose first 31 they are.
                    if b == 0 || k == 31 {
                        return Some(i);
                    }
                    break;
                }
                if !a.eq_ignore_ascii_case(&b) {
                    break;
                }
                k += 1;
            }
        }
        None
    }
}

/// The classes Windows registers for every process before it runs, and
/// the common controls `comctl32` registers (which here are the dialog
/// manager's, there before any program runs - see `comctl32`), by name,
/// compared without regard to case as class names are. A window of one
/// of these is made even though nothing here registered it: the
/// controls of a dialog are drawn by the dialog manager, and a top-level
/// window of such a class gets no procedure of its own, as before.
unsafe fn system_class(name: *const u8) -> bool {
    const SYSTEM: [&[u8]; 33] = [
        b"BUTTON", b"COMBOBOX", b"EDIT", b"LISTBOX", b"MDICLIENT",
        b"SCROLLBAR", b"STATIC", b"COMBOLBOX", b"DDEMLEVENT", b"MESSAGE",
        b"#32768", b"#32769", b"#32770", b"#32772",
        b"TOOLBARWINDOW32", b"REBARWINDOW32", b"TOOLTIPS_CLASS32",
        b"MSCTLS_STATUSBAR32", b"MSCTLS_TRACKBAR32", b"MSCTLS_UPDOWN32",
        b"MSCTLS_PROGRESS32", b"MSCTLS_HOTKEY32", b"SYSHEADER32",
        b"SYSLISTVIEW32", b"SYSTREEVIEW32", b"COMBOBOXEX32",
        b"SYSTABCONTROL32", b"SYSANIMATE32", b"SYSMONTHCAL32",
        b"SYSDATETIMEPICK32", b"SYSIPADDRESS32", b"SYSPAGER", b"SYSLINK",
    ];
    unsafe {
        let as_atom = name as usize;
        if as_atom <= 0xFFFF {
            // An atom no `RegisterClass` here handed out is one of the
            // system's own (the dialog class is 0x8002, for one).
            return as_atom > MAX_CLASSES;
        }
        'names: for want in SYSTEM {
            for (i, &w) in want.iter().enumerate() {
                if (*name.add(i)).to_ascii_uppercase() != w {
                    continue 'names;
                }
            }
            if *name.add(want.len()) == 0 {
                return true;
            }
        }
        false
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassA(class: *const WndClassA) -> u16 {
    unsafe {
        if class.is_null() {
            return 0;
        }
        remember_class((*class).class_name, (*class).proc_)
    }
}

/// `RegisterClassExA`. The extended structure begins with its own size
/// and then holds the same fields in the same order. On x64 the size
/// fills what was padding between `style` and the eight-byte-aligned
/// procedure, so everything from the procedure on sits where it sits in
/// `WNDCLASSA`:
///
///     cbSize 0, style 4, lpfnWndProc 8, cbClsExtra 16, cbWndExtra 20,
///     hInstance 24, hIcon 32, hCursor 40, hbrBackground 48,
///     lpszMenuName 56, lpszClassName 64, hIconSm 72 - 80 bytes.
///
/// The name was read from 56 once, which is the menu name: a class
/// registered this way went in under its menu's name (usually none) and
/// `CreateWindowEx` by class name then found no procedure for it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassExA(class: *const c_void) -> u16 {
    unsafe {
        if class.is_null() {
            return 0;
        }
        let (proc_, name) = class_ex_fields(class);
        remember_class(name, proc_)
    }
}

/// The two fields of a `WNDCLASSEX` this system keeps: the procedure and
/// the class name, the latter as a pointer of whichever width (or an
/// atom).
unsafe fn class_ex_fields(class: *const c_void) -> (usize, *const u8) {
    unsafe {
        let base = class as *const u8;
        let proc_ = (base.add(8) as *const usize).read_unaligned();
        let name = (base.add(64) as *const *const u8).read_unaligned();
        (proc_, name)
    }
}

/// `RegisterClassExW`, the registration DXVK makes for its own hidden
/// windows: the extended structure's two fields put into a `WNDCLASSA`
/// shape and handed to `RegisterClassW`, which narrows the name the way
/// `CreateWindowExW` narrows the one it looks up - so the two agree.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassExW(class: *const c_void) -> u16 {
    unsafe {
        if class.is_null() {
            return 0;
        }
        let (proc_, name) = class_ex_fields(class);
        let shaped = WndClassA {
            style: 0,
            proc_,
            extra_class: 0,
            extra_window: 0,
            instance: core::ptr::null_mut(),
            icon: core::ptr::null_mut(),
            cursor: core::ptr::null_mut(),
            background: core::ptr::null_mut(),
            menu_name: core::ptr::null(),
            class_name: name,
        };
        RegisterClassW(&shaped)
    }
}

/// Takes a class out of the table, after which a window of it cannot be
/// made. Refused, as on Windows, while a window of the class still
/// exists, and for a class that is not registered. The instance is not
/// compared: this table has one namespace per process, which is what a
/// program that registers a class under its own module sees anyway.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterClassA(name: *const u8, _instance: Handle) -> i32 {
    unsafe {
        if name.is_null() {
            fail(ERROR_CLASS_DOES_NOT_EXIST);
            return 0;
        }
        let Some(slot) = class_slot(name) else {
            fail(ERROR_CLASS_DOES_NOT_EXIST);
            return 0;
        };
        for i in 0..MAX_WINDOWS {
            if (&raw const WINDOW_CLASS as *const usize).add(i).read() == slot + 1 {
                fail(ERROR_CLASS_HAS_WINDOWS);
                return 0;
            }
        }
        (&raw mut CLASS_PROCS as *mut usize).add(slot).write(0);
        (&raw mut CLASS_NAMES as *mut [u8; 32]).add(slot).write([0; 32]);
        1
    }
}

/// The wide form, narrowed the way `RegisterClassW` narrows the name it
/// keeps, so the two find the same class.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterClassW(name: *const u16, instance: Handle) -> i32 {
    unsafe {
        if (name as usize) <= 0xFFFF {
            return UnregisterClassA(name as *const u8, instance);
        }
        let narrow = narrow_name(name);
        UnregisterClassA(narrow.as_ptr(), instance)
    }
}

/// A class name in UTF-16 as the table keeps it: ASCII, at most 31
/// characters, anything else a question mark.
pub(crate) unsafe fn narrow_name(wide: *const u16) -> [u8; 32] {
    unsafe {
        let mut narrow = [0u8; 32];
        let mut n = 0;
        while n < 31 {
            let c = wide.add(n).read_unaligned();
            if c == 0 {
                break;
            }
            narrow[n] = if c < 0x80 { c as u8 } else { b'?' };
            n += 1;
        }
        narrow
    }
}

// ---- windows ---------------------------------------------------------

pub(crate) const MAX_WINDOWS: usize = 8;
pub(crate) static mut WINDOW_PROCS: [usize; MAX_WINDOWS] = [0; MAX_WINDOWS];

/// Which class each window was made from, as its place in the class
/// table plus one (zero for a system class or no window), so a class
/// with windows still made from it is not unregistered under them.
static mut WINDOW_CLASS: [usize; MAX_WINDOWS] = [0; MAX_WINDOWS];

/// Whether each window has been asked to paint and has not yet. Set when
/// the window appears and by `InvalidateRect`; cleared by `EndPaint`.
pub(crate) static mut WINDOW_DIRTY: [bool; MAX_WINDOWS] = [false; MAX_WINDOWS];

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowExA(
    _extended: u32,
    class_name: *const u8,
    _window_name: *const u8,
    _style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    _parent: Handle,
    _menu: Handle,
    _instance: Handle,
    _param: *mut c_void,
) -> Handle {
    unsafe {
        // A child of a dialog is one of its controls, not a window of
        // its own. (WS_CHILD is 0x40000000; the menu argument is the
        // control's id for a child.)
        if _style & 0x4000_0000 != 0 && !_parent.is_null() {
            let control = dialog::create_control(
                _parent, class_name, _window_name, _style, x, y, width, height,
                _menu as usize as u16);
            if !control.is_null() {
                return control;
            }
        }
        say(&[b"window of class ", cstr(class_name), b" ", b"x"],
            &[i64::MIN, i64::MIN, width as i64, height as i64]);
        // The class has to exist, as on Windows: a name nobody
        // registered - or one unregistered since - makes no window. The
        // system's own classes are made without a registration here.
        let slot = if class_name.is_null() { None } else { class_slot(class_name) };
        if slot.is_none() && (class_name.is_null() || !system_class(class_name)) {
            fail(ERROR_CANNOT_FIND_WND_CLASS);
            return core::ptr::null_mut();
        }
        // `CW_USEDEFAULT` is 0x80000000, which as a signed integer is
        // the most negative one there is - and it means "you decide".
        // Written as a cast rather than a negated literal, because the
        // literal does not fit in the type and the arithmetic to get
        // there is a thing to read twice.
        //
        // What is decided: something modest and on-screen, since there
        // is no window manager to decide better.
        const USE_DEFAULT: i32 = 0x8000_0000u32 as i32;
        let x = if x == USE_DEFAULT || x < 0 { 32 } else { x };
        let y = if y == USE_DEFAULT || y < 0 { 32 } else { y };
        let width = if width == USE_DEFAULT || width <= 0 { 640 } else { width };
        let height = if height == USE_DEFAULT || height <= 0 { 400 } else { height };
        if width > 0xFFFF || height > 0xFFFF {
            return core::ptr::null_mut();
        }

        let handle = muninn_window(
            MAKE,
            x as u64,
            y as u64,
            (width as u64 & 0xFFFF) | ((height as u64 & 0xFFFF) << 16),
        );
        if handle == REFUSED || handle as usize >= MAX_WINDOWS {
            return core::ptr::null_mut();
        }

        // The class's procedure, kept per window: `DispatchMessage` is
        // given a message with a window in it and has to find the right
        // one, and two windows of different classes have different
        // procedures.
        let found = match slot {
            Some(i) => (&raw const CLASS_PROCS as *const usize).add(i).read(),
            None => 0,
        };
        (&raw mut WINDOW_PROCS as *mut usize)
            .add(handle as usize)
            .write(found);
        (&raw mut WINDOW_CLASS as *mut usize)
            .add(handle as usize)
            .write(slot.map_or(0, |i| i + 1));
        (&raw mut WINDOW_DIRTY as *mut bool)
            .add(handle as usize)
            .write(true);
        // Made hidden, whatever the style asks: WS_VISIBLE is the state
        // ShowWindow sets below, not a wish kept in the style.
        extras::window_words_made(handle as usize, _style & !WS_VISIBLE, _extended,
                                  _menu as usize, _instance as usize);
        (&raw mut WINDOW_SHOWN as *mut bool).add(handle as usize).write(false);
        (&raw mut WINDOW_SIZED as *mut bool).add(handle as usize).write(false);
        let window = (WINDOW_MARK | handle as usize) as Handle;
        // WS_VISIBLE: shown at once, as on Windows - a program that
        // creates its window visible never calls ShowWindow, and a
        // window never shown has no surface for a swapchain to draw on.
        // (Direct3D programs do exactly this; DXVK found the window had
        // no surface and reported every frame occluded.)
        // A child that reached here (one whose parent is not a dialog
        // this library manages) is not shown and activated as if it were
        // a top-level window: that would take the keyboard from its parent.
        if _style & WS_VISIBLE != 0 && _style & WS_CHILD == 0 {
            ShowWindow(window, 1);
        }
        window
    }
}

/// The wide class registration, over the narrow one: a class name
/// outside the first hundred and twenty-eight characters is not one
/// this system can match anyway.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassW(class: *const WndClassA) -> u16 {
    unsafe {
        if class.is_null() {
            return 0;
        }
        // The same structure, with the name in UTF-16. Narrowed here,
        // because the class table is narrow and CreateWindowExW
        // narrows the name it looks up the same way. An atom - a small
        // number where the pointer would be - passes through as it is.
        let mut copy = class.read();
        let narrow;
        if (copy.class_name as usize) > 0xFFFF {
            narrow = narrow_name(copy.class_name as *const u16);
            copy.class_name = narrow.as_ptr();
        }
        RegisterClassA(&copy)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateWindowExW(
    extended: u32, class_name: *const u16, _window_name: *const u16, style: u32,
    x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle,
    instance: Handle, param: *mut c_void,
) -> Handle {
    unsafe {
        // Narrowed a character at a time, which is enough for a class
        // name - those are ASCII in every program that has one. Anything
        // that fits in sixteen bits is an atom, not a pointer: the
        // system's own atoms are larger than any handed out here, and
        // one of those was read as a string once.
        let narrow;
        let name = if (class_name as usize) <= 0xFFFF {
            class_name as *const u8
        } else {
            narrow = narrow_name(class_name);
            narrow.as_ptr()
        };
        CreateWindowExA(extended, name, core::ptr::null(), style, x, y, width,
                        height, parent, menu, instance, param)
    }
}

/// The first window a program made, for the calls that ask which one
/// is in front when there is no such idea here.
pub(crate) fn first_window() -> Handle {
    unsafe {
        for i in 0..MAX_WINDOWS {
            if (&raw const WINDOW_PROCS as *const usize).add(i).read() != 0 {
                return (WINDOW_MARK | i) as Handle;
            }
        }
    }
    core::ptr::null_mut()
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

/// A NUL-terminated byte string, for `say`; an atom shows as one.
pub(crate) unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    unsafe {
        if p.is_null() || (p as usize) <= 0xFFFF {
            return b"(atom)";
        }
        let mut n = 0;
        while n < 64 && p.add(n).read() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}

pub(crate) fn pointer_now() -> u64 {
    unsafe { muninn_mouse() }
}

pub(crate) fn window_index(window: Handle) -> Option<usize> {
    let h = window as usize;
    if h & 0xFF00_0000 != WINDOW_MARK {
        return None;
    }
    let i = h & 0xFF;
    if i < MAX_WINDOWS { Some(i) } else { None }
}

/// Shows or hides a window, and answers whether it was visible before -
/// nonzero if it was, zero if it was hidden - as Windows does.
///
/// Every showing command is the same showing here: there is no
/// minimised or maximised state, so SW_MINIMIZE and SW_MAXIMIZE show
/// the window at its size like SW_SHOWNORMAL. A window that changes
/// state hears WM_SHOWWINDOW first and then, through `SetWindowPos`,
/// WM_WINDOWPOSCHANGING and WM_WINDOWPOSCHANGED - which a window shown
/// for the first time turns into its first WM_SIZE and WM_MOVE. Showing
/// a shown window (or hiding a hidden one) sends nothing and asks the
/// kernel nothing.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ShowWindow(window: Handle, how: i32) -> i32 {
    unsafe {
        if dialog::show_control(window, how != 0) {
            return 1;
        }
        let Some(i) = window_index(window) else { return 0 };
        if dialog::dialog_of_window(window).is_some() {
            // A dialog's window is the dialog manager's; it is shown and
            // hidden as before.
            if how != 0 { set_active(i) } else { clear_active(i) }
            muninn_window(SHOW, i as u64, (how != 0) as u64, 0);
            muninn_window(PRESENT, i as u64, 0, 0);
            return 1;
        }
        let was = (extras::GetWindowLongPtrA(window, -16) as u32 & WS_VISIBLE != 0) as i32;
        let show = how != 0;
        let shown = (&raw const WINDOW_SHOWN as *const bool).add(i).read();
        if show == shown && (was != 0) == show {
            return was;
        }
        send_to(i, WM_SHOWWINDOW, show as usize, 0);
        let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER
            | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW }
            | if how == 4 || how == 8 || how == 7 { SWP_NOACTIVATE } else { 0 };
        set_window_pos(i, 0, 0, 0, 0, flags);
        if show && flags & SWP_NOACTIVATE == 0 { set_active(i) }
        was
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UpdateWindow(window: Handle) -> i32 {
    unsafe {
        let Some(i) = window_index(window) else { return 0 };
        muninn_window(PRESENT, i as u64, 0, 0);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DestroyWindow(window: Handle) -> i32 {
    // A dialog's window is the dialog manager's to take down, and it
    // does: the controls go, their items go back, and the kernel lets
    // the surface go.
    if unsafe { dialog::destroy_window(window) } {
        return 1;
    }
    if unsafe { dialog::destroy_control(window) } {
        return 1;
    }
    // Any other window hears WM_DESTROY - where a main window posts its
    // quit message - and then leaves the screen and gives its surface
    // back. Its buffer stays mapped until the process goes, because the
    // program may still hold a pointer into it.
    unsafe {
        let Some(i) = window_index(window) else { return 0 };
        let proc_ = (&raw const WINDOW_PROCS as *const usize).add(i).read();
        say(&[b"window ", b" destroyed"], &[i as i64]);
        (&raw mut WINDOW_PROCS as *mut usize).add(i).write(0);
        (&raw mut WINDOW_CLASS as *mut usize).add(i).write(0);
        (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(false);
        (&raw mut WINDOW_SHOWN as *mut bool).add(i).write(false);
        (&raw mut WINDOW_SIZED as *mut bool).add(i).write(false);
        clear_active(i);
        input::window_gone(window);
        if proc_ != 0 {
            let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
                core::mem::transmute(proc_);
            f(window, WM_DESTROY, 0, 0);
        }
        muninn_window(RELEASE, i as u64, 0, 0);
    }
    1
}

/// Whether a window is visible: WS_VISIBLE in its style, which
/// `ShowWindow`, `SetWindowPos` and a style a program sets itself all
/// change. A dialog's window is shown by the dialog manager for as long
/// as the dialog runs.
#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowVisible(window: Handle) -> i32 {
    let Some(_) = window_index(window) else { return 0 };
    if dialog::dialog_of_window(window).is_some() {
        return 1;
    }
    (extras::GetWindowLongPtrA(window, -16) as u32 & WS_VISIBLE != 0) as i32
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
        let Some(i) = window_index(window) else { return 0 };
        if into.is_null() {
            return 0;
        }
        let mut size = [0u32; 2];
        if muninn_window(LOCATE, i as u64, size.as_mut_ptr() as u64, 0) == REFUSED {
            return 0;
        }
        (*into).left = 0;
        (*into).top = 0;
        (*into).right = size[0] as i32;
        (*into).bottom = size[1] as i32;
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowRect(window: Handle, into: *mut Rect) -> i32 {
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
    if let Some((x, y, w, h)) = dialog::control_rect(window) {
        if into.is_null() { return 0; }
        unsafe {
            (*into).left = x;
            (*into).top = y;
            (*into).right = x + w;
            (*into).bottom = y + h;
        }
        return 1;
    }
    unsafe { GetClientRect(window, into) }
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
        let Some(i) = window_index(window) else {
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
        if let Some(i) = window_index(window) {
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
        let Some(i) = window_index(window) else { return 0 };
        (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(false);
        muninn_window(PRESENT, i as u64, 0, 0);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InvalidateRect(
    window: Handle, _rect: *const Rect, _erase: i32,
) -> i32 {
    unsafe {
        let Some(i) = window_index(window) else { return 0 };
        (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(true);
        1
    }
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
const WM_QUIT: u32 = 0x0012;

static QUITTING: AtomicBool = AtomicBool::new(false);
static QUIT_CODE: AtomicU32 = AtomicU32::new(0);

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
const WM_DESTROY: u32 = 0x0002;
/// The kernel's code for "the user asked this window to close", past
/// the end of Unicode. Must match CLOSE_CODE in kernel/src/window.rs.
pub(crate) const CLOSE_CODE: u32 = 0x11_0000;

/// The window input goes to when the kernel does not say - on the bare
/// console, where there are no panes and no focus to follow: the one
/// most recently shown. Its index plus one; zero for none.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_active(i: usize) {
    ACTIVE.store(i + 1, Ordering::Relaxed);
}

pub(crate) fn clear_active(i: usize) {
    let _ = ACTIVE.compare_exchange(i + 1, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Which window a key or click is for: the one the kernel named (its
/// handle plus one), or the active one, or the first with a procedure.
pub(crate) fn input_window(named: u64) -> Handle {
    let named = named as usize;
    if named != 0 && named - 1 < MAX_WINDOWS {
        return (WINDOW_MARK | (named - 1)) as Handle;
    }
    let active = ACTIVE.load(Ordering::Relaxed);
    if active != 0 && active - 1 < MAX_WINDOWS {
        return (WINDOW_MARK | (active - 1)) as Handle;
    }
    for i in 0..MAX_WINDOWS {
        if unsafe { (&raw const WINDOW_PROCS as *const usize).add(i).read() } != 0 {
            return (WINDOW_MARK | i) as Handle;
        }
    }
    core::ptr::null_mut()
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

/// The next thing that has happened, or nothing.
///
/// Three kinds, in the order they matter: a quit, a typed character, and
/// a window that needs painting. A paint comes last because it is the
/// one that is always available once a window is dirty - putting it
/// first would starve the others.
/// A message a wait found and set aside for the next call.
static mut PENDING_IS: bool = false;
static mut PENDING: Msg = Msg {
    window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
    time: 0, x: 0, y: 0, private: 0,
};

/// Messages this library made for itself to deliver, in order: raw
/// input, the leave and hover notifications a window asked for, and the
/// character a key's raw records are wrapped around. Small and bounded,
/// because each comes from something the user did and a program that
/// stops reading must not make it grow.
const QUEUE_MAX: usize = 64;
static mut QUEUE: [Msg; QUEUE_MAX] = [Msg {
    window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
    time: 0, x: 0, y: 0, private: 0,
}; QUEUE_MAX];
static QUEUED: AtomicUsize = AtomicUsize::new(0);

/// How many more messages the queue can take.
pub(crate) fn queue_room() -> usize {
    QUEUE_MAX - QUEUED.load(Ordering::Relaxed)
}

/// Adds a message at the back. False when the queue is full.
pub(crate) fn post(window: Handle, message: u32, wparam: usize, lparam: isize) -> bool {
    let n = QUEUED.load(Ordering::Relaxed);
    if n >= QUEUE_MAX {
        return false;
    }
    unsafe {
        (&raw mut QUEUE as *mut Msg).add(n).write(Msg {
            window, message, wparam, lparam,
            time: extras::ticks(), x: 0, y: 0, private: 0,
        });
    }
    QUEUED.store(n + 1, Ordering::Relaxed);
    true
}

/// The first queued message that `want` accepts, taken out of the queue.
pub(crate) fn take_queued_where(want: impl Fn(&Msg) -> bool) -> Option<Msg> {
    let n = QUEUED.load(Ordering::Relaxed);
    unsafe {
        let q = &raw mut QUEUE as *mut Msg;
        for i in 0..n {
            let m = q.add(i).read();
            if want(&m) {
                for k in i..n - 1 {
                    q.add(k).write(q.add(k + 1).read());
                }
                QUEUED.store(n - 1, Ordering::Relaxed);
                return Some(m);
            }
        }
    }
    None
}

/// The first queued message that `want` accepts, left where it is.
pub(crate) fn peek_queued_where(want: impl Fn(&Msg) -> bool) -> Option<Msg> {
    let n = QUEUED.load(Ordering::Relaxed);
    unsafe {
        let q = &raw const QUEUE as *const Msg;
        (0..n).map(|i| q.add(i).read()).find(|m| want(m))
    }
}

unsafe fn take_queued(msg: *mut Msg) -> bool {
    match take_queued_where(|_| true) {
        Some(m) => {
            unsafe { msg.write(m) };
            true
        }
        None => false,
    }
}

/// Keeps a message a wait found for the `PeekMessage`/`GetMessage` that
/// follows, since a wait only looks.
pub(crate) unsafe fn keep_for_peek(msg: Msg) {
    unsafe {
        PENDING_IS = true;
        PENDING = msg;
    }
}

pub(crate) unsafe fn next_message(msg: *mut Msg) -> bool {
    unsafe {
        if PENDING_IS {
            PENDING_IS = false;
            msg.write(PENDING);
            return true;
        }
        core::ptr::write_bytes(msg as *mut u8, 0, core::mem::size_of::<Msg>());

        // Low-level hooks this thread installed that are owed events
        // another thread took in: run now, as this thread retrieves.
        hooks::run_pending();

        // A posted quit is handed out once, as Windows does: retrieving it
        // takes it (a peek that leaves it holds it in PENDING above).
        // While it stayed set, every fetch was WM_QUIT again - D3DTEST's
        // `while (PeekMessage(...))` never ended after its 'q', and spun a
        // core for two minutes until the desktop ended it (2026-12-27).
        if QUITTING.swap(false, Ordering::Relaxed) {
            (*msg).message = WM_QUIT;
            (*msg).wparam = QUIT_CODE.load(Ordering::Relaxed) as usize;
            return true;
        }

        if take_queued(msg) {
            return true;
        }

        let key = muninn_key();
        if key != 0 {
            // Return is a carriage return to a Windows program; the
            // kernel's keyboard says line feed, which is what a console
            // wants. A dialog waiting for Enter waited forever on 10.
            let code = match (key & 0xFFFF_FFFF) as u32 { 10 => 13, c => c };
            (*msg).window = input_window(key >> 32);
            if code & RESIZE_FLAG != 0 && code != CLOSE_CODE {
                let (w, h) = (((code >> 12) & 0xFFF) as i32, (code & 0xFFF) as i32);
                if let Some(i) = window_index((*msg).window) {
                    resize_window(i, w, h);
                }
                (*msg).message = WM_PAINT;
                return true;
            }
            if code == CLOSE_CODE {
                (*msg).message = WM_CLOSE;
                return true;
            }
            // The key's low-level hooks first; one that stops the key
            // going down stops the character.
            if hooks::keyboard(code) {
                return false;
            }
            (*msg).message = WM_CHAR;
            (*msg).wparam = code as usize;
            (*msg).lparam = 1;
            // A program that registered the keyboard for raw input gets
            // the key's records around the character, queued in the
            // order they would have happened.
            let legacy = msg.read();
            if input::keyboard_char(code, legacy) && take_queued(msg) {
                return true;
            }
            msg.write(legacy);
            return true;
        }

        // The pointer before the repaint, for the same reason the key
        // comes before both: a paint is always available once a
        // window is dirty, and putting it first would starve
        // everything else.
        if mouse_message(msg) {
            return true;
        }
        // A pointer change can have queued something without producing a
        // classic message of its own: a leave, or raw input alone.
        if take_queued(msg) {
            return true;
        }

        // A socket the program asked to hear about, through
        // WSAAsyncSelect: the window and message it named.
        let mut event = [0u64; 4];
        if muninn_net_event(event.as_mut_ptr()) != 0 {
            (*msg).window = event[0] as Handle;
            (*msg).message = event[1] as u32;
            (*msg).wparam = event[2] as usize;
            (*msg).lparam = event[3] as isize;
            return true;
        }

        // Dialogs paint themselves; their windows have no procedure to
        // offer WM_PAINT to.
        dialog::repaint_dirty();
        for i in 0..MAX_WINDOWS {
            if (&raw const WINDOW_DIRTY as *const bool).add(i).read() {
                if (&raw const WINDOW_PROCS as *const usize).add(i).read() == 0 {
                    // Nobody to paint it, so nobody to keep asking.
                    (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(false);
                    continue;
                }
                (*msg).message = WM_PAINT;
                (*msg).window = (WINDOW_MARK | i) as Handle;
                return true;
            }
        }

        // A timer that has come due - after the paint, as Windows
        // orders them: a paint is owed only while a window is dirty,
        // and a timer that fires every few milliseconds would otherwise
        // be answered forever ahead of a dialog that has never been
        // drawn. That is what PuTTY's timer window did to its own
        // configuration box.
        if let Some((window, id, proc_)) = extras::due_timer() {
            (*msg).message = WM_TIMER;
            (*msg).window = if window == usize::MAX {
                core::ptr::null_mut()
            } else {
                (WINDOW_MARK | window) as Handle
            };
            (*msg).wparam = id;
            (*msg).lparam = proc_ as isize;
            return true;
        }

        // Nothing to report, so let something else run.
        //
        // A message loop that polls and never yields is normal on
        // Windows, where the scheduler takes the core back whatever the
        // program does. Here it starved the kernel's own thread: a
        // program spinning on `PeekMessage` meant nothing else ran at
        // all, including whatever was going to give it a message. Found
        // by a check that read the screen while such a program was
        // running and never got its core back.
        SwitchToThread();
        false
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekMessageA(
    msg: *mut Msg, _window: Handle, _first: u32, _last: u32, remove: u32,
) -> i32 {
    unsafe {
        if msg.is_null() {
            return 0;
        }
        // PM_REMOVE is 1. A peek that leaves the message is the same
        // work here either way - nothing is queued, the state is asked
        // afresh each time - so the flag changes nothing and is not
        // pretended to.
        // PM_REMOVE is bit 0. Without it the message is looked at and
        // left where it was - PuTTY's main loop asks "is there anything?"
        // this way before it waits, and a look that took the message
        // lost whichever one was next, at random: sometimes a paint,
        // sometimes the network telling it GitHub had answered.
        let got = next_message(msg);
        if got && remove & 1 == 0 {
            PENDING = msg.read();
            PENDING_IS = true;
        }
        got as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PeekMessageW(
    msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32,
) -> i32 {
    unsafe { PeekMessageA(msg, window, first, last, remove) }
}

/// Waits for a message, which is what a program's main loop is built
/// around - and here is a spin, because there is nothing to sleep on.
/// It yields to the kernel between tries, so a program waiting for a key
/// does not hold the core away from the one that will deliver it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMessageA(
    msg: *mut Msg, _window: Handle, _first: u32, _last: u32,
) -> i32 {
    unsafe {
        if msg.is_null() {
            return -1;
        }
        loop {
            if next_message(msg) {
                // Zero means "the program should stop", which is how a
                // message loop ends. Everything else is nonzero.
                return ((*msg).message != WM_QUIT) as i32;
            }
            // `next_message` has already yielded when it found nothing,
            // so this loop is a wait and not a spin.
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMessageW(
    msg: *mut Msg, window: Handle, first: u32, last: u32,
) -> i32 {
    unsafe { GetMessageA(msg, window, first, last) }
}

/// Turns a key message into a character message. There is no separate
/// key-down message here - the kernel reports characters, not scan codes
/// - so the translation has already happened and this has nothing to do.
#[unsafe(no_mangle)]
pub extern "win64" fn TranslateMessage(_msg: *const Msg) -> i32 { 0 }

/// Calls the window's own procedure, which is the whole point of having
/// registered one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DispatchMessageA(msg: *const Msg) -> isize {
    unsafe {
        if msg.is_null() {
            return 0;
        }
        // A timer with a procedure of its own is called from here, as
        // Windows calls it, rather than offered to the window.
        if (*msg).message == WM_TIMER && (*msg).lparam != 0 {
            let f: extern "win64" fn(Handle, u32, usize, u32) =
                core::mem::transmute((*msg).lparam);
            f((*msg).window, WM_TIMER, (*msg).wparam, extras::ticks());
            return 0;
        }
        // A dialog's window has no procedure of the program's: on
        // Windows its own class procedure and its controls take what
        // is sent to it. A program that dispatches to a modeless dialog
        // without asking IsDialogMessage first - PuTTY does, for its
        // host-key prompt - still gets its clicks and keys handled.
        if dialog::dialog_of_window((*msg).window).is_some() {
            dialog::IsDialogMessageA((*msg).window, msg);
            return 0;
        }
        let Some(i) = window_index((*msg).window) else { return 0 };
        let proc_ = (&raw const WINDOW_PROCS as *const usize).add(i).read();
        if proc_ == 0 {
            return 0;
        }
        let f: extern "win64" fn(Handle, u32, usize, isize) -> isize =
            core::mem::transmute(proc_);
        f((*msg).window, (*msg).message, (*msg).wparam, (*msg).lparam)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DispatchMessageW(msg: *const Msg) -> isize {
    unsafe { DispatchMessageA(msg) }
}

/// What a window procedure returns for a message it does not handle.
/// Zero for almost everything, which is what the real one does for the
/// messages this system can produce.
#[unsafe(no_mangle)]
pub extern "win64" fn DefWindowProcA(
    window: Handle, message: u32, _wparam: usize, _lparam: isize,
) -> isize {
    // The size a window is being given is held within the track sizes
    // WM_GETMINMAXINFO settles on, for a window the user could size -
    // an overlapped one, or any with a sizing border - as Windows'
    // default does. The procedure has had its say in WM_GETMINMAXINFO.
    if message == WM_WINDOWPOSCHANGING && _lparam != 0 {
        if let Some(i) = window_index(window) {
            let style = extras::GetWindowLongPtrA(window, -16) as u32;
            let pos = _lparam as *mut WindowPos;
            unsafe {
                // A dialog's window is the size its template gives it.
                if (*pos).flags & SWP_NOSIZE == 0
                    && dialog::dialog_of_window(window).is_none()
                    && (style & WS_THICKFRAME != 0 || style & (WS_POPUP | WS_CHILD) == 0)
                {
                    let mut mm = min_max_defaults();
                    send_to(i, WM_GETMINMAXINFO, 0, mm.as_mut_ptr() as isize);
                    let (lo_w, lo_h, hi_w, hi_h) = (mm[6], mm[7], mm[8], mm[9]);
                    if hi_w >= lo_w && hi_h >= lo_h {
                        (*pos).cx = (*pos).cx.clamp(lo_w, hi_w);
                        (*pos).cy = (*pos).cy.clamp(lo_h, hi_h);
                    }
                }
            }
        }
        return 0;
    }
    // The change made: WM_MOVE if the client area moved, WM_SIZE if it
    // changed size, each with the client area's new place or size - the
    // messages a program usually lays itself out on.
    if message == WM_WINDOWPOSCHANGED && _lparam != 0 {
        if let Some(i) = window_index(window) {
            let pos = unsafe { (_lparam as *const WindowPos).read() };
            if pos.flags & SWP_NOCLIENTMOVE == 0 {
                unsafe { send_to(i, WM_MOVE, 0, 0) };
            }
            if pos.flags & SWP_NOCLIENTSIZE == 0 {
                let lp = ((pos.cy as isize & 0xFFFF) << 16) | (pos.cx as isize & 0xFFFF);
                unsafe { send_to(i, WM_SIZE, 0, lp) };
            }
        }
        return 0;
    }
    // Closing a window that does not handle WM_CLOSE itself destroys
    // it, which is what the default does on Windows.
    if message == WM_CLOSE {
        unsafe { DestroyWindow(window) };
    }
    // A window that does not paint itself is painted by the default,
    // which on Windows means it is no longer owed a paint. Ours left it
    // dirty, so PuTTY's hidden timer window - which hands WM_PAINT
    // straight here - was offered WM_PAINT forever, ahead of every
    // timer, and the terminal, which PuTTY redraws from a timer, stayed
    // black.
    if message == WM_PAINT {
        if let Some(i) = window_index(window) {
            unsafe { (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(false) };
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DefWindowProcW(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    DefWindowProcA(window, message, wparam, lparam)
}

#[unsafe(no_mangle)]
pub extern "win64" fn PostQuitMessage(code: i32) {
    say(&[b"quit posted with code "], &[code as i64]);
    QUIT_CODE.store(code as u32, Ordering::Relaxed);
    QUITTING.store(true, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "win64" fn PostMessageA(
    _window: Handle, message: u32, _wparam: usize, _lparam: isize,
) -> i32 {
    // The only message anything here posts to itself is a quit, and
    // `PostQuitMessage` is the call for that. Another message would need
    // a queue, and a queue that holds one kind of message is worse than
    // none.
    if message == WM_QUIT {
        QUITTING.store(true, Ordering::Relaxed);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageA(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    unsafe {
        // Sending is calling the procedure now rather than queueing,
        // which is exactly what the real one does. A control, or a
        // dialog's own window, has no procedure in the program's
        // sense; the dialog manager answers for them.
        if dialog::control_index(window).is_some()
            || dialog::dialog_of_window(window).is_some()
        {
            return dialog::send(window, message, wparam, lparam);
        }
        let msg = Msg {
            window, message, wparam, lparam, time: 0, x: 0, y: 0, private: 0,
        };
        DispatchMessageA(&msg)
    }
}

/// The wide form. A window procedure here is not marked narrow or wide,
/// so a message to a program's own window goes to it exactly as sent.
/// A control, or a dialog's window, keeps its text narrow, so the
/// messages that carry text are converted on the way: the string a
/// program hands in is narrowed, and the one it asks for is widened
/// into its buffer.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageW(
    window: Handle, message: u32, wparam: usize, lparam: isize,
) -> isize {
    unsafe {
        if dialog::control_index(window).is_some()
            || dialog::dialog_of_window(window).is_some()
        {
            return dialog::send_wide(window, message, wparam, lparam);
        }
        SendMessageA(window, message, wparam, lparam)
    }
}

/// A send that gives up after a time. A window here belongs to this
/// process and its procedure is called on this thread, so a send cannot
/// wait on anyone: it is `SendMessage`, with the result stored where the
/// caller asked. `HWND_BROADCAST` goes to every top-level window, which
/// here means every window this process has. A handle that is not a
/// window fails as Windows fails it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SendMessageTimeoutA(
    window: Handle, message: u32, wparam: usize, lparam: isize,
    _flags: u32, _timeout: u32, result: *mut usize,
) -> isize {
    const HWND_BROADCAST: usize = 0xFFFF;
    unsafe {
        if window as usize == HWND_BROADCAST {
            for i in 0..MAX_WINDOWS {
                if (&raw const WINDOW_PROCS as *const usize).add(i).read() != 0 {
                    SendMessageA((WINDOW_MARK | i) as Handle, message, wparam, lparam);
                }
            }
            if !result.is_null() {
                result.write_unaligned(0);
            }
            return 1;
        }
        if dialog::IsWindow(window) == 0 {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        }
        let answer = SendMessageA(window, message, wparam, lparam);
        if !result.is_null() {
            result.write_unaligned(answer as usize);
        }
        1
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
            for i in 0..MAX_WINDOWS {
                if (&raw const WINDOW_PROCS as *const usize).add(i).read() != 0 {
                    (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(true);
                }
            }
            return 1;
        }
        let Some(i) = window_index(window) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        if !rect.is_null() {
            let mut client = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(window, &mut client);
            let r = &*rect;
            if r.left > 0 || r.top > 0 || r.right < client.right || r.bottom < client.bottom {
                return 1;
            }
        }
        (&raw mut WINDOW_DIRTY as *mut bool).add(i).write(false);
        1
    }
}

/// The window this process last activated by showing it, or none. The
/// same window input goes to when the kernel does not name one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetActiveWindow() -> Handle {
    let active = ACTIVE.load(Ordering::Relaxed);
    if active != 0 && active - 1 < MAX_WINDOWS {
        (WINDOW_MARK | (active - 1)) as Handle
    } else {
        core::ptr::null_mut()
    }
}

/// The extra value a device driver or `SendInput` attached to the last
/// input message. Nothing here attaches one, so it is zero, which is
/// what Windows gives for input that came from a plain keyboard or
/// mouse.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMessageExtraInfo() -> isize {
    0
}

/// `WNDENUMPROC`: a window and the caller's value; FALSE stops.
pub type WndEnumProc = extern "win64" fn(Handle, isize) -> i32;

/// Calls the program back for each top-level window it can see, which
/// on this system means its own: the kernel does not tell one process
/// about another's windows (`FindWindowA` finds none either). Both the
/// windows it made and its dialogs are top-level. Stops when the
/// callback returns FALSE, and returns FALSE then, as Windows does.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumWindows(callback: Option<WndEnumProc>, data: isize) -> i32 {
    let Some(callback) = callback else {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    };
    for i in 0..MAX_WINDOWS {
        let window = (WINDOW_MARK | i) as Handle;
        let ours = unsafe { (&raw const WINDOW_PROCS as *const usize).add(i).read() } != 0
            || dialog::dialog_of_window(window).is_some();
        if ours && callback(window, data) == 0 {
            return 0;
        }
    }
    1
}

/// Waits for a message or a handle. The handles cannot be signalled
/// here, so this is a wait on messages alone - and it reports promptly
/// either way rather than blocking forever.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MsgWaitForMultipleObjects(
    count: u32, _handles: *const Handle, _all: i32, _millis: u32, _mask: u32,
) -> u32 {
    unsafe {
        let mut msg = Msg {
            window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
            time: 0, x: 0, y: 0, private: 0,
        };
        // WAIT_OBJECT_0 + count means "a message". The message found
        // here is kept for the PeekMessage that follows, since a wait
        // only looks: before this it was taken and dropped, and the
        // program's own loop never saw it.
        if next_message(&mut msg) {
            PENDING_IS = true;
            PENDING = msg;
            count
        } else {
            0x102
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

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
