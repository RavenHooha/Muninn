//! The rest of what a Windows program asks `user32` for.
//!
//! None of these is a subsystem on its own, which is why they are
//! together: the clipboard, the caret, timers, menus, cursors, system
//! metrics and the handful of window queries a program makes before it
//! decides how to lay itself out.
//!
//! Three of them are real rather than polite. The **clipboard** keeps
//! what it is given and gives it back, so a program copying and
//! pasting within itself works. **Timers** are real too: this message
//! loop is polled, so a timer is a deadline that the next poll notices
//! - which is the one shape of timer a polled loop can honestly offer.
//! And **scroll information** is stored and returned, because a
//! program that sets a range and reads it back expecting something
//! else will lay itself out wrongly.
//!
//! The rest answer with what is true here: there is no menu bar, so a
//! menu remembers its items and shows nothing; there is one cursor and
//! the compositor draws it, so loading one is a handle that means "the
//! pointer"; and the window metrics are the screen's real numbers
//! rather than invented ones.

use core::sync::atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering};

use crate::{dialog, window_index, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
}

// ---- the clipboard ---------------------------------------------------

const CLIP_MAX: usize = 16 * 1024;
static mut CLIPBOARD: [u8; CLIP_MAX] = [0; CLIP_MAX];
static CLIP_LEN: AtomicUsize = AtomicUsize::new(0);
static CLIP_OPEN: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "win64" fn OpenClipboard(owner: Handle) -> i32 {
    CLIP_OPEN.store(owner as usize | 1, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseClipboard() -> i32 {
    CLIP_OPEN.store(0, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn EmptyClipboard() -> i32 {
    CLIP_LEN.store(0, Ordering::Relaxed);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardOwner() -> Handle {
    (CLIP_OPEN.load(Ordering::Relaxed) & !1) as Handle
}

/// The text that was put on the clipboard, as the memory a program
/// expects to be handed. There is no global heap here, so this is the
/// clipboard's own buffer - which a program must not free, and none
/// of them do: `CloseClipboard` is what they call instead.
#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardData(format: u32) -> Handle {
    // CF_TEXT and CF_OEMTEXT are the same bytes here; anything else
    // is not held.
    if format != 1 && format != 7 {
        return core::ptr::null_mut();
    }
    if CLIP_LEN.load(Ordering::Relaxed) == 0 {
        return core::ptr::null_mut();
    }
    (&raw const CLIPBOARD) as *const u8 as Handle
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetClipboardData(
    format: u32, data: Handle,
) -> Handle {
    unsafe {
        if (format != 1 && format != 7) || data.is_null() {
            return core::ptr::null_mut();
        }
        let from = data as *const u8;
        let into = &raw mut CLIPBOARD as *mut u8;
        let mut n = 0;
        while n + 1 < CLIP_MAX {
            let b = from.add(n).read_volatile();
            into.add(n).write_volatile(b);
            if b == 0 {
                break;
            }
            n += 1;
        }
        into.add(n).write_volatile(0);
        CLIP_LEN.store(n, Ordering::Relaxed);
        data
    }
}

/// Whether the clipboard holds a format: text (`CF_TEXT`, and
/// `CF_OEMTEXT`, which are the same bytes here) when something has been
/// put on it, and nothing else ever - the same answer `GetClipboardData`
/// gives.
#[unsafe(no_mangle)]
pub extern "win64" fn IsClipboardFormatAvailable(format: u32) -> i32 {
    ((format == 1 || format == 7) && CLIP_LEN.load(Ordering::Relaxed) != 0) as i32
}

/// A format nobody else will ask for, which is all a private
/// clipboard format has to be.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterClipboardFormatA(_name: *const u8) -> u32 {
    0xC000
}

/// Likewise for a private window message.
#[unsafe(no_mangle)]
pub extern "win64" fn RegisterWindowMessageA(_name: *const u8) -> u32 {
    0xC100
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

// ---- timers ----------------------------------------------------------
//
// Real, because this loop polls: a timer is a deadline, and the next
// poll notices it has passed. That is the honest shape for a system
// with no interrupt behind the message queue, and it is what a
// program asking for a fifty-millisecond tick actually gets.

const MAX_TIMERS: usize = 8;
#[derive(Clone, Copy)]
struct Timer {
    window: usize,
    id: usize,
    period: u32,
    due: u32,
    proc_: usize,
}

static mut TIMERS: [Timer; MAX_TIMERS] = [Timer {
    window: 0,
    id: 0,
    period: 0,
    due: 0,
    proc_: 0,
}; MAX_TIMERS];

#[unsafe(no_mangle)]
pub extern "win64" fn SetTimer(
    window: Handle, id: usize, period: u32, proc_: usize,
) -> usize {
    unsafe {
        let now = GetTickCount();
        // Stored as the window's index, or as "no window" - a timer
        // with no window is allowed, and its messages carry a null.
        let w = window_index(window).unwrap_or(usize::MAX);
        // An id that already exists is reset rather than duplicated,
        // which is what Windows does and what a program restarting
        // its own timer relies on.
        for i in 0..MAX_TIMERS {
            let at = (&raw mut TIMERS as *mut Timer).add(i);
            if (*at).period != 0 && (*at).id == id && (*at).window == w {
                (*at).period = period.max(1);
                (*at).due = now.wrapping_add(period.max(1));
                (*at).proc_ = proc_;
                return id;
            }
        }
        for i in 0..MAX_TIMERS {
            let at = (&raw mut TIMERS as *mut Timer).add(i);
            if (*at).period == 0 {
                *at = Timer {
                    window: w,
                    id,
                    period: period.max(1),
                    due: now.wrapping_add(period.max(1)),
                    proc_,
                };
                return id;
            }
        }
        0
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn KillTimer(window: Handle, id: usize) -> i32 {
    unsafe {
        let w = window_index(window).unwrap_or(usize::MAX);
        for i in 0..MAX_TIMERS {
            let at = (&raw mut TIMERS as *mut Timer).add(i);
            if (*at).period != 0 && (*at).id == id && (*at).window == w {
                (*at).period = 0;
                return 1;
            }
        }
        0
    }
}

/// The clock the timers run on, for whoever calls a timer procedure.
pub(crate) fn ticks() -> u32 {
    unsafe { GetTickCount() }
}

/// The timer that is due, if any - asked by the message loop.
pub fn due_timer() -> Option<(usize, usize, usize)> {
    unsafe {
        let now = GetTickCount();
        for i in 0..MAX_TIMERS {
            let at = (&raw mut TIMERS as *mut Timer).add(i);
            if (*at).period == 0 {
                continue;
            }
            // Wrapping arithmetic, because a tick count comes back
            // round after seven weeks and a timer should not stop
            // then.
            if now.wrapping_sub((*at).due) < 0x8000_0000 {
                (*at).due = now.wrapping_add((*at).period);
                return Some(((*at).window, (*at).id, (*at).proc_));
            }
        }
        None
    }
}

// ---- menus -----------------------------------------------------------
//
// Remembered, and shown nowhere. This window system has no menu bar
// and no popup layer, so a menu here is a list a program can build,
// check, enable and read back - and `TrackPopupMenu` returns nothing
// chosen, because nothing was shown for anybody to choose from.

const MAX_MENUS: usize = 8;
const MAX_MENU_ITEMS: usize = 32;
#[derive(Clone, Copy)]
struct MenuItem {
    id: u32,
    flags: u32,
}
#[derive(Clone, Copy)]
struct Menu {
    used: bool,
    items: [MenuItem; MAX_MENU_ITEMS],
    count: usize,
}

static mut MENUS: [Menu; MAX_MENUS] = [Menu {
    used: false,
    items: [MenuItem { id: 0, flags: 0 }; MAX_MENU_ITEMS],
    count: 0,
}; MAX_MENUS];

const MENU_MARK: usize = 0x1500_0000;

fn new_menu() -> Handle {
    unsafe {
        for i in 0..MAX_MENUS {
            let at = (&raw mut MENUS as *mut Menu).add(i);
            if !(*at).used {
                (*at).used = true;
                (*at).count = 0;
                return (MENU_MARK | i) as Handle;
            }
        }
    }
    core::ptr::null_mut()
}

fn menu_index(h: Handle) -> Option<usize> {
    let v = h as usize;
    if v & 0xFF00_0000 != MENU_MARK {
        return None;
    }
    let i = v & 0xFF;
    if i < MAX_MENUS { Some(i) } else { None }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateMenu() -> Handle {
    new_menu()
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreatePopupMenu() -> Handle {
    new_menu()
}

#[unsafe(no_mangle)]
pub extern "win64" fn DestroyMenu(menu: Handle) -> i32 {
    unsafe {
        let Some(i) = menu_index(menu) else { return 0 };
        (&raw mut MENUS as *mut Menu).add(i).write(Menu {
            used: false,
            items: [MenuItem { id: 0, flags: 0 }; MAX_MENU_ITEMS],
            count: 0,
        });
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn AppendMenuA(
    menu: Handle, flags: u32, id: usize, _text: *const u8,
) -> i32 {
    unsafe {
        let Some(i) = menu_index(menu) else { return 0 };
        let at = (&raw mut MENUS as *mut Menu).add(i);
        if (*at).count >= MAX_MENU_ITEMS {
            return 0;
        }
        let n = (*at).count;
        (*at).items[n] = MenuItem { id: id as u32, flags };
        (*at).count = n + 1;
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn InsertMenuA(
    menu: Handle, _before: u32, flags: u32, id: usize, text: *const u8,
) -> i32 {
    AppendMenuA(menu, flags, id, text)
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteMenu(
    menu: Handle, item: u32, _flags: u32,
) -> i32 {
    unsafe {
        let Some(i) = menu_index(menu) else { return 0 };
        let at = (&raw mut MENUS as *mut Menu).add(i);
        for n in 0..(*at).count {
            if (*at).items[n].id == item {
                for k in n..(*at).count - 1 {
                    (*at).items[k] = (*at).items[k + 1];
                }
                (*at).count -= 1;
                return 1;
            }
        }
        0
    }
}

fn menu_flag(menu: Handle, item: u32, set: u32, mask: u32) -> u32 {
    unsafe {
        let Some(i) = menu_index(menu) else { return u32::MAX };
        let at = (&raw mut MENUS as *mut Menu).add(i);
        for n in 0..(*at).count {
            if (*at).items[n].id == item {
                let was = (*at).items[n].flags & mask;
                (*at).items[n].flags =
                    ((*at).items[n].flags & !mask) | (set & mask);
                return was;
            }
        }
        u32::MAX
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CheckMenuItem(
    menu: Handle, item: u32, check: u32,
) -> u32 {
    menu_flag(menu, item, check, 0x8)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EnableMenuItem(
    menu: Handle, item: u32, enable: u32,
) -> i32 {
    (menu_flag(menu, item, enable, 0x3) != u32::MAX) as i32
}

/// Every window's system menu is the same empty one, since there is
/// no title bar to drop it from.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemMenu(
    _window: Handle, _revert: i32,
) -> Handle {
    new_menu()
}

/// Nothing was shown, so nothing was chosen.
#[unsafe(no_mangle)]
pub extern "win64" fn TrackPopupMenu(
    _menu: Handle, _flags: u32, _x: i32, _y: i32, _reserved: i32,
    _window: Handle, _rect: *const i32,
) -> i32 {
    0
}

// ---- cursors, icons and the pointer ----------------------------------

const CURSOR_MARK: usize = 0x1600_0000;

#[unsafe(no_mangle)]
pub extern "win64" fn LoadCursorA(
    _instance: Handle, _name: *const u8,
) -> Handle {
    (CURSOR_MARK | 1) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn LoadIconA(
    _instance: Handle, _name: *const u8,
) -> Handle {
    (CURSOR_MARK | 2) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn LoadImageA(
    _instance: Handle, _name: *const u8, _kind: u32, _cx: i32, _cy: i32,
    _flags: u32,
) -> Handle {
    (CURSOR_MARK | 3) as Handle
}

/// The wide forms, with the same answers: the name is not looked at, so
/// its width changes nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn LoadIconW(instance: Handle, name: *const u16) -> Handle {
    LoadIconA(instance, name as *const u8)
}

#[unsafe(no_mangle)]
pub extern "win64" fn LoadImageW(
    instance: Handle, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32,
) -> Handle {
    LoadImageA(instance, name as *const u8, kind, cx, cy, flags)
}

#[unsafe(no_mangle)]
pub extern "win64" fn DestroyIcon(_icon: Handle) -> i32 {
    1
}

/// A cursor this library handed out is given back; nothing is held for
/// it, so there is nothing to free. Anything else is not a cursor.
#[unsafe(no_mangle)]
pub extern "win64" fn DestroyCursor(cursor: Handle) -> i32 {
    const ERROR_INVALID_CURSOR_HANDLE: u32 = 1402;
    if cursor as usize & 0xFF00_0000 == CURSOR_MARK && cursor as usize & 0xFF != 0 {
        return 1;
    }
    crate::fail(ERROR_INVALID_CURSOR_HANDLE);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DrawIconEx(
    _dc: Handle, _x: i32, _y: i32, _icon: Handle, _cx: i32, _cy: i32,
    _step: u32, _brush: Handle, _flags: u32,
) -> i32 {
    0
}

/// The compositor draws the pointer and nothing here changes it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetCursor(_cursor: Handle) -> Handle {
    (CURSOR_MARK | 1) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn ShowCursor(show: i32) -> i32 {
    if show != 0 { 0 } else { -1 }
}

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

/// A window's pixels are already what a program is given, so screen
/// and client coordinates are the same thing here and this moves
/// nothing. Said rather than silently returning success.
#[unsafe(no_mangle)]
pub extern "win64" fn ScreenToClient(
    _window: Handle, _point: *mut i32,
) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn ClientToScreen(
    _window: Handle, _point: *mut i32,
) -> i32 {
    1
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
        // SM_CXMINTRACK, SM_CYMINTRACK: the smallest pane the desktop
        // lets a window be dragged to, which WM_GETMINMAXINFO also
        // starts from.
        34 => crate::screen().min_w,
        35 => crate::screen().min_h,
        2 | 3 => 16,  // scrollbar thickness
        4 => 24,    // SM_CYCAPTION
        5 | 6 => 1, // border width and height
        32 | 33 => 4,  // SM_CXFRAME, SM_CYFRAME
        45 | 46 => 32, // icon size
        49 | 50 => 16, // small icon
        // SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN: the one monitor is at
        // the origin.
        76 | 77 => 0,
        // SM_CMONITORS; SM_SAMEDISPLAYFORMAT (one monitor has one format).
        80 | 81 => 1,
        _ => 0,
    }
}

/// The dialog palette, so a program drawing its own controls matches
/// the ones this library draws.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSysColor(index: i32) -> u32 {
    match index {
        0 => 0x0099_6633,  // COLOR_SCROLLBAR
        1 => 0x0060_3010,  // COLOR_BACKGROUND
        5 | 15 => 0x00F0_F0F0,  // WINDOW, 3DFACE
        6 => 0x0064_6464,  // WINDOWFRAME
        8 | 18 => 0x0000_0000,  // WINDOWTEXT, BTNTEXT
        13 => 0x00D7_7800,  // HIGHLIGHT
        14 => 0x00FF_FFFF,  // HIGHLIGHTTEXT
        16 => 0x0080_8080,  // 3DSHADOW
        17 => 0x0080_8080,  // GRAYTEXT
        20 => 0x00FF_FFFF,  // 3DHILIGHT
        _ => 0x00F0_F0F0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetSysColorBrush(index: i32) -> Handle {
    // Brush handles in `gdi32` are the colour with a tag on top, so
    // one can be made here without asking - the two agree because the
    // shape is written down in both places and checked by use.
    const TAG_BRUSH: usize = 0x0400_0000;
    (TAG_BRUSH | (GetSysColor(index) as usize & 0xFF_FFFF)) as Handle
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

/// A thread's desktop. There are no desktop objects here - one screen,
/// no window stations, nothing to switch between - so there is no handle
/// to give, and the call fails rather than invent one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadDesktop(_thread: u32) -> Handle {
    crate::fail(crate::ERROR_NOT_SUPPORTED);
    core::ptr::null_mut()
}

/// About a desktop or window station. No handle to either exists here
/// (see above), so whatever is passed is not one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetUserObjectInformationA(
    _object: Handle, _index: i32, _into: *mut u8, _size: u32, _needed: *mut u32,
) -> i32 {
    crate::fail(crate::ERROR_INVALID_HANDLE);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetActiveWindow(window: Handle) -> Handle {
    window
}

#[unsafe(no_mangle)]
pub extern "win64" fn FindWindowA(
    _class: *const u8, _title: *const u8,
) -> Handle {
    core::ptr::null_mut()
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
        if window_index(window).is_none() {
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
        let Some(i) = window_index(window) else {
            crate::fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        if placement.is_null() || (placement as *const u32).read_unaligned() != 44 {
            crate::fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let get = |n: usize| (placement.add(4 * n) as *const i32).read_unaligned();
        let (show, l, t, r, b) = (get(2), get(7), get(8), get(9), get(10));
        if r > l && b > t {
            crate::set_window_pos(i, l, t, r - l, b - t,
                                  crate::SWP_NOMOVE | crate::SWP_NOZORDER | crate::SWP_NOACTIVATE);
        }
        crate::ShowWindow(window, show);
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetMessageTime() -> i32 {
    unsafe { GetTickCount() as i32 }
}

/// Whether anything is waiting. Something always might be, and a
/// program that believes "nothing" will sleep instead of polling -
/// which on this system means it stops hearing.
#[unsafe(no_mangle)]
pub extern "win64" fn GetQueueStatus(_flags: u32) -> u32 {
    0x0001_0001
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetKeyboardLayout(_thread: u32) -> Handle {
    0x0409 as Handle  // US English, which is the only layout here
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

// ---- window words ----------------------------------------------------
//
// What a program keeps in a window and asks for back, by index: its own
// pointer (GWLP_USERDATA), the style it was made with, its id, and the
// extra bytes a class asks for (a positive index is an offset into
// them). Each index has its own place. There was one slot for all of
// them once, and PuTTY - which keeps its state in GWLP_USERDATA and
// reads and rewrites GWL_STYLE when its window is resized - had its
// state pointer replaced by a style.

const GWLP_WNDPROC: i32 = -4;
const GWLP_HINSTANCE: i32 = -6;
const GWLP_ID: i32 = -12;
const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;
const GWLP_USERDATA: i32 = -21;
/// Extra bytes kept per window, as eight-byte words. Windows allows a
/// class up to 40 bytes of them.
const EXTRA_WORDS: usize = 5;
const NAMED: usize = 5;
const WORDS: usize = NAMED + EXTRA_WORDS;

static WINDOW_WORDS: [[AtomicIsize; WORDS]; crate::MAX_WINDOWS] =
    [const { [const { AtomicIsize::new(0) }; WORDS] }; crate::MAX_WINDOWS];

/// Where an index lives, or None for one this system does not keep.
/// GWLP_WNDPROC is not here: the procedure is the one dispatch calls.
fn word_slot(index: i32) -> Option<usize> {
    match index {
        GWLP_USERDATA => Some(0),
        GWL_STYLE => Some(1),
        GWL_EXSTYLE => Some(2),
        GWLP_ID => Some(3),
        GWLP_HINSTANCE => Some(4),
        // A positive index is a byte offset into the extra bytes. Every
        // program seen keeps whole, aligned words there.
        n if n >= 0 && (n as usize) % 8 == 0 && (n as usize) / 8 < EXTRA_WORDS =>
            Some(NAMED + n as usize / 8),
        _ => None,
    }
}

/// A new window starts with what it was made with and nothing else:
/// the place may have held a window that was destroyed.
pub(crate) fn window_words_made(i: usize, style: u32, extended: u32, id: usize, instance: usize) {
    if i >= crate::MAX_WINDOWS {
        return;
    }
    for w in &WINDOW_WORDS[i] {
        w.store(0, Ordering::Relaxed);
    }
    WINDOW_WORDS[i][1].store(style as i32 as isize, Ordering::Relaxed);
    WINDOW_WORDS[i][2].store(extended as i32 as isize, Ordering::Relaxed);
    WINDOW_WORDS[i][3].store(id as isize, Ordering::Relaxed);
    WINDOW_WORDS[i][4].store(instance as isize, Ordering::Relaxed);
}

/// A window's style word, set by the window system itself: WS_VISIBLE
/// follows the window onto and off the glass.
pub(crate) fn set_style_word(i: usize, style: u32) {
    if i < crate::MAX_WINDOWS {
        WINDOW_WORDS[i][1].store(style as i32 as isize, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongPtrA(window: Handle, index: i32) -> isize {
    let Some(i) = window_index(window) else { return 0 };
    if i >= crate::MAX_WINDOWS {
        return 0;
    }
    if index == GWLP_WNDPROC {
        return unsafe { (&raw const crate::WINDOW_PROCS as *const usize).add(i).read() as isize };
    }
    match word_slot(index) {
        Some(s) => WINDOW_WORDS[i][s].load(Ordering::Relaxed),
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongPtrA(window: Handle, index: i32, value: isize) -> isize {
    let Some(i) = window_index(window) else { return 0 };
    if i >= crate::MAX_WINDOWS {
        return 0;
    }
    if index == GWLP_WNDPROC {
        // Subclassing: the new procedure is the one dispatch calls, and
        // the old one is given back for the new one to pass things on to.
        unsafe {
            let at = (&raw mut crate::WINDOW_PROCS as *mut usize).add(i);
            let old = at.read();
            if value != 0 {
                at.write(value as usize);
            }
            return old as isize;
        }
    }
    match word_slot(index) {
        Some(s) => WINDOW_WORDS[i][s].swap(value, Ordering::Relaxed),
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongA(window: Handle, index: i32) -> i32 {
    GetWindowLongPtrA(window, index) as i32
}

/// The 32-bit form; styles are sign-extended into the place, as Windows
/// keeps them.
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongA(window: Handle, index: i32, value: i32) -> i32 {
    SetWindowLongPtrA(window, index, value as isize) as i32
}

/// The wide forms. A window's words are numbers and pointers, not text,
/// so there is nothing for the character width to change: these are the
/// narrow ones under the other name. DXVK reads and rewrites a window's
/// `GWL_STYLE` and `GWL_EXSTYLE` through `GetWindowLongW` and
/// `SetWindowLongW` when it takes the window fullscreen and back.
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongPtrW(window: Handle, index: i32) -> isize {
    GetWindowLongPtrA(window, index)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize {
    SetWindowLongPtrA(window, index, value)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongW(window: Handle, index: i32) -> i32 {
    GetWindowLongPtrA(window, index) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongW(window: Handle, index: i32, value: i32) -> i32 {
    SetWindowLongPtrA(window, index, value as isize) as i32
}

/// A top-level window's menu is the handle it was made with - the place
/// `CreateWindowEx` keeps as the id, since for a child that argument is
/// the id and for a top-level window it is the menu. A child has no
/// menu. Nothing draws a menu bar here (see the menus above), which is
/// why `AdjustWindowRectEx` below leaves room for none either way.
#[unsafe(no_mangle)]
pub extern "win64" fn GetMenu(window: Handle) -> Handle {
    const WS_CHILD: isize = 0x4000_0000;
    if window_index(window).is_none() {
        return core::ptr::null_mut();
    }
    if GetWindowLongPtrA(window, GWL_STYLE) & WS_CHILD != 0 {
        return core::ptr::null_mut();
    }
    GetWindowLongPtrA(window, GWLP_ID) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetClassLongPtrA(
    _window: Handle, _index: i32, _value: isize,
) -> isize {
    0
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

/// A raised or sunken edge, as the one-pixel line this system draws
/// everything else with.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawEdge(
    dc: Handle, rect: *mut i32, _edge: u32, _flags: u32,
) -> i32 {
    unsafe {
        if rect.is_null() {
            return 0;
        }
        let l = rect.read_unaligned();
        let t = rect.add(1).read_unaligned();
        let r = rect.add(2).read_unaligned();
        let b = rect.add(3).read_unaligned();
        dialog::outline(dc, l, t, r - l, b - t, GetSysColor(16));
        1
    }
}

// ---- scroll information ----------------------------------------------
//
// Stored and returned, because a program that sets a range and reads
// back something else lays itself out wrongly. Nothing draws a
// scrollbar; what is kept is the arithmetic.

const MAX_SCROLL: usize = 8;
#[derive(Clone, Copy)]
struct Scroll {
    min: i32,
    max: i32,
    page: u32,
    pos: i32,
}
static mut SCROLLS: [Scroll; MAX_SCROLL] = [Scroll {
    min: 0,
    max: 0,
    page: 0,
    pos: 0,
}; MAX_SCROLL];

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetScrollInfo(
    window: Handle, _bar: i32, info: *const u32, redraw: i32,
) -> i32 {
    unsafe {
        let _ = redraw;
        let Some(i) = window_index(window) else { return 0 };
        if info.is_null() || i >= MAX_SCROLL {
            return 0;
        }
        // SCROLLINFO: cbSize, fMask, nMin, nMax, nPage, nPos, nTrackPos
        let mask = info.add(1).read_unaligned();
        let at = (&raw mut SCROLLS as *mut Scroll).add(i);
        if mask & 1 != 0 {
            // SIF_RANGE
            (*at).min = info.add(2).read_unaligned() as i32;
            (*at).max = info.add(3).read_unaligned() as i32;
        }
        if mask & 2 != 0 {
            // SIF_PAGE
            (*at).page = info.add(4).read_unaligned();
        }
        if mask & 4 != 0 {
            // SIF_POS
            (*at).pos = info.add(5).read_unaligned() as i32;
        }
        (*at).pos
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetScrollInfo(
    window: Handle, _bar: i32, info: *mut u32,
) -> i32 {
    unsafe {
        let Some(i) = window_index(window) else { return 0 };
        if info.is_null() || i >= MAX_SCROLL {
            return 0;
        }
        let s = (&raw const SCROLLS as *const Scroll).add(i).read();
        info.add(2).write_unaligned(s.min as u32);
        info.add(3).write_unaligned(s.max as u32);
        info.add(4).write_unaligned(s.page);
        info.add(5).write_unaligned(s.pos as u32);
        info.add(6).write_unaligned(s.pos as u32);
        1
    }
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

/// `NONCLIENTMETRICS`, at either width: the metrics the window frame is
/// drawn with, and five fonts. The sizes come from `GetSystemMetrics`,
/// so the two agree - a border of one, scroll bars of sixteen, and no
/// caption or menu bar, because a window here has neither. Each font is
/// the default font (no face name, no height: whatever the system
/// draws with), described as what it is - fixed pitch, normal weight.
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
        let put_font = |at: usize| {
            put_u32(into, at + 16, 400);       // lfWeight
            into.add(at + 27).write(0x31);     // lfPitchAndFamily: FIXED_PITCH | FF_MODERN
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
