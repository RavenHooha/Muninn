//! What the keyboard and the pointer did, made into the messages Windows
//! sends for it.
//!
//! The kernel has one keyboard, one pointer and one window in front for
//! the whole machine (kernel/src/desk.rs), and tells each process what
//! concerns it as events: a key going down or coming up, by its scan
//! code; the pointer moving, a button, the wheel, over one of the
//! process's windows or while one of them is in front; a window gaining
//! the front or losing it; the user asking a window to close or giving
//! its pane a size. This file is where an event becomes messages, in two
//! steps, because Windows does it in two.
//!
//! **When it arrives** (`arrived`, called by whichever thread looks for
//! input, one at a time): what Windows does before any window is chosen.
//! The low-level hooks are called, a registered hot key is taken, raw
//! input is recorded for a program that registered for it, and what is
//! left is put - still as the event - in the queue of the thread whose
//! window it is for.
//!
//! **When the thread comes to it** (`cook`, on that thread, as it takes
//! its messages): which window it is for is decided then and not before,
//! because the answer changes with what the thread did about the message
//! before it. A key goes to the window with the focus, as WM_KEYDOWN or
//! WM_KEYUP - or as WM_SYSKEYDOWN and WM_SYSKEYUP while Alt is held and
//! Ctrl is not, for F10, and for every key when no window has the focus
//! and the active one is told instead. The pointer goes to the window
//! that captured it, or to the innermost enabled child under it, which is
//! asked what part of itself that is (WM_NCHITTEST), then to set the
//! cursor (WM_SETCURSOR), then - for a press in a window that is not the
//! active one - whether the press should activate it (WM_MOUSEACTIVATE).
//! The thread's own picture of which keys are down moves when it takes
//! the message (`taken`), which is what `GetKeyState` reads.
//!
//! The parameters are Microsoft's as documented: a key message's lParam
//! is a repeat count of one, the scan code, the extended bit, the context
//! code, the previous state and the transition; a mouse message's wParam
//! is the buttons and Shift and Ctrl held (MK_*), its lParam the place in
//! the window's own coordinates - or, for a part of the window that is
//! not its client area, the hit-test code and the place on the screen.
//! Which of them Windows itself was asked about is in ARCHITECTURE.md.

use crate::keyboard::{self, Keys};
use crate::wm::{self, with, WS_CHILD, WS_DISABLED, WS_VISIBLE};
use crate::{queue, Handle, Msg, Rect};
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_input(what: u64, a: u64, b: u64, c: u64) -> u64;
}

/// `Event::kind`, as kernel/src/desk.rs has them.
const KEY: u8 = 1;
pub(crate) const MOVE: u8 = 2;
pub(crate) const BUTTON: u8 = 3;
pub(crate) const WHEEL: u8 = 4;
const FRONT: u8 = 5;
const CLOSE: u8 = 6;
const SIZE: u8 = 7;
const LEFT: u8 = 8;

/// `Event::flags`: a key or a button came up.
pub(crate) const UP: u16 = 1;
/// The front was gained, and not lost.
const GAINED: u16 = 1;
/// A key going down that was down already.
const REPEAT: u16 = 2;
/// The pointer's doing, told to the process whose window is in front.
const IN_FRONT: u16 = 0x100;

/// `Now::toggles`.
pub(crate) const CAPS_LOCK: u32 = 1;
pub(crate) const NUM_LOCK: u32 = 2;
pub(crate) const SCROLL_LOCK: u32 = 4;

/// One thing that happened, as the kernel tells it. See desk.rs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Event {
    pub kind: u8,
    pub window: u8,
    pub flags: u16,
    pub a: i32,
    pub b: i32,
    pub x: i32,
    pub y: i32,
    pub time: u32,
    pub held: u32,
    pub spare: u32,
}

/// The keyboard and the pointer as they are this instant. See desk.rs.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Now {
    pub down: [u64; 8],
    pub toggles: u32,
    pub buttons: u32,
    pub x: i32,
    pub y: i32,
    /// The kernel's number plus one for the window in front, if it is
    /// this process's; zero for none; all ones for another process's.
    pub front: u32,
    pub clipped: u32,
    pub clip: [i32; 4],
    /// Whether a mouse is attached.
    pub mouse: u32,
}

pub(crate) fn now() -> Now {
    let mut n = Now { down: [0; 8], toggles: 0, buttons: 0, x: 0, y: 0, front: 0, clipped: 0, clip: [0; 4], mouse: 0 };
    unsafe { muninn_input(1, &raw mut n as u64, 0, 0) };
    n
}

/// Asks for one of this process's windows to be the one in front.
pub(crate) fn front(glass: usize) -> bool {
    unsafe { muninn_input(2, glass as u64, 0, 0) == 0 }
}

/// Asks for the pointer wherever it goes, for a window, or gives it up.
pub(crate) fn capture(glass: Option<usize>) {
    unsafe { muninn_input(3, glass.map_or(u64::MAX, |g| g as u64), 0, 0) };
}

/// Puts the pointer somewhere on the screen.
pub(crate) fn warp(x: i32, y: i32) {
    unsafe { muninn_input(4, x as u32 as u64, y as u32 as u64, 0) };
}

/// Keeps the pointer in a rectangle, or lets it go. False when the
/// kernel would not: this process's window is not the one in front.
pub(crate) fn clip(rect: Option<[i32; 4]>) -> bool {
    unsafe { muninn_input(5, rect.as_ref().map_or(0, |r| r.as_ptr() as u64), 0, 0) == 0 }
}

/// Has the pointer not drawn while this process is in front, or drawn.
pub(crate) fn hide(hidden: bool) {
    unsafe { muninn_input(6, hidden as u64, 0, 0) };
}

/// `Msg::private` of an event waiting in a thread's queue to be made a
/// message when the thread comes to it: a key, or the pointer's doing.
pub(crate) const RAW_KEY: u32 = 0x4B45_5921;
pub(crate) const RAW_POINTER: u32 = 0x5054_5221;

/// Where the pointer was on the screen when this process was last told,
/// for the place a message that is not the pointer's own is stamped with.
static POINTER_X: AtomicI32 = AtomicI32::new(0);
static POINTER_Y: AtomicI32 = AtomicI32::new(0);

pub(crate) fn pointer_at() -> (i32, i32) {
    (POINTER_X.load(Ordering::Relaxed), POINTER_Y.load(Ordering::Relaxed))
}

// ---- an event arrives --------------------------------------------------

/// Brings in what the kernel has for this process, each to the thread it
/// is for. One thread at a time: two taking turns could put a key's going
/// down behind its coming up.
pub(crate) fn collect() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    for _ in 0..64 {
        let mut e = Event::default();
        if unsafe { muninn_input(0, &raw mut e as u64, 0, 0) } != 1 {
            break;
        }
        arrived(&e);
    }
    crate::input::rested();
    BUSY.store(false, Ordering::Release);
}

fn arrived(e: &Event) {
    let window = if e.window == 0 { core::ptr::null_mut() } else { wm::handle_of(e.window as usize - 1) };
    match e.kind {
        KEY => key_arrived(e, window),
        MOVE | BUTTON | WHEEL => pointer_arrived(e, window),
        FRONT if !window.is_null() => {
            // The window's own thread makes the change, when it next
            // looks for messages: it is that thread's procedures that are
            // told.
            if let Some(t) = with(|s| s.window(window).map(|w| w.thread)) {
                let gained = (e.flags & GAINED != 0) as usize;
                queue::errand(t, crate::focus::front_errand, (window as usize) << 1 | gained);
            }
        }
        CLOSE if !window.is_null() => {
            queue::post(window, crate::WM_CLOSE, 0, 0);
        }
        SIZE if !window.is_null() => queue::resize_asked(window, e.a, e.b),
        LEFT if !window.is_null() => crate::input::left_all(window),
        _ => {}
    }
}

const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_SYSCHAR: u32 = 0x0106;

/// Whether a key is a system key, and whether Alt is why (the context
/// code): the one rule, applied for the machine when a key arrives - the
/// hooks and raw input are told which message the key makes before any
/// thread has it - and for a thread when it comes to the key.
///
/// A key is a system key while Alt is held and Ctrl is not. Alt itself
/// going down is one; coming up it is one only if no other key went down
/// while it was held, which is Alt pressed for the menu and not for a
/// key. F10 is one whatever is held. `alone` is the note kept of whether
/// Alt has been held by itself, and `was` whether this key was down
/// already.
fn system_key(vk: u8, down: bool, was: bool, alt: bool, ctrl: bool, alone: &mut bool) -> (bool, bool) {
    if vk == keyboard::VK_MENU {
        if down {
            if !was {
                *alone = true;
            }
            (!ctrl, !ctrl)
        } else {
            (core::mem::replace(alone, false) && !ctrl, false)
        }
    } else {
        if down && alt {
            *alone = false;
        }
        if vk == keyboard::VK_F10 { (true, alt) } else { (alt && !ctrl, alt && !ctrl) }
    }
}

fn key_message(down: bool, sys: bool) -> u32 {
    match (down, sys) {
        (true, false) => WM_KEYDOWN,
        (false, false) => WM_KEYUP,
        (true, true) => WM_SYSKEYDOWN,
        (false, true) => WM_SYSKEYUP,
    }
}

fn key_arrived(e: &Event, window: Handle) {
    crate::input::seen_now();
    let scan = e.a as u16;
    let down = e.flags & UP == 0;
    let repeat = e.flags & REPEAT != 0;
    // The keys as this process has been told of them, which is where
    // Num Lock and Shift are read from to say what a keypad key is.
    let (vk, which, alt, ctrl, shift, win, sys) = with(|s| {
        let h = &mut s.held;
        let on = |h: &Keys, k: u8| h[k as usize] & 0x80 != 0;
        let (vk, which) = keyboard::key_of(scan, h[keyboard::VK_NUMLOCK as usize] & 1 != 0, on(h, keyboard::VK_SHIFT));
        let state = (on(h, keyboard::VK_MENU), on(h, keyboard::VK_CONTROL), on(h, keyboard::VK_SHIFT),
                     on(h, keyboard::VK_LWIN) || on(h, keyboard::VK_RWIN));
        let was = on(h, which);
        if vk != 0 {
            keyboard::press(h, vk, which, down);
        }
        let (sys, _) = system_key(vk, down, was, state.0, state.1, &mut s.alt_alone);
        (vk, which, state.0, state.1, state.2, state.3, sys)
    });
    // A scan code the layout has no key for.
    if vk == 0 {
        return;
    }
    if down && !repeat {
        keyboard::pressed(vk);
        keyboard::pressed(which);
    }
    if down && crate::notice::hot_key(vk, alt, ctrl, shift, win, repeat) {
        return;
    }
    let message = key_message(down, sys);
    if crate::hooks::keyboard(which, scan, !down, alt || vk == keyboard::VK_MENU && down, message, e.time) {
        return;
    }
    // A program that registered the keyboard for raw input is told of
    // the key as the keyboard reported it, and with RIDEV_NOLEGACY of
    // nothing else.
    if crate::input::raw_key(scan, vk, !down, message, window) {
        return;
    }
    queue::input(Msg {
        window, message: 0, wparam: scan as usize, lparam: e.flags as isize,
        time: e.time, x: e.x, y: e.y, private: RAW_KEY,
    });
}

/// The message a button makes in a window's client area: which button
/// (0 left, 1 right, 2 middle, 3 and 4 the side ones), and whether it
/// went down (0), came up (1) or went down for the second time of a
/// double click (2). The same less 0x160 is the one for a part of the
/// window that is not its client area.
fn button_message(button: i32, phase: u32) -> u32 {
    match button {
        0..=2 => 0x0201 + button as u32 * 3 + phase,
        _ => 0x020B + phase,
    }
}

const WM_MOUSEMOVE: u32 = 0x0200;
const WM_MOUSEWHEEL: u32 = 0x020A;
/// From a client-area mouse message to the non-client one.
const NC: u32 = 0x0160;

fn button_key(button: i32) -> u8 {
    [keyboard::VK_LBUTTON, keyboard::VK_RBUTTON, keyboard::VK_MBUTTON, keyboard::VK_XBUTTON1, keyboard::VK_XBUTTON2]
        [button.clamp(0, 4) as usize]
}

fn pointer_arrived(e: &Event, window: Handle) {
    crate::input::seen_now();
    // A mouse that moved while the pointer stayed where it was - held at
    // the edge of the screen - is a mouse's motion and no message.
    let stayed = e.kind == MOVE && (e.x, e.y) == pointer_at();
    POINTER_X.store(e.x, Ordering::Relaxed);
    POINTER_Y.store(e.y, Ordering::Relaxed);
    if e.kind == BUTTON {
        let down = e.flags & UP == 0;
        with(|s| keyboard::press(&mut s.held, button_key(e.a), button_key(e.a), down));
        if down {
            keyboard::pressed(button_key(e.a));
        }
    }
    // What a mouse did, for a program that registered for it: told to
    // the process in front wherever the pointer is.
    if e.flags & IN_FRONT != 0 {
        crate::input::raw_pointer(e);
    }
    if window.is_null() || stayed || crate::input::mouse_without_legacy() {
        return;
    }
    let (message, data) = match e.kind {
        MOVE => (WM_MOUSEMOVE, 0),
        WHEEL => (WM_MOUSEWHEEL, (e.a * 120) << 16),
        _ => (button_message(e.a, (e.flags & UP != 0) as u32), if e.a >= 3 { (e.a - 2) << 16 } else { 0 }),
    };
    if crate::hooks::mouse(message, e.x, e.y, data as u32, e.time) {
        return;
    }
    queue::input(Msg {
        window, message: e.kind as u32, wparam: e.a as u32 as usize, lparam: e.flags as isize,
        time: e.time, x: e.x, y: e.y, private: RAW_POINTER,
    });
}

// ---- a thread comes to it ------------------------------------------------

/// Whether an event still waiting could be one of the messages asked
/// for, `first` to `last` (0 and 0 being all): a key one of the key
/// messages, the pointer's doing one of the mouse messages.
pub(crate) fn could_be(m: &Msg, first: u32, last: u32) -> bool {
    if first == 0 && last == 0 {
        return true;
    }
    let overlaps = |a: u32, b: u32| first <= b && last >= a;
    if m.private == RAW_KEY { overlaps(WM_KEYDOWN, WM_SYSKEYUP) } else { overlaps(0x00A0, 0x00AD) || overlaps(0x0200, 0x020E) }
}

/// Makes an event the message it is, now that its thread has come to it.
/// None when it turns out to be for nobody: the window went, or a
/// procedure asked for the press to be eaten.
pub(crate) unsafe fn cook(m: Msg) -> Option<Msg> {
    unsafe { if m.private == RAW_KEY { cook_key(m) } else { cook_pointer(m) } }
}

unsafe fn cook_key(m: Msg) -> Option<Msg> {
    let scan = m.wparam as u16;
    let down = m.lparam as u16 & UP == 0;
    let (vk, target, sys, context, was) = queue::state(|q| {
        let on = |c: &Keys, k: u8| c[k as usize] & 0x80 != 0;
        let c = &mut q.cooked;
        let (vk, which) = keyboard::key_of(scan, c[keyboard::VK_NUMLOCK as usize] & 1 != 0, on(c, keyboard::VK_SHIFT));
        let (alt, ctrl, was) = (on(c, keyboard::VK_MENU), on(c, keyboard::VK_CONTROL), on(c, which));
        keyboard::press(c, vk, which, down);
        let (sys, context) = system_key(vk, down, was, alt, ctrl, &mut q.alt_alone);
        // With no window having the focus the active one is told, of
        // every key as a system key, and that Alt was not what made it so.
        if q.focus == 0 {
            (vk, q.active, true, false, was)
        } else {
            (vk, q.focus, sys, context, was)
        }
    })?;
    let target = if target != 0 { target as Handle } else { m.window };
    if vk == 0 || with(|s| s.window(target).is_none_or(|w| w.thread != wm::this_thread())) {
        return None;
    }
    let message = key_message(down, sys);
    let (code, extended) = keyboard::scan_in_message(scan);
    let lparam = 1 | (code as isize) << 16 | (extended as isize) << 24 | (context as isize) << 29
        | ((was || !down) as isize) << 30 | ((!down) as isize) << 31;
    Some(Msg { window: target, message, wparam: vk as usize, lparam, time: m.time, x: m.x, y: m.y, private: 0 })
}

const WM_SETCURSOR: u32 = 0x0020;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_NCHITTEST: u32 = 0x0084;
const HTCLIENT: isize = 1;
const HTTRANSPARENT: isize = -1;
const MA_ACTIVATEANDEAT: isize = 2;
const MA_NOACTIVATE: isize = 3;
const MA_NOACTIVATEANDEAT: isize = 4;
const CS_DBLCLKS: u32 = 0x0008;

/// A point as a message carries it: x in the low sixteen bits, y in the
/// next.
pub(crate) fn point(x: i32, y: i32) -> isize {
    ((y as u16 as isize) << 16) | x as u16 as isize
}

fn inside(window: Handle, x: i32, y: i32) -> bool {
    let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { crate::GetWindowRect(window, &mut r) != 0 && x >= r.left && x < r.right && y >= r.top && y < r.bottom }
}

/// The innermost child of a window at a place on the screen that can be
/// seen and is not disabled: the window itself when no child is there.
pub(crate) fn window_at(top: Handle, x: i32, y: i32) -> Handle {
    let mut at = top;
    loop {
        let next = wm::children(at).into_iter()
            .find(|&c| wm::style(c) & (WS_CHILD | WS_VISIBLE | WS_DISABLED) == WS_CHILD | WS_VISIBLE && inside(c, x, y));
        match next {
            Some(c) => at = c,
            None => return at,
        }
    }
}

/// The buttons and Shift and Ctrl held, as a mouse message's wParam has
/// them (MK_*).
fn held_with(c: &Keys) -> usize {
    let on = |k: u8, bit: usize| if c[k as usize] & 0x80 != 0 { bit } else { 0 };
    on(keyboard::VK_LBUTTON, 0x01) | on(keyboard::VK_RBUTTON, 0x02) | on(keyboard::VK_SHIFT, 0x04)
        | on(keyboard::VK_CONTROL, 0x08) | on(keyboard::VK_MBUTTON, 0x10)
        | on(keyboard::VK_XBUTTON1, 0x20) | on(keyboard::VK_XBUTTON2, 0x40)
}

/// The buttons and keys held as the thread's messages have got to, for
/// a message that is made out of turn (WM_MOUSEHOVER).
pub(crate) fn held_now() -> usize {
    queue::state(|q| held_with(&q.cooked)).unwrap_or(0)
}

/// How close in time and place a second press must be to the first to
/// be a double click: Windows' defaults, as the build machine's Windows
/// answers (`GetDoubleClickTime`, SM_CXDOUBLECLK and SM_CYDOUBLECLK).
pub(crate) const DOUBLE_CLICK_MS: u32 = 500;
pub(crate) const DOUBLE_CLICK_SPAN: i32 = 4;

unsafe fn cook_pointer(m: Msg) -> Option<Msg> {
    unsafe {
        let (kind, a, up) = (m.message as u8, m.wparam as i32, m.lparam as u16 & UP != 0);
        let (sx, sy) = (m.x, m.y);
        let top = m.window;
        let me = wm::this_thread();
        if with(|s| s.window(top).is_none_or(|w| w.thread != me)) {
            return None;
        }
        let captured = queue::state(|q| q.capture).unwrap_or(0) as Handle;
        let captured = if with(|s| s.window(captured).is_some()) { captured } else { core::ptr::null_mut() };
        // Which window, and which part of it. A window that has the
        // pointer captured is not asked: every place is its client area.
        let (target, hit) = if !captured.is_null() {
            (captured, HTCLIENT)
        } else {
            if wm::style(top) & WS_DISABLED != 0 {
                return None;
            }
            let mut at = window_at(top, sx, sy);
            loop {
                let hit = queue::send(at, WM_NCHITTEST, 0, point(sx, sy), true) as i32 as isize;
                // "Not here: ask what is under me", which for a child is
                // its parent.
                let under = if hit == HTTRANSPARENT && at != top { wm::GetParent(at) } else { core::ptr::null_mut() };
                if under.is_null() {
                    break (at, hit);
                }
                at = under;
            }
        };
        if with(|s| s.window(target).is_none()) {
            return None;
        }
        // The pointer is in this window now, and has left the one it was
        // in, which may have asked to hear of that.
        let was_in = queue::state(|q| core::mem::replace(&mut q.over, target as usize)).unwrap_or(0);
        if was_in != target as usize {
            crate::input::left(was_in as Handle);
        }
        crate::input::moved(sx, sy);

        if kind == WHEEL {
            let held = queue::state(|q| held_with(&q.cooked)).unwrap_or(0);
            return Some(Msg {
                window: target, message: WM_MOUSEWHEEL, wparam: held | ((a * 120) as u16 as usize) << 16,
                lparam: point(sx, sy), time: m.time, x: sx, y: sy, private: 0,
            });
        }
        let client = hit == HTCLIENT;
        let plain = if kind == MOVE { WM_MOUSEMOVE } else { button_message(a, up as u32) };
        let said = if client { plain } else { plain - NC };
        if captured.is_null() {
            queue::send(target, WM_SETCURSOR, target as usize, (hit & 0xFFFF) | (said as isize) << 16, true);
        }
        let mut eaten = false;
        if kind == BUTTON && !up {
            // A press in a window that is not the active one: the window
            // is asked whether the press makes it so, and whether the
            // press is then still a press.
            let root = wm::GetAncestor(target, 2);
            let active = queue::state(|q| q.active).unwrap_or(0) as Handle;
            if root != active || !crate::focus::in_front(root) {
                let answer = queue::send(target, WM_MOUSEACTIVATE, root as usize, (hit & 0xFFFF) | (said as isize) << 16, true);
                // A WS_EX_NOACTIVATE window is not made active by a press
                // whatever it answers: the press is its own, and the keys
                // stay with the window that had them.
                let never = with(|s| s.window(root).is_some_and(|w| w.ex & wm::WS_EX_NOACTIVATE != 0));
                if !never && answer != MA_NOACTIVATE && answer != MA_NOACTIVATEANDEAT {
                    crate::focus::activate(root, crate::focus::WA_CLICKACTIVE, true);
                }
                eaten = answer == MA_ACTIVATEANDEAT || answer == MA_NOACTIVATEANDEAT;
            }
        }
        if with(|s| s.window(target).is_none()) {
            return None;
        }
        // A second press of the same button in the same window, soon
        // after the first and close to it, is a double click - for a
        // window whose class asked to be told of them, and always for a
        // part that is not the client area.
        let class_wants = !client || wm::GetClassLongW(target, -26) & CS_DBLCLKS != 0;
        let (message, held) = queue::state(|q| {
            let mut message = said;
            if kind == BUTTON {
                keyboard::press(&mut q.cooked, button_key(a), button_key(a), !up);
                if !up {
                    let c = q.click;
                    let again = c.0 == said && c.4 == target as usize && m.time.wrapping_sub(c.1) <= DOUBLE_CLICK_MS
                        && (sx - c.2).abs() * 2 <= DOUBLE_CLICK_SPAN && (sy - c.3).abs() * 2 <= DOUBLE_CLICK_SPAN;
                    if again && class_wants {
                        message = said + 2;
                        q.click = (0, 0, 0, 0, 0);
                    } else {
                        q.click = (said, m.time, sx, sy, target as usize);
                    }
                }
            }
            (message, held_with(&q.cooked))
        })?;
        if eaten {
            return None;
        }
        let side = if kind == BUTTON && a >= 3 { ((a - 2) as usize) << 16 } else { 0 };
        let (wparam, lparam) = if client {
            let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            crate::GetWindowRect(target, &mut r);
            (held | side, point(sx - r.left, sy - r.top))
        } else {
            ((hit & 0xFFFF) as usize | side, point(sx, sy))
        };
        Some(Msg { window: target, message, wparam, lparam, time: m.time, x: sx, y: sy, private: 0 })
    }
}

/// An input message leaves the thread's queue for the program: the
/// thread's keys are as the message says from now.
pub(crate) fn taken(keys: &mut Keys, m: &Msg) {
    match m.message {
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let (code, extended) = ((m.lparam >> 16) as u8, m.lparam & (1 << 24) != 0);
            let scan = match (code, extended) {
                (0x45, true) => 0x45,
                (0x45, false) => keyboard::SCAN_PAUSE,
                (c, true) => 0xE000 | c as u16,
                (c, false) => c as u16,
            };
            let vk = m.wparam as u8;
            let which = match vk {
                keyboard::VK_SHIFT | keyboard::VK_CONTROL | keyboard::VK_MENU => keyboard::key_of(scan, false, false).1,
                _ => vk,
            };
            keyboard::press(keys, vk, which, m.message & 1 == 0);
        }
        0x00A1..=0x00A9 | 0x00AB..=0x00AD | 0x0201..=0x0209 | 0x020B..=0x020D => {
            let k = (if m.message < 0x0200 { m.message + NC } else { m.message }) - 0x0200;
            let (button, phase) = if k >= 0xB { (2 + (m.wparam >> 16 & 3) as i32, k - 0xB) } else { ((k as i32 - 1) / 3, (k - 1) % 3) };
            keyboard::press(keys, button_key(button), button_key(button), phase != 1);
        }
        _ => {}
    }
}

/// `TranslateMessage`: a key going down that types a character posts
/// the character - WM_CHAR, or WM_SYSCHAR for a system key - to the same
/// window, with the key's own lParam, for the thread to take next. What
/// is held is the thread's keys as of the message, which is the key
/// itself. Nonzero for any of the four key messages, as Windows answers.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TranslateMessage(msg: *const Msg) -> i32 {
    if msg.is_null() {
        return 0;
    }
    let m = unsafe { msg.read_unaligned() };
    match m.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let on = |k: &Keys, key: u8| k[key as usize] & 0x80 != 0;
            let c = queue::keys(|k| {
                keyboard::character(m.wparam as u8, on(k, keyboard::VK_SHIFT), on(k, keyboard::VK_CONTROL),
                                    on(k, keyboard::VK_MENU), k[keyboard::VK_CAPITAL as usize] & 1 != 0)
            }).flatten();
            if let Some(c) = c {
                let message = if m.message == WM_KEYDOWN { WM_CHAR } else { WM_SYSCHAR };
                queue::post(m.window, message, c as usize, m.lparam);
            }
            1
        }
        WM_KEYUP | WM_SYSKEYUP => 1,
        _ => 0,
    }
}
