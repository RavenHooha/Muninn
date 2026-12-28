//! Sessions: more than one terminal on one machine.
//!
//! Session 0 is the kernel console in `screen.rs`, the one that
//! existed before any of this. Sessions 1.. are canvases - full
//! `Screen`s drawn over heap pages the GPU also samples - each with a
//! shell thread of its own. A thread binds itself to a terminal
//! (`thread::set_terminal`) and from then on everything it prints
//! lands on that canvas; everything else in the kernel keeps printing
//! to the console exactly as before, because an unbound thread is
//! terminal 0.
//!
//! Input runs the other way: the compositor, which owns stacking and
//! therefore focus, pumps keys into the focused pane's session queue,
//! and each shell drains only its own. Before the desktop is resident
//! the console shell reads the hardware directly, as it always did -
//! the queues only mean something once something routes into them.
//!
//! Closing a pane does not end its session: the shell thread parks on
//! its queue and the canvas keeps its text, so opening a new pane on
//! that session is reattachment, not rebirth.

use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::lock::Mutex;

/// Sessions beyond the console. Their surfaces are carved and mapped
/// when the channel's memory is laid out, so the count is fixed then.
pub const EXTRA: usize = 2;

/// The canvases. None until the GPU layout carves a surface and
/// `adopt` wraps it in a Screen.
static CANVAS: [Mutex<Option<crate::screen::Screen>>; EXTRA] =
    [const { Mutex::new(None) }; EXTRA];

/// Damage, one counter per canvas: bumped after every write, read by
/// the compositor's pacing the way the console's GENERATION is.
pub static GEN: [AtomicU64; EXTRA] =
    [const { AtomicU64::new(0) }; EXTRA];

/// Whether a shell thread has been spawned for the session. Shells
/// never exit; a session once opened stays alive to be reattached.
static LIVE: [AtomicBool; EXTRA] = [const { AtomicBool::new(false) }; EXTRA];

/// Typed-ahead keys. Index 0 is the console's queue, used only while
/// the desktop routes input; 1.. belong to the sessions.
static KEYS: [Mutex<VecDeque<char>>; 1 + EXTRA] =
    [const { Mutex::new(VecDeque::new()) }; 1 + EXTRA];

/// Wraps a carved surface in a Screen and makes the session real.
/// `fb` is the GPU-visible heap buffer, leaked by the caller; the
/// info is the console's own with the length swapped, so the pixel
/// format - and therefore the glyph path - is identical.
pub fn adopt(i: usize, fb: &'static mut [u8]) {
    let Some(mut info) = crate::screen::console_info() else { return };
    info.byte_len = fb.len();
    if i < EXTRA {
        let mut canvas = crate::screen::Screen::new(fb, info);
        // Its memory is there already, so there is one from its first
        // character - no waiting, unlike the console.
        canvas.start_remembering();
        *CANVAS[i].lock() = Some(canvas);
    }
}

/// Whether the session has a canvas to draw on.
pub fn ready(i: usize) -> bool {
    i < EXTRA && CANVAS[i].lock().is_some()
}

pub fn live(i: usize) -> bool {
    i < EXTRA && LIVE[i].load(Ordering::Acquire)
}

pub fn set_live(i: usize) {
    if i < EXTRA {
        LIVE[i].store(true, Ordering::Release);
    }
}

/// Where the current thread's prints land. The console path is the
/// one that existed before sessions; the canvas path is a plain lock,
/// a write and a damage bump.
pub fn print(args: core::fmt::Arguments) {
    let t = crate::thread::terminal() as usize;
    if t == 0 || t > EXTRA {
        crate::screen::_print(args);
        return;
    }
    if let Some(s) = CANVAS[t - 1].lock().as_mut() {
        use core::fmt::Write;
        let _ = s.write_fmt(args);
        GEN[t - 1].fetch_add(1, Ordering::Release);
    }
}

/// The shell's one editing need, routed the same way.
pub fn backspace() {
    let t = crate::thread::terminal() as usize;
    if t == 0 || t > EXTRA {
        crate::screen::backspace();
        return;
    }
    if let Some(s) = CANVAS[t - 1].lock().as_mut() {
        s.backspace();
        GEN[t - 1].fetch_add(1, Ordering::Release);
    }
}

/// Reshapes a session's canvas to its pane. The shell writing into
/// it finds out by wrapping sooner, which is all a terminal needs to
/// know about its window.
pub fn resize(i: usize, w: usize, h: usize) -> bool {
    if i >= EXTRA {
        return false;
    }
    let moved = match CANVAS[i].lock().as_mut() {
        Some(s) => s.resize(w, h),
        None => false,
    };
    if moved {
        GEN[i].fetch_add(1, Ordering::Release);
    }
    moved
}

/// Moves a session's view through its scrollback.
pub fn scroll(i: usize, delta: i32) -> bool {
    if i >= EXTRA {
        return false;
    }
    let moved = match CANVAS[i].lock().as_mut() {
        Some(s) => s.scroll_view(delta),
        None => false,
    };
    if moved {
        GEN[i].fetch_add(1, Ordering::Release);
    }
    moved
}

/// Where a session's text currently ends - see
/// `screen::view_bottom`.
pub fn view_bottom(i: usize) -> Option<usize> {
    if i >= EXTRA {
        return None;
    }
    let held = CANVAS[i].try_lock()?;
    held.as_ref().map(|s| s.cursor_bottom())
}

/// A key for a session, pushed by whoever owns focus.
pub fn push(session: usize, c: char) {
    if let Some(q) = KEYS.get(session) {
        let mut q = q.lock();
        // Bounded: a queue nobody drains must not become the heap's
        // problem.
        if q.len() < 256 {
            q.push_back(c);
        }
    }
}

/// The next key for a session. The console falls back to reading the
/// hardware itself until the desktop routes input - which is also
/// every boot that never starts a desktop, the emulator included.
pub fn key(session: usize) -> Option<char> {
    if session == 0 && !crate::commands::desktop_routes_input() {
        return crate::input::key();
    }
    KEYS.get(session)?.lock().pop_front()
}
