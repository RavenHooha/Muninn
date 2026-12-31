//! Which window is active, which has the keyboard, and which has the
//! pointer: the state Windows keeps for each thread, and the messages it
//! sends when that changes.
//!
//! A thread has an active window - a top-level one - and a focus window,
//! which is the active one or a child of it and is where keys go. The
//! machine has one window in front, which is the kernel's to say
//! (kernel/src/desk.rs): its thread is the one whose keys arrive, and its
//! process is the active application.
//!
//! The messages, in the order Windows sends them:
//!
//! - A window becoming active while another of the thread's was: the old
//!   one hears WM_NCACTIVATE (FALSE) and WM_ACTIVATE (WA_INACTIVE); the
//!   new one WM_NCACTIVATE (TRUE) and WM_ACTIVATE (WA_ACTIVE, or
//!   WA_CLICKACTIVE for a press of a button). `DefWindowProc` answers
//!   WM_ACTIVATE by giving the window the focus, which is when the old
//!   focus hears WM_KILLFOCUS and the new WM_SETFOCUS.
//! - The process coming to the front: every top-level window of it hears
//!   WM_ACTIVATEAPP (TRUE) before the window's own WM_NCACTIVATE.
//! - The process losing the front: the active window hears WM_NCACTIVATE
//!   (FALSE) and WM_ACTIVATE (WA_INACTIVE), every top-level window
//!   WM_ACTIVATEAPP (FALSE), and the focus window WM_KILLFOCUS; the
//!   thread then has no active window and no focus, as `GetActiveWindow`
//!   and `GetFocus` say on Windows of a program in the background. Coming
//!   back, the window the kernel names is made active again.
//! - A window with the pointer captured that loses it hears
//!   WM_CAPTURECHANGED.
//!
//! This order is Microsoft's documentation and what its tools show of a
//! window being shown, clicked and closed; it could not be asked of the
//! build machine's Windows, where putting a window up is not allowed.
//!
//! Nothing here stops a program taking the front: `SetForegroundWindow`
//! refuses nobody, where Windows would make a program in the background
//! flash its button instead.

use crate::queue;
use crate::wm::{self, as_handle, this_thread, with, WS_CHILD, WS_DISABLED, WS_VISIBLE};
use crate::{fail, Handle};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_ACTIVATEAPP: u32 = 0x001C;
const WM_NCACTIVATE: u32 = 0x0086;
const WM_CAPTURECHANGED: u32 = 0x0215;

const WA_INACTIVE: usize = 0;
pub(crate) const WA_ACTIVE: usize = 1;
pub(crate) const WA_CLICKACTIVE: usize = 2;

/// This process's window that the kernel has in front, or none.
static FRONT: AtomicUsize = AtomicUsize::new(0);
/// This process is the active application: it has been told so with
/// WM_ACTIVATEAPP and not told otherwise since.
static APP: AtomicBool = AtomicBool::new(false);

/// Whether a window of this process is the one in front.
pub(crate) fn in_front(window: Handle) -> bool {
    FRONT.load(Ordering::Acquire) == window as usize
}

fn mine(window: Handle) -> bool {
    with(|s| s.window(window).is_some_and(|w| w.thread == this_thread()))
}

/// This process's top-level windows, for WM_ACTIVATEAPP.
fn tell_all(active: bool) {
    let all: alloc::vec::Vec<u32> = with(|s| {
        s.all().filter(|w| w.style & WS_CHILD == 0 && !w.message_only).map(|w| w.handle).collect()
    });
    for h in all {
        queue::send(as_handle(h), WM_ACTIVATEAPP, active as usize, 0, true);
    }
}

/// Makes a top-level window of this thread its active one, and - when
/// `front` is asked or this process already has the front - the window
/// in front of the machine. `how` is WM_ACTIVATE's: WA_ACTIVE or
/// WA_CLICKACTIVE.
pub(crate) unsafe fn activate(window: Handle, how: usize, front: bool) -> bool {
    if !mine(window) || wm::style(window) & WS_CHILD != 0 {
        return false;
    }
    let was = queue::state(|q| q.active).unwrap_or(0) as Handle;
    let glass = wm::glass(window);
    let take = (front || APP.load(Ordering::Acquire)) && glass.is_some();
    if was == window && (!take || in_front(window)) {
        return true;
    }
    if !was.is_null() && was != window {
        queue::send(was, WM_NCACTIVATE, 0, window as isize, true);
        queue::send(was, WM_ACTIVATE, WA_INACTIVE, window as isize, true);
    }
    if take && crate::events::front(glass.unwrap_or(0)) {
        FRONT.store(window as usize, Ordering::Release);
        if !APP.swap(true, Ordering::AcqRel) {
            came_to_front();
            tell_all(true);
        }
    }
    if was != window && mine(window) {
        queue::state(|q| q.active = window as usize);
        wm::raise(window);
        crate::notice::window_did(crate::notice::EVENT_SYSTEM_FOREGROUND, window);
        queue::send(window, WM_NCACTIVATE, 1, was as isize, true);
        queue::send(window, WM_ACTIVATE, how, was as isize, true);
    }
    true
}

/// The keys held are the machine's from now: a thread that was not told
/// of what went down and came up while another program had the keyboard
/// does not go on believing Alt is held because it was when it left.
fn came_to_front() {
    with(|s| {
        crate::keyboard::as_now(&mut s.held);
        s.alt_alone = false;
    });
    queue::state(|q| {
        crate::keyboard::as_now(&mut q.keys);
        q.cooked = q.keys;
        q.alt_alone = false;
    });
}

/// The thread's active window stops being active with nothing of the
/// thread's taking its place, and the process stops being the active
/// application if that window was the one in front.
unsafe fn deactivate(window: Handle) {
    queue::send(window, WM_NCACTIVATE, 0, 0, true);
    queue::send(window, WM_ACTIVATE, WA_INACTIVE, 0, true);
    if FRONT.compare_exchange(window as usize, 0, Ordering::AcqRel, Ordering::Acquire).is_ok()
        && APP.swap(false, Ordering::AcqRel)
    {
        tell_all(false);
    }
    let (focus, captured) = queue::state(|q| {
        q.active = 0;
        (core::mem::take(&mut q.focus), core::mem::take(&mut q.capture))
    }).unwrap_or((0, 0));
    if focus != 0 {
        queue::send(focus as Handle, WM_KILLFOCUS, 0, 0, true);
    }
    if captured != 0 {
        crate::events::capture(None);
        queue::send(captured as Handle, WM_CAPTURECHANGED, 0, 0, true);
    }
}

/// What the kernel said of the front, done by the window's thread when
/// it next looks for messages: the window's handle, shifted up one, and
/// whether it gained the front in the low bit.
pub(crate) unsafe fn front_errand(data: usize) {
    unsafe {
        let (window, gained) = ((data >> 1) as Handle, data & 1 != 0);
        let Some(glass) = wm::glass(window) else { return };
        // What the kernel says now, and not what it said then: a front
        // lost and gained again before this thread looked is no change.
        let is = crate::events::now().front as usize == glass + 1;
        if gained && is {
            if !in_front(window) || queue::state(|q| q.active).unwrap_or(0) != window as usize {
                FRONT.store(window as usize, Ordering::Release);
                if !APP.swap(true, Ordering::AcqRel) {
                    came_to_front();
                    tell_all(true);
                }
                activate(window, WA_ACTIVE, true);
            }
        } else if !gained && !is && in_front(window) {
            if queue::state(|q| q.active).unwrap_or(0) == window as usize {
                deactivate(window);
            } else {
                FRONT.store(0, Ordering::Release);
                if APP.swap(false, Ordering::AcqRel) {
                    tell_all(false);
                }
            }
        }
    }
}

/// A window is being hidden or destroyed. What it had - the pointer, the
/// focus, being active - goes: the focus to its parent if it has one,
/// and being active to its owner or the thread's next window that can be
/// seen, or to nothing.
pub(crate) unsafe fn leaving(window: Handle) {
    unsafe {
        let (active, focus, captured) = match queue::state(|q| (q.active, q.focus, q.capture)) {
            Some(v) => (v.0 as Handle, v.1 as Handle, v.2 as Handle),
            None => return,
        };
        let within = |h: Handle| !h.is_null() && (h == window || with(|s| s.is_child(window, h)));
        if within(captured) {
            ReleaseCapture();
        }
        let child = wm::style(window) & WS_CHILD != 0;
        if child && within(focus) {
            set_focus(wm::GetParent(window));
        }
        if active != window {
            return;
        }
        let owner = wm::GetWindow(window, 4);
        let usable = |h: Handle| {
            !h.is_null() && h != window && mine(h)
                && wm::style(h) & (WS_VISIBLE | WS_DISABLED | WS_CHILD) == WS_VISIBLE
        };
        let next = if usable(owner) { owner } else {
            let all: alloc::vec::Vec<u32> = with(|s| s.top_down());
            all.into_iter().map(as_handle).find(|&h| usable(h)).unwrap_or(null_mut())
        };
        if next.is_null() {
            deactivate(window);
        } else {
            activate(next, WA_ACTIVE, in_front(window));
        }
    }
}

/// Gives a window of this thread the keyboard, or with no window takes
/// it from whichever has it. The window that had it.
pub(crate) unsafe fn set_focus(window: Handle) -> Handle {
    unsafe {
        let was = queue::state(|q| q.focus).unwrap_or(0) as Handle;
        if window.is_null() {
            if !was.is_null() {
                queue::state(|q| q.focus = 0);
                queue::send(was, WM_KILLFOCUS, 0, 0, true);
            }
            return was;
        }
        // The window that holds it is made active first, if it is not.
        let root = wm::GetAncestor(window, 2);
        if queue::state(|q| q.active).unwrap_or(0) as Handle != root {
            activate(root, WA_ACTIVE, false);
            if queue::state(|q| q.active).unwrap_or(0) as Handle != root {
                return was;
            }
        }
        let was = queue::state(|q| q.focus).unwrap_or(0) as Handle;
        if was == window {
            return was;
        }
        queue::state(|q| q.focus = window as usize);
        if !was.is_null() {
            queue::send(was, WM_KILLFOCUS, window as usize, 0, true);
        }
        // Unless the window that lost it gave it to another on hearing.
        if queue::state(|q| q.focus).unwrap_or(0) == window as usize {
            crate::notice::window_did(crate::notice::EVENT_OBJECT_FOCUS, window);
            queue::send(window, WM_SETFOCUS, was as usize, 0, true);
        }
        was
    }
}

/// The window of this thread that keys go to, or none. In a dialog that
/// is the control the dialog manager has the focus on.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFocus() -> Handle {
    let focus = queue::state(|q| q.focus).unwrap_or(0) as Handle;
    if let Some(control) = crate::dialog::focus_control(focus) {
        return control;
    }
    focus
}

/// Gives a window the keyboard; it is this thread's, and neither it nor
/// anything it is in is disabled. The window that had the keyboard, or
/// none - which is also the answer when the call is refused.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetFocus(window: Handle) -> Handle {
    unsafe {
        if crate::dialog::set_focus_control(window) {
            return GetFocus();
        }
        if window.is_null() {
            return set_focus(window);
        }
        let ok = with(|s| {
            let mut h = window;
            loop {
                match s.window(h) {
                    Some(w) if w.thread != this_thread() => return Err(wm::ERROR_ACCESS_DENIED),
                    Some(w) if w.style & WS_DISABLED != 0 => return Err(0),
                    Some(w) if w.style & WS_CHILD != 0 && w.parent != 0 => h = as_handle(w.parent),
                    Some(_) => return Ok(()),
                    None => return Err(crate::ERROR_INVALID_WINDOW_HANDLE),
                }
            }
        });
        match ok {
            Ok(()) => set_focus(window),
            Err(code) => {
                if code != 0 {
                    fail(code);
                }
                null_mut()
            }
        }
    }
}

/// The active window of this thread, or none.
#[unsafe(no_mangle)]
pub extern "win64" fn GetActiveWindow() -> Handle {
    queue::state(|q| q.active).unwrap_or(0) as Handle
}

/// Makes a top-level window of this thread its active one. It comes to
/// the front of the machine only if this program is there already, as
/// Windows documents. The window that was active.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetActiveWindow(window: Handle) -> Handle {
    unsafe {
        let was = GetActiveWindow();
        if window.is_null() || !mine(window) || wm::style(window) & (WS_CHILD | WS_DISABLED) != 0 {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return null_mut();
        }
        activate(window, WA_ACTIVE, false);
        was
    }
}

/// The window in front, if it is one of this process's. Another
/// process's is not known by a handle here, and is answered as none -
/// which Windows also answers, for the moment a window is losing the
/// front.
#[unsafe(no_mangle)]
pub extern "win64" fn GetForegroundWindow() -> Handle {
    FRONT.load(Ordering::Acquire) as Handle
}

/// Brings a window's thread to the front and makes the window active.
/// Nobody is refused; see the top of the file.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetForegroundWindow(window: Handle) -> i32 {
    unsafe {
        let Some((thread, glass)) = with(|s| s.window(window).map(|w| (w.thread, w.glass))) else {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        let root = wm::GetAncestor(window, 2);
        if thread == this_thread() {
            return activate(root, WA_ACTIVE, true) as i32;
        }
        // Another thread's: the kernel is asked now, and the thread
        // tells its windows when it hears that it has the front.
        match glass.or_else(|| wm::glass(root)) {
            Some(g) => crate::events::front(g) as i32,
            None => 0,
        }
    }
}

/// Lets another process take the front. Every process here may already,
/// so the permission asked for is one the process has.
#[unsafe(no_mangle)]
pub extern "win64" fn AllowSetForegroundWindow(_process: u32) -> i32 {
    1
}

/// Has a window of this thread get the pointer's messages wherever the
/// pointer goes. The window that had it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetCapture(window: Handle) -> Handle {
    unsafe {
        if !mine(window) {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            return null_mut();
        }
        let was = queue::state(|q| core::mem::replace(&mut q.capture, window as usize)).unwrap_or(0) as Handle;
        crate::events::capture(wm::glass(wm::GetAncestor(window, 2)));
        if !was.is_null() && was != window {
            queue::send(was, WM_CAPTURECHANGED, 0, window as isize, true);
        }
        was
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCapture() -> Handle {
    queue::state(|q| q.capture).unwrap_or(0) as Handle
}

/// Gives the pointer back to whichever window it is over.
#[unsafe(no_mangle)]
pub extern "win64" fn ReleaseCapture() -> i32 {
    let was = queue::state(|q| core::mem::take(&mut q.capture)).unwrap_or(0) as Handle;
    if !was.is_null() {
        crate::events::capture(None);
        queue::send(was, WM_CAPTURECHANGED, 0, 0, true);
    }
    1
}
