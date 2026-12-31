//! The rest of what a Windows program asks `user32` for.
//!
//! None of these is a subsystem on its own, which is why they are
//! together: the caret, menus, cursors, system metrics and the handful of
//! window queries a program makes before it decides how to lay itself out.
//!
//! **Scroll information** is stored and returned, because a program that
//! sets a range and reads it back expecting something else will lay itself
//! out wrongly.
//!
//! The rest answer with what is true here: there is no menu bar, so a
//! menu remembers its items and shows nothing; there is one cursor and
//! the compositor draws it, so loading one is a handle that means "the
//! pointer"; and the window metrics are the screen's real numbers
//! rather than invented ones.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::wm::{GetWindowLongPtrA, GWL_STYLE};
use crate::{dialog, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
}

// ---- the caret -------------------------------------------------------
//
// Where it is, kept so a program reading its own caret back gets what
// it set. The dialog manager draws its own; a program drawing into a
// window draws its own too, because the caret has always been the
// program's job to blink.

static CARET_X: AtomicU32 = AtomicU32::new(0);
static CARET_Y: AtomicU32 = AtomicU32::new(0);
static CARET_SHOWN: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn CreateCaret(
    _window: Handle, _bitmap: Handle, _w: i32, _h: i32,
) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn DestroyCaret() -> i32 {
    CARET_SHOWN.store(0, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetCaretPos(x: i32, y: i32) -> i32 {
    CARET_X.store(x as u32, Ordering::Relaxed);
    CARET_Y.store(y as u32, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCaretPos(into: *mut i32) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        into.write_unaligned(CARET_X.load(Ordering::Relaxed) as i32);
        into.add(1).write_unaligned(CARET_Y.load(Ordering::Relaxed) as i32);
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn ShowCaret(_window: Handle) -> i32 {
    CARET_SHOWN.store(1, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn HideCaret(_window: Handle) -> i32 {
    CARET_SHOWN.store(0, Ordering::Relaxed);
    1
}

/// Half a second, which is what Windows has defaulted to since there
/// were carets to blink.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCaretBlinkTime() -> u32 {
    530
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDoubleClickTime() -> u32 {
    500
}

#[unsafe(no_mangle)]
pub extern "win64" fn MessageBeep(_kind: u32) -> i32 {
    1
}

/// The clock the timers run on, for whoever calls a timer procedure.
pub(crate) fn ticks() -> u32 {
    unsafe { GetTickCount() }
}

// ---- the pointer -------------------------------------------------------

/// Where the pointer is, in the window's own pixels - which is what
/// this system has instead of a screen position.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCursorPos(into: *mut i32) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        let now = crate::pointer_now();
        into.write_unaligned((now & 0xFFFF) as i32);
        into.add(1).write_unaligned(((now >> 16) & 0xFFFF) as i32);
        1
    }
}

static CAPTURE: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn SetCapture(window: Handle) -> Handle {
    CAPTURE.swap(window as usize, Ordering::Relaxed) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCapture() -> Handle {
    CAPTURE.load(Ordering::Relaxed) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn ReleaseCapture() -> i32 {
    CAPTURE.store(0, Ordering::Relaxed);
    1
}

// ---- what the system says about itself -------------------------------

/// The screen's real numbers where there are any, and the classic
/// defaults where the idea does not exist here.
///
/// Everything about the display comes from the kernel's description of
/// it (`crate::screen`): the panel's width and height, and the desktop's
/// smallest pane. There is one monitor and it is the panel, so the
/// virtual screen - the rectangle holding every monitor - is the panel at
/// the origin, and the monitor count is one. A window has no frame here
/// (see `AdjustWindowRectEx`), so a maximized window, the largest a
/// window may be dragged to and the client area of a full-screen window
/// are all the whole screen. These were zero once, and Unity holds the
/// resolution it asks for within the virtual screen: Monsters & Memories
/// asked for 1280x720, was clamped to 0x0 and then to its floor of one
/// pixel, and drew a 1x1 swapchain into a window the size of the panel.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemMetrics(index: i32) -> i32 {
    match index {
        // SM_CXSCREEN, SM_CYSCREEN; SM_CXFULLSCREEN, SM_CYFULLSCREEN;
        // SM_CXMAXTRACK, SM_CYMAXTRACK; SM_CXMAXIMIZED, SM_CYMAXIMIZED;
        // SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN.
        0 | 16 | 59 | 61 | 78 => crate::screen().w,
        1 | 17 | 60 | 62 | 79 => crate::screen().h,
        // SM_CXMINTRACK, SM_CYMINTRACK, which WM_GETMINMAXINFO also
        // starts from.
        34 => crate::MIN_TRACK.0,
        35 => crate::MIN_TRACK.1,
        2 | 3 => 16,  // scrollbar thickness
        4 => 24,    // SM_CYCAPTION
        5 | 6 => 1, // border width and height
        32 | 33 => 4,  // SM_CXFRAME, SM_CYFRAME
        11..=14 => 32, // SM_CXICON, SM_CYICON, SM_CXCURSOR, SM_CYCURSOR
        45 | 46 => 2,  // SM_CXEDGE, SM_CYEDGE
        49 | 50 => 16, // small icon
        // SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN: the one monitor is at
        // the origin.
        76 | 77 => 0,
        // SM_CMONITORS; SM_SAMEDISPLAYFORMAT (one monitor has one format).
        80 | 81 => 1,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDesktopWindow() -> Handle {
    // A handle that stands for the whole screen. It was null, and PuTTY
    // sizes its terminal window by the desktop's client rectangle when
    // it cannot ask a monitor: GetClientRect(null) failed, the rectangle
    // stayed whatever was on PuTTY's stack, and the window came out
    // -1266960 pixels wide - and black, with every layout after it
    // built on that number.
    crate::DESKTOP
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetForegroundWindow() -> Handle {
    crate::first_window()
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetForegroundWindow(_window: Handle) -> i32 {
    1
}

/// Lets another process take the foreground. Every process here may
/// already - `SetForegroundWindow` refuses nobody - so the permission
/// asked for is one the process has, and saying so is the truth.
#[unsafe(no_mangle)]
pub extern "win64" fn AllowSetForegroundWindow(_process: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetActiveWindow(window: Handle) -> Handle {
    window
}

/// The window of the program that is the shell, which draws the desktop
/// and its icons on Windows. The desktop here is the kernel's, and no
/// program is the shell.
#[unsafe(no_mangle)]
pub extern "win64" fn GetShellWindow() -> Handle {
    0 as Handle
}

/// The child of a window that is above its others, or with no window
/// the top-level window above the others.
#[unsafe(no_mangle)]
pub extern "win64" fn GetTopWindow(parent: Handle) -> Handle {
    const GW_CHILD: u32 = 5;
    crate::wm::GetWindow(if parent as usize == 0 { crate::DESKTOP } else { parent }, GW_CHILD)
}

/// Whether a window was snapped to a side or a corner of the screen.
/// Nothing here arranges windows so.
#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowArranged(window: Handle) -> i32 {
    if crate::wm::IsWindow(window) == 0 {
        crate::fail(crate::ERROR_INVALID_PARAMETER);
    }
    0
}

/// FLASHWINFO: its size, the window, and how to flash it. Nothing
/// flashes - there is no taskbar button to - and the answer is whether
/// the window was the active one before, as `FlashWindow`'s is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FlashWindowEx(info: *const u32) -> i32 {
    const SIZE: u32 = 32;
    if info.is_null() || unsafe { info.read_unaligned() } != SIZE {
        crate::fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let window = unsafe { (info.add(2) as *const Handle).read_unaligned() };
    FlashWindow(window, 1)
}

#[unsafe(no_mangle)]
pub extern "win64" fn FlashWindow(_window: Handle, _invert: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsZoomed(_window: Handle) -> i32 {
    0
}

/// `WINDOWPLACEMENT`: length, flags, showCmd, then the minimized and
/// maximized positions and the normal rectangle - 44 bytes. A window
/// here is never minimized or maximized, so its show state is
/// SW_SHOWNORMAL, the two positions are -1,-1 (never set, as Windows
/// reports them for a window that has not been either), and its normal
/// rectangle is the window's own: at the origin, its size, as
/// `GetWindowRect` says. Unity reads this before it sizes its window and
/// restores a maximized one first.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowPlacement(window: Handle, placement: *mut u8) -> i32 {
    unsafe {
        if crate::wm::IsWindow(window) == 0 {
            crate::fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        }
        if placement.is_null() {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let mut r = crate::Rect { left: 0, top: 0, right: 0, bottom: 0 };
        crate::GetWindowRect(window, &mut r);
        let v: [i32; 11] = [44, 0, 1, -1, -1, -1, -1, r.left, r.top, r.right, r.bottom];
        for (n, x) in v.iter().enumerate() {
            (placement.add(4 * n) as *mut i32).write_unaligned(*x);
        }
        1
    }
}

/// Sets a window's show state and normal rectangle. The length must be
/// the structure's, as Windows requires of this call. The rectangle's
/// size is the window's new size (its place is the desktop's); SW_HIDE
/// hides it and every other state shows it, there being no minimized or
/// maximized state to put it in.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowPlacement(window: Handle, placement: *const u8) -> i32 {
    unsafe {
        if crate::wm::IsWindow(window) == 0 {
            crate::fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        }
        if placement.is_null() || (placement as *const u32).read_unaligned() != 44 {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let get = |n: usize| (placement.add(4 * n) as *const i32).read_unaligned();
        let (show, l, t, r, b) = (get(2), get(7), get(8), get(9), get(10));
        if r > l && b > t {
            crate::set_window_pos(window, l, t, r - l, b - t,
                                  crate::SWP_NOMOVE | crate::SWP_NOZORDER | crate::SWP_NOACTIVATE);
        }
        crate::ShowWindow(window, show);
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyboardLayout(_thread: u32) -> Handle {
    // US English, the layout and the language: the only one here.
    crate::keyboard::US as Handle
}

/// Every key's state, as `GetKeyState` would answer each one (see
/// `keyboard.rs`): all up, but the left mouse button when it is down.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetKeyboardState(into: *mut u8) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        crate::keyboard::fill_keyboard_state(into);
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetKeyboardState(_state: *const u8) -> i32 {
    1
}

/// No dead keys and no layouts, so a virtual key is its own
/// character and nothing is composed.
#[unsafe(no_mangle)]
pub extern "win64" fn ToAsciiEx(
    virtual_key: u32, _scan: u32, _state: *const u8, into: *mut u16,
    _flags: u32, _layout: Handle,
) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        if virtual_key >= 0x20 && virtual_key < 0x7F {
            into.write_unaligned(virtual_key as u16);
            return 1;
        }
        0
    }
}

/// A top-level window's menu is the handle it was made with - the place
/// `CreateWindowEx` keeps as the id, since for a child that argument is
/// the id and for a top-level window it is the menu. A child has no
/// menu. Nothing draws a menu bar here (see the menus above), which is
/// why `AdjustWindowRectEx` below leaves room for none either way.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMenu(window: Handle) -> Handle {
    const WS_CHILD: isize = 0x4000_0000;
    if crate::wm::IsWindow(window) == 0 {
        return core::ptr::null_mut();
    }
    if GetWindowLongPtrA(window, GWL_STYLE) & WS_CHILD != 0 {
        return core::ptr::null_mut();
    }
    GetWindowLongPtrA(window, -12) as Handle
}

// ---- rectangles ------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OffsetRect(
    rect: *mut i32, dx: i32, dy: i32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        for (n, delta) in [(0, dx), (1, dy), (2, dx), (3, dy)] {
            let at = rect.add(n);
            at.write_unaligned(at.read_unaligned() + delta);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InflateRect(
    rect: *mut i32, dx: i32, dy: i32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        for (n, delta) in [(0, -dx), (1, -dy), (2, dx), (3, dy)] {
            let at = rect.add(n);
            at.write_unaligned(at.read_unaligned() + delta);
        }
        1
    }
}

unsafe fn rect_of(rect: *const i32) -> [i32; 4] {
    unsafe {
        [rect.read_unaligned(), rect.add(1).read_unaligned(),
         rect.add(2).read_unaligned(), rect.add(3).read_unaligned()]
    }
}

unsafe fn put_rect(rect: *mut i32, v: [i32; 4]) {
    unsafe {
        for (n, x) in v.iter().enumerate() {
            rect.add(n).write_unaligned(*x);
        }
    }
}

fn rect_empty(r: [i32; 4]) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetRect(
    rect: *mut i32, left: i32, top: i32, right: i32, bottom: i32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        put_rect(rect, [left, top, right, bottom]);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetRectEmpty(rect: *mut i32) -> i32 {
    unsafe { SetRect(rect, 0, 0, 0, 0) }
}

/// Empty means no area: a right edge not past the left, or a bottom not
/// below the top. A null rectangle counts as empty, as on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsRectEmpty(rect: *const i32) -> i32 {
    unsafe { (rect.is_null() || rect_empty(rect_of(rect))) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyRect(into: *mut i32, from: *const i32) -> i32 {
    unsafe {
        if into.is_null() || from.is_null() {
            return 0;
        }
        put_rect(into, rect_of(from));
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EqualRect(a: *const i32, b: *const i32) -> i32 {
    unsafe {
        if a.is_null() || b.is_null() {
            return 0;
        }
        (rect_of(a) == rect_of(b)) as i32
    }
}

/// The overlap of two rectangles. None at all - including either one
/// being empty - gives an empty rectangle and FALSE.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IntersectRect(
    into: *mut i32, a: *const i32, b: *const i32,
) -> i32 {
    unsafe {
        if into.is_null() || a.is_null() || b.is_null() {
            return 0;
        }
        let (a, b) = (rect_of(a), rect_of(b));
        let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
        if rect_empty(a) || rect_empty(b) || rect_empty(r) {
            put_rect(into, [0; 4]);
            return 0;
        }
        put_rect(into, r);
        1
    }
}

/// The smallest rectangle holding both. An empty one contributes
/// nothing; two empty ones give an empty rectangle and FALSE.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnionRect(
    into: *mut i32, a: *const i32, b: *const i32,
) -> i32 {
    unsafe {
        if into.is_null() || a.is_null() || b.is_null() {
            return 0;
        }
        let (a, b) = (rect_of(a), rect_of(b));
        let r = match (rect_empty(a), rect_empty(b)) {
            (true, true) => {
                put_rect(into, [0; 4]);
                return 0;
            }
            (true, false) => b,
            (false, true) => a,
            (false, false) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
        };
        put_rect(into, r);
        1
    }
}

/// Whether a point is inside: the left and top edges are, the right and
/// bottom are not. `POINT` comes by value, in one register - x in the
/// low half, y in the high.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PtInRect(rect: *const i32, point: u64) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        let x = point as u32 as i32;
        let y = (point >> 32) as u32 as i32;
        let r = rect_of(rect);
        (x >= r[0] && x < r[2] && y >= r[1] && y < r[3]) as i32
    }
}

/// The window rectangle a client rectangle needs, given the styles.
///
/// A window here has no frame, no caption and no menu bar: the surface
/// `CreateWindowEx` asks the kernel for is exactly the width and height
/// it was given, and `GetClientRect` reports that same size. So the
/// window a client area needs is the client area, whatever the styles
/// say, and the rectangle comes back as it went in. (`GetSystemMetrics`
/// still answers the classic frame and caption sizes for programs that
/// lay out their own decorations; this is the call that must agree with
/// `CreateWindowEx`, and it does.)
///
/// DXVK calls this to turn a swap chain's size into a window size when
/// it resizes a window for a mode, and gets the size it asked for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AdjustWindowRectEx(
    rect: *mut i32, _style: u32, _menu: i32, _extended: u32,
) -> i32 {
    (!rect.is_null()) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn AdjustWindowRect(rect: *mut i32, style: u32, menu: i32) -> i32 {
    unsafe { AdjustWindowRectEx(rect, style, menu, 0) }
}

// ---- scroll information ----------------------------------------------
//
// Stored and returned, because a program that sets a range and reads
// back something else lays itself out wrongly. Nothing draws a
// scrollbar; what is kept is the arithmetic.

/// A window's two scroll bars, kept with the window: SB_HORZ 0, SB_VERT 1.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetScrollInfo(window: Handle, bar: i32, info: *const u32, _redraw: i32) -> i32 {
    if info.is_null() || !(0..=1).contains(&bar) {
        return 0;
    }
    // SCROLLINFO: cbSize, fMask, nMin, nMax, nPage, nPos, nTrackPos
    let v: [u32; 6] = core::array::from_fn(|i| unsafe { info.add(i).read_unaligned() });
    crate::wm::with(|s| s.window(window).map(|w| {
        let b = &mut w.scroll[bar as usize];
        if v[1] & 1 != 0 {
            b.min = v[2] as i32;
            b.max = v[3] as i32;
        }
        if v[1] & 2 != 0 { b.page = v[4]; }
        if v[1] & 4 != 0 { b.pos = v[5] as i32; }
        b.pos
    })).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetScrollInfo(window: Handle, bar: i32, info: *mut u32) -> i32 {
    if info.is_null() || !(0..=1).contains(&bar) {
        return 0;
    }
    let Some(b) = crate::wm::with(|s| s.window(window).map(|w| w.scroll[bar as usize])) else { return 0 };
    for (i, v) in [b.min as u32, b.max as u32, b.page, b.pos as u32, b.pos as u32].into_iter().enumerate() {
        unsafe { info.add(2 + i).write_unaligned(v) };
    }
    1
}

// ---- a message box ---------------------------------------------------

/// Built as a dialog, because that is what it is.
///
/// A template is assembled in memory - the box, a line of text and an
/// OK button - and handed to the dialog manager, so a message box is
/// drawn by the same code that draws everything else and gets focus,
/// the keyboard and the mouse for free.
/// Whether a message box's style is one Windows would draw: the buttons
/// are one of the seven sets (OK up to Cancel/Try Again/Continue). Any
/// other value fails with ERROR_INVALID_MSGBOX_STYLE before anything is
/// shown.
fn style_ok(kind: u32) -> bool {
    const ERROR_INVALID_MSGBOX_STYLE: u32 = 1438;
    if kind & 0xF > 6 {
        crate::fail(ERROR_INVALID_MSGBOX_STYLE);
        return false;
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MessageBoxA(
    _parent: Handle, text: *const u8, _caption: *const u8, kind: u32,
) -> i32 {
    unsafe {
        if !style_ok(kind) {
            return 0;
        }
        let mut t = [0u8; 256];
        let mut n = 0;
        if !text.is_null() {
            while n + 1 < t.len() {
                let b = text.add(n).read_volatile();
                if b == 0 {
                    break;
                }
                t[n] = b;
                n += 1;
            }
        }
        dialog::message_box(&t[..n])
    }
}

/// The wide form: the text narrowed - a character this font cannot draw
/// becomes a question mark - and the same box shown.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MessageBoxW(
    parent: Handle, text: *const u16, _caption: *const u16, kind: u32,
) -> i32 {
    unsafe {
        let mut t = [0u8; 256];
        let mut n = 0;
        if !text.is_null() {
            while n + 1 < t.len() {
                let c = text.add(n).read_unaligned();
                if c == 0 {
                    break;
                }
                t[n] = if c < 0x80 { c as u8 } else { b'?' };
                n += 1;
            }
        }
        MessageBoxA(parent, t.as_ptr(), core::ptr::null(), kind)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn MessageBoxIndirectW(_params: *const u8) -> i32 {
    dialog::message_box(b"")
}

// ---- the system's preferences ----------------------------------------
//
// `SystemParametersInfo` answers for the settings a user changes in the
// control panel. The ones answered here are those this system has a
// true value for: the work area is the screen (nothing reserves a strip
// of it, as `GetMonitorInfo` says too), the accessibility features -
// Sticky Keys, Toggle Keys, Filter Keys, high contrast - do not exist,
// nothing animates, there is no screen saver, and the mouse and wheel
// settings are the defaults because nothing here changes them. Asking
// to turn a feature off that does not exist succeeds, since off is what
// it is; asking to turn one on fails with ERROR_NOT_SUPPORTED. An
// action this library does not know fails with ERROR_INVALID_SPI_VALUE,
// which is Windows' own answer for an action it does not know.

const SPI_GETSCREENSAVEACTIVE: u32 = 0x0010;
const SPI_GETICONTITLELOGFONT: u32 = 0x001F;
const SPI_SETSCREENSAVEACTIVE: u32 = 0x0011;
const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
const SPI_GETWORKAREA: u32 = 0x0030;
const SPI_GETFILTERKEYS: u32 = 0x0032;
const SPI_SETFILTERKEYS: u32 = 0x0033;
const SPI_GETTOGGLEKEYS: u32 = 0x0034;
const SPI_SETTOGGLEKEYS: u32 = 0x0035;
const SPI_GETSTICKYKEYS: u32 = 0x003A;
const SPI_SETSTICKYKEYS: u32 = 0x003B;
const SPI_GETHIGHCONTRAST: u32 = 0x0042;
const SPI_GETANIMATION: u32 = 0x0048;
const SPI_GETMOUSEHOVERWIDTH: u32 = 0x0062;
const SPI_GETMOUSEHOVERHEIGHT: u32 = 0x0064;
const SPI_GETMOUSEHOVERTIME: u32 = 0x0066;
const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
const SPI_GETWHEELSCROLLCHARS: u32 = 0x006C;
const SPI_GETMOUSESPEED: u32 = 0x0070;
const SPI_GETSCREENSAVERRUNNING: u32 = 0x0072;
const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;

const ERROR_INVALID_SPI_VALUE: u32 = 1439;

/// The bits of each accessibility structure's `dwFlags` that mean the
/// feature, or its shortcut, is on: STICKYKEYSON/HOTKEYACTIVE and their
/// FILTERKEYS and TOGGLEKEYS twins, which use the same two bits.
const FEATURE_ON: u32 = 0x0000_0001 | 0x0000_0004;

unsafe fn put_u32(at: *mut u8, offset: usize, v: u32) {
    unsafe { (at.add(offset) as *mut u32).write_unaligned(v) }
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn CreateFontIndirectW(font: *const u8) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32;
    fn GetTextMetricsW(dc: Handle, tm: *mut u8) -> i32;
}

/// The font the system's own text is in - captions, menus, messages,
/// the names under icons - as a `LOGFONTW`.
///
/// Windows 11 answers nine points of Segoe UI for all of them: a height
/// of -12, no width, weight 400, the default character set, and every
/// other byte zero. The same is answered here with the name of a face
/// that is really there: Segoe UI where the machine has it, and where it
/// has not, the family GDI draws in its place. A program takes the name
/// and the size from this to draw its own interface with - Chrome does -
/// and a name that is no font's would leave it with none. On a machine
/// with no font file the face is the kernel's cell font, and it is
/// described as that: its cell for a height, fixed in pitch.
///
/// Asked of GDI once: the fonts of a machine do not change under it.
pub(crate) fn system_font() -> [u8; 92] {
    static mut FONT: [u8; 92] = [0; 92];
    static ASKED: AtomicU32 = AtomicU32::new(0);
    unsafe {
        if ASKED.load(Ordering::Acquire) == 2 {
            return (&raw const FONT).read();
        }
        let mut font = [0u8; 92];
        font[..4].copy_from_slice(&(-12i32).to_le_bytes());
        font[16..20].copy_from_slice(&400i32.to_le_bytes());
        font[23] = 1; // DEFAULT_CHARSET
        for (i, c) in "Segoe UI".encode_utf16().enumerate() {
            font[28 + 2 * i..30 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
        // What that comes to, by making it and asking.
        let dc = CreateCompatibleDC(core::ptr::null_mut());
        let made = CreateFontIndirectW(font.as_ptr());
        let mut face = [0u16; 32];
        let mut tm = [0u8; 64];
        if !dc.is_null() && !made.is_null() {
            let old = SelectObject(dc, made);
            GetTextFaceW(dc, 32, face.as_mut_ptr());
            GetTextMetricsW(dc, tm.as_mut_ptr());
            SelectObject(dc, old);
        }
        DeleteObject(made);
        DeleteDC(dc);
        if face[0] != 0 {
            for (i, c) in face.iter().enumerate() {
                font[28 + 2 * i..30 + 2 * i].copy_from_slice(&c.to_le_bytes());
            }
            // TMPF_VECTOR: an outline, which can be any size asked. A
            // font that is not is the cell font, at the one size it has.
            if tm[55] & 2 == 0 {
                font[..4].copy_from_slice(&tm[..4]);
                font[4..8].copy_from_slice(&tm[20..24]);
                font[23] = 0;
                font[27] = 0x31; // FIXED_PITCH | FF_MODERN
            }
        }
        // One thread fills it in; another that comes meanwhile works it
        // out for itself, to the same answer.
        if ASKED.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            (&raw mut FONT).write(font);
            ASKED.store(2, Ordering::Release);
        }
        font
    }
}

/// A `LOGFONT` at either width: the narrow one has its face's name in
/// bytes. How long it is.
unsafe fn put_font(into: *mut u8, font: &[u8; 92], wide: bool) -> usize {
    unsafe {
        if wide {
            core::ptr::copy_nonoverlapping(font.as_ptr(), into, 92);
            return 92;
        }
        core::ptr::copy_nonoverlapping(font.as_ptr(), into, 28);
        for i in 0..32 {
            let c = u16::from_le_bytes([font[28 + 2 * i], font[29 + 2 * i]]);
            into.add(28 + i).write(if c < 256 { c as u8 } else { b'?' });
        }
        60
    }
}

/// `NONCLIENTMETRICS`, at either width: the metrics the window frame is
/// drawn with, and five fonts. The sizes come from `GetSystemMetrics`,
/// so the two agree - a border of one, scroll bars of sixteen, and no
/// caption or menu bar, because a window here has neither. (Windows 11
/// says seventeen for the scroll bars, 36 by 22 for a caption's buttons,
/// 22 for a small caption's, 19 for a menu's and a padding of 4.) The
/// fonts are Windows' own answer: see `system_font`.
unsafe fn nonclient_metrics(into: *mut u8, wide: bool) -> bool {
    unsafe {
        let size = (into as *const u32).read_unaligned();
        let (full, font) = if wide { (504u32, 92usize) } else { (344u32, 60usize) };
        // The structure grew by its last field in Vista; both sizes are
        // still in use and both are answered.
        if size != full && size != full - 4 {
            return false;
        }
        for i in 4..size as usize {
            into.add(i).write(0);
        }
        let the_font = system_font();
        let put_font = |at: usize| {
            put_font(into.add(at), &the_font, wide);
        };
        put_u32(into, 4, GetSystemMetrics(5) as u32);    // iBorderWidth
        put_u32(into, 8, GetSystemMetrics(2) as u32);    // iScrollWidth
        put_u32(into, 12, GetSystemMetrics(3) as u32);   // iScrollHeight
        put_u32(into, 16, GetSystemMetrics(30) as u32);  // iCaptionWidth
        put_u32(into, 20, GetSystemMetrics(31) as u32);  // iCaptionHeight
        let mut at = 24;
        put_font(at);                                    // lfCaptionFont
        at += font;
        put_u32(into, at, GetSystemMetrics(52) as u32);  // iSmCaptionWidth
        put_u32(into, at + 4, GetSystemMetrics(53) as u32);
        at += 8;
        put_font(at);                                    // lfSmCaptionFont
        at += font;
        put_u32(into, at, GetSystemMetrics(54) as u32);  // iMenuWidth
        put_u32(into, at + 4, GetSystemMetrics(55) as u32);
        at += 8;
        for _ in 0..3 {                                  // menu, status, message
            put_font(at);
            at += font;
        }
        if size == full {
            put_u32(into, at, GetSystemMetrics(92) as u32);  // iPaddedBorderWidth
        }
        true
    }
}

/// The two widths share everything but `NONCLIENTMETRICS`, whose fonts
/// carry their face names in characters of the caller's width.
unsafe fn parameters(action: u32, param: u32, data: *mut u8, wide: bool) -> i32 {
    unsafe {
        let needs_data = !matches!(action, SPI_SETSCREENSAVEACTIVE);
        if needs_data && data.is_null() {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let refuse = |code: u32| {
            crate::fail(code);
            0
        };
        match action {
            SPI_GETWORKAREA => {
                for (n, v) in [0, 0, GetSystemMetrics(0), GetSystemMetrics(1)].iter().enumerate() {
                    put_u32(data, 4 * n, *v as u32);
                }
                1
            }
            SPI_GETSTICKYKEYS | SPI_GETTOGGLEKEYS | SPI_GETFILTERKEYS
            | SPI_SETSTICKYKEYS | SPI_SETTOGGLEKEYS | SPI_SETFILTERKEYS => {
                // STICKYKEYS and TOGGLEKEYS are cbSize and dwFlags;
                // FILTERKEYS adds four timings.
                let want = if matches!(action, SPI_GETFILTERKEYS | SPI_SETFILTERKEYS) { 24 } else { 8 };
                if (data as *const u32).read_unaligned() != want {
                    return refuse(crate::ERROR_INVALID_PARAMETER);
                }
                let flags = (data.add(4) as *const u32).read_unaligned();
                if matches!(action, SPI_SETSTICKYKEYS | SPI_SETTOGGLEKEYS | SPI_SETFILTERKEYS) {
                    return if flags & FEATURE_ON == 0 { 1 } else { refuse(crate::ERROR_NOT_SUPPORTED) };
                }
                for i in (4..want as usize).step_by(4) {
                    put_u32(data, i, 0);
                }
                1
            }
            SPI_GETHIGHCONTRAST => {
                // cbSize, dwFlags, lpszDefaultScheme: sixteen bytes on x64.
                if (data as *const u32).read_unaligned() != 16 {
                    return refuse(crate::ERROR_INVALID_PARAMETER);
                }
                put_u32(data, 4, 0);
                (data.add(8) as *mut usize).write_unaligned(0);
                1
            }
            SPI_GETANIMATION => {
                if (data as *const u32).read_unaligned() != 8 {
                    return refuse(crate::ERROR_INVALID_PARAMETER);
                }
                put_u32(data, 4, 0);
                1
            }
            SPI_GETNONCLIENTMETRICS => {
                if nonclient_metrics(data, wide) { 1 } else { refuse(crate::ERROR_INVALID_PARAMETER) }
            }
            // The font of the names under icons: a `LOGFONT`, and `param`
            // the room there is for it.
            SPI_GETICONTITLELOGFONT => {
                if (param as usize) < if wide { 92 } else { 60 } {
                    return refuse(crate::ERROR_INVALID_PARAMETER);
                }
                put_font(data, &system_font(), wide);
                1
            }
            SPI_GETSCREENSAVEACTIVE | SPI_GETSCREENSAVERRUNNING | SPI_GETCLIENTAREAANIMATION => {
                put_u32(data, 0, 0);
                1
            }
            SPI_SETSCREENSAVEACTIVE => {
                if param == 0 { 1 } else { refuse(crate::ERROR_NOT_SUPPORTED) }
            }
            SPI_GETMOUSESPEED => {
                // The middle of 1 to 20: the pointer moves as the mouse
                // does, unscaled.
                put_u32(data, 0, 10);
                1
            }
            SPI_GETWHEELSCROLLLINES | SPI_GETWHEELSCROLLCHARS => {
                put_u32(data, 0, 3);
                1
            }
            SPI_GETMOUSEHOVERTIME => {
                put_u32(data, 0, crate::input::HOVER_DEFAULT_MS);
                1
            }
            SPI_GETMOUSEHOVERWIDTH | SPI_GETMOUSEHOVERHEIGHT => {
                put_u32(data, 0, 4);
                1
            }
            _ => refuse(ERROR_INVALID_SPI_VALUE),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemParametersInfoA(
    action: u32, param: u32, data: *mut u8, _flags: u32,
) -> i32 {
    unsafe { parameters(action, param, data, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemParametersInfoW(
    action: u32, param: u32, data: *mut u8, _flags: u32,
) -> i32 {
    unsafe { parameters(action, param, data, true) }
}
