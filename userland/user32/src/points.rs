//! Points between windows, and which window a point is in.
//!
//! A top-level window's own corner is where its coordinates start (see
//! `GetWindowRect`), so "the screen" is the window's own pixels, and only a
//! child's place in its parent is ever added or taken away.

use crate::wm::{self, WS_CHILD, WS_DISABLED, WS_VISIBLE};
use crate::{fail, Handle, Rect, ERROR_INVALID_WINDOW_HANDLE};

/// Where a window's corner is; the screen's own for no window.
fn origin(window: Handle) -> Option<(i32, i32)> {
    if window.is_null() || window == crate::DESKTOP {
        return Some((0, 0));
    }
    let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    // Says ERROR_INVALID_WINDOW_HANDLE itself.
    (unsafe { crate::GetWindowRect(window, &mut r) } != 0).then_some((r.left, r.top))
}

/// Moves points from one window's coordinates to another's, and says by how
/// much: across in the low half, down in the high.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapWindowPoints(from: Handle, to: Handle, points: *mut [i32; 2], n: u32) -> i32 {
    let (Some(a), Some(b)) = (origin(from), origin(to)) else { return 0 };
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    if !points.is_null() {
        for i in 0..n as usize {
            unsafe {
                let p = points.add(i);
                let [x, y] = p.read_unaligned();
                p.write_unaligned([x + dx, y + dy]);
            }
        }
    }
    // No movement is an answer and not a failure.
    fail(0);
    (dy & 0xFFFF) << 16 | dx & 0xFFFF
}

unsafe fn moved(window: Handle, point: *mut [i32; 2], sign: i32) -> i32 {
    if window.is_null() {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let Some((x, y)) = origin(window) else { return 0 };
    if point.is_null() {
        return 0;
    }
    unsafe {
        let p = point.read_unaligned();
        point.write_unaligned([p[0] + sign * x, p[1] + sign * y]);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ScreenToClient(window: Handle, point: *mut [i32; 2]) -> i32 { unsafe { moved(window, point, -1) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ClientToScreen(window: Handle, point: *mut [i32; 2]) -> i32 { unsafe { moved(window, point, 1) } }

/// The window a point is in: of the one in front, the innermost child there
/// that can be seen and used.
#[unsafe(no_mangle)]
pub extern "win64" fn WindowFromPoint(point: u64) -> Handle {
    let (x, y) = (point as i32, (point >> 32) as i32);
    let mut at = crate::input_window(0);
    if at.is_null() || !inside(at, x, y) {
        return core::ptr::null_mut();
    }
    loop {
        let next = wm::children(at).into_iter()
            .find(|&c| wm::style(c) & (WS_CHILD | WS_VISIBLE | WS_DISABLED) == WS_CHILD | WS_VISIBLE && inside(c, x, y));
        match next {
            Some(c) => at = c,
            None => return at,
        }
    }
}

fn inside(window: Handle, x: i32, y: i32) -> bool {
    let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { crate::GetWindowRect(window, &mut r) != 0 && x >= r.left && x < r.right && y >= r.top && y < r.bottom }
}

/// Puts a window in front of the others and makes it the one in use.
#[unsafe(no_mangle)]
pub extern "win64" fn BringWindowToTop(window: Handle) -> i32 {
    if wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    wm::raise(window);
    if let Some(g) = wm::glass(window).filter(|_| wm::style(window) & WS_VISIBLE != 0) {
        crate::set_active(g);
    }
    1
}
