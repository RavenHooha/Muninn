//! Points between windows, and which window a point is in.
//!
//! A window's own corner is where its coordinates start, and where that
//! corner is on the screen is `GetWindowRect`'s to say: a top-level
//! window where the kernel has it, a child past everything it is in.

use crate::wm::{self, WS_VISIBLE};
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

/// The window a point of the screen is in: of this program's top-level
/// windows that can be seen, the one on top there, and in it the
/// innermost child that can be seen and used. Another program's window is
/// not known by a handle here, and a point in one answers none.
#[unsafe(no_mangle)]
pub extern "win64" fn WindowFromPoint(point: u64) -> Handle {
    let (x, y) = (point as i32, (point >> 32) as i32);
    let tops: alloc::vec::Vec<u32> = wm::with(|s| s.top_down());
    tops.into_iter().map(wm::as_handle)
        .find(|&h| wm::style(h) & WS_VISIBLE != 0 && wm::glass(h).is_some() && inside(h, x, y))
        .map_or(core::ptr::null_mut(), |top| crate::events::window_at(top, x, y))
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
    if wm::style(window) & (WS_VISIBLE | wm::WS_CHILD) == WS_VISIBLE {
        unsafe { crate::focus::activate(window, crate::focus::WA_ACTIVE, true) };
    }
    1
}
