//! Windows: a rectangle of the screen a program owns and draws into.
//!
//! The smallest thing that deserves the name. A program asks for a
//! window, is handed a buffer of its own in its own address space,
//! writes pixels into it, and asks for it to be shown. The kernel copies
//! that buffer onto the screen. There is no decoration, no dragging, no
//! overlap management and no compositor - a window that covers another
//! simply covers it, in the order they were last shown.
//!
//! What makes it a window rather than a program writing to the
//! framebuffer:
//!
//! - The buffer is the program's, in its own pages, and a program cannot
//!   reach the framebuffer or another program's buffer at all. Two
//!   programs can draw at once without either seeing the other's work
//!   in progress.
//! - Position and size belong to the kernel. A program draws in its own
//!   coordinates starting at zero and does not know or care where on
//!   the screen that lands.
//! - Showing is a separate act from drawing. A half-drawn frame is never
//!   on the screen, which is the whole reason a program draws into its
//!   own buffer rather than onto the glass.
//!
//! Pixels are four bytes - blue, green, red, ignored - because that is
//! what a Windows bitmap holds. The screen's own order may differ and
//! the conversion is the kernel's.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB};

/// GPU-visible window surfaces, carved at channel setup. A window
/// that claims one is copied there instead of into the console's
/// shadow, and the compositor shows it as a pane of its own - the
/// desktop and the win32 layer meeting.
pub const SURFACES: usize = 2;

/// (buffer address, length, stride in pixels) per adopted surface.
static SURFACE: spin::Mutex<[Option<(usize, usize, usize)>; SURFACES]> =
    spin::Mutex::new([None; SURFACES]);

/// Damage per surface, read by the compositor's pacing.
pub static WIN_GEN: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(0) }; SURFACES];

/// Keys typed at a window that is on the glass and focused.
///
/// The compositor owns stacking, so it owns focus, so it decides
/// where a keystroke goes: a session's queue, or one of these. A
/// program reads its own through the key syscall, which finds the
/// queue by the window's owner - so two programs with windows do not
/// read each other's typing, which the old shared path could not
/// promise.
static KEYS: spin::Mutex<[alloc::collections::VecDeque<char>; SURFACES]> =
    spin::Mutex::new(
        [const { alloc::collections::VecDeque::new() }; SURFACES]);

/// A key for whoever owns this surface.
pub fn push_key(surface: usize, c: char) {
    if surface >= SURFACES {
        return;
    }
    let mut held = KEYS.lock();
    // Bounded: a program that never pumps its messages must not
    // become the heap's problem.
    if held[surface].len() < 128 {
        held[surface].push_back(c);
    }
}

/// The next key for a process, by the window it owns. None when it
/// owns no window on the glass, or nobody has typed at it.
pub fn key_for_owner(owner: u64) -> Option<char> {
    let surface = {
        let windows = WINDOWS.lock();
        windows.iter().flatten()
            .find(|w| w.owner == owner && w.surface.is_some())
            .and_then(|w| w.surface)?
    };
    KEYS.lock()[surface].pop_front()
}

/// Takes a carved surface in, after the channel's memory is laid out.
pub fn adopt_surface(i: usize, fb: &'static mut [u8], stride_px: usize) {
    if i < SURFACES {
        SURFACE.lock()[i] = Some((fb.as_mut_ptr() as usize, fb.len(),
                                  stride_px));
    }
}

/// As much screen as one window may ask for. Four bytes a pixel, so a
/// 1920×1080 window is eight megabytes; this allows a little more than
/// that and refuses anything absurd.
const MAX_PIXELS: usize = 2560 * 1440;

pub struct Window {
    /// Which process owns it. A window outliving its program would be a
    /// rectangle nobody can redraw.
    pub owner: u64,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    /// The back buffer, as frames. Held here because the window owns
    /// them: the process has them mapped, and unmapping is what happens
    /// when the process goes, not when the frames do.
    frames: Vec<PhysFrame<Size4KiB>>,
    /// Where the owner sees them.
    pub mapped_at: u64,
    pub visible: bool,
    /// The GPU surface this window is copied to, when the desktop is
    /// up and a slot was free - which is what makes it a pane.
    pub surface: Option<usize>,
}

static WINDOWS: spin::Mutex<Vec<Option<Window>>> = spin::Mutex::new(Vec::new());

/// Makes a window and returns its handle, or nothing.
///
/// The frames are allocated here and mapped by the caller, which is the
/// division that matters: this module knows what a window is and
/// `user::map_window` knows how to put pages in a process.
pub fn create(owner: u64, x: usize, y: usize, width: usize, height: usize) -> Option<usize> {
    if width == 0 || height == 0 || width * height > MAX_PIXELS {
        return None;
    }
    let bytes = width * height * 4;
    let pages = bytes.div_ceil(0x1000);

    let mut frames = Vec::new();
    for _ in 0..pages {
        match crate::memory::GlobalFrames.allocate_frame() {
            Some(f) => {
                // Zeroed, so a new window is black rather than holding
                // whatever the last program left in those frames - which
                // would be both ugly and a leak across processes.
                unsafe {
                    let at = crate::memory::phys_offset() + f.start_address().as_u64();
                    core::ptr::write_bytes(at.as_mut_ptr::<u8>(), 0, 0x1000);
                }
                frames.push(f);
            }
            None => {
                for f in frames {
                    unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
                }
                return None;
            }
        }
    }

    let mut windows = WINDOWS.lock();
    let slot = windows.iter().position(|w| w.is_none()).unwrap_or_else(|| {
        windows.push(None);
        windows.len() - 1
    });
    windows[slot] = Some(Window {
        owner,
        x,
        y,
        width,
        height,
        frames,
        mapped_at: 0,
        visible: false,
        surface: None,
    });
    Some(slot)
}

/// The frames of a window, for the caller that is about to map them.
pub fn frames(handle: usize) -> Option<Vec<PhysFrame<Size4KiB>>> {
    let windows = WINDOWS.lock();
    Some(windows.get(handle)?.as_ref()?.frames.clone())
}

/// Records where the owner sees the buffer.
pub fn note_mapping(handle: usize, at: u64) {
    let mut windows = WINDOWS.lock();
    if let Some(Some(w)) = windows.get_mut(handle) {
        w.mapped_at = at;
    }
}

/// What a program needs to know about its own window.
pub fn describe(handle: usize) -> Option<(u64, usize, usize, usize, usize)> {
    let windows = WINDOWS.lock();
    let w = windows.get(handle)?.as_ref()?;
    Some((w.mapped_at, w.x, w.y, w.width, w.height))
}

/// Which window a buffer address belongs to, and how big it is.
///
/// Asked by `gdi32`, because a device context on this system is the
/// address of the pixels rather than an opaque handle - so a library
/// handed one has to find out what it is looking at. The kernel is the
/// only thing that knows.
///
/// Matches an address anywhere inside a window's buffer, not only its
/// start: a program may hand over a pointer part way in.
pub fn by_buffer(at: u64) -> Option<(usize, usize, usize)> {
    let windows = WINDOWS.lock();
    for w in windows.iter().flatten() {
        let span = (w.width * w.height * 4) as u64;
        if w.mapped_at != 0 && at >= w.mapped_at && at < w.mapped_at + span {
            return Some((w.mapped_at as usize, w.width, w.height));
        }
    }
    None
}

pub fn show(handle: usize, visible: bool) {
    // On the desktop, a first show claims a GPU surface and opens a
    // pane; a hide closes the pane and keeps the surface, so showing
    // again is cheap. Without a desktop - or with every slot taken -
    // the legacy path paints into the console's shadow as always.
    if crate::commands::desktop_routes_input() {
        let claim = {
            let mut windows = WINDOWS.lock();
            match windows.get_mut(handle) {
                Some(Some(w)) => {
                    w.visible = visible;
                    if visible && w.surface.is_none() {
                        let taken: Vec<usize> = windows.iter()
                            .filter_map(|o| o.as_ref()
                                .and_then(|w| w.surface))
                            .collect();
                        let free = {
                            let held = SURFACE.lock();
                            (0..SURFACES).find(|&k| {
                                held[k].is_some() && !taken.contains(&k)
                            })
                        };
                        let Some(Some(w)) = windows.get_mut(handle)
                        else {
                            return;
                        };
                        if let Some(k) = free {
                            w.surface = Some(k);
                            Some((k, true, w.x, w.y, w.width,
                                  w.height))
                        } else {
                            None
                        }
                    } else {
                        w.surface.map(|k| (k, visible, w.x, w.y,
                                           w.width, w.height))
                    }
                }
                _ => None,
            }
        };
        match claim {
            Some((k, true, x, y, wd, ht)) => {
                paint(handle);
                crate::commands::win_pane_open(k, x, y, wd, ht);
            }
            Some((k, false, ..)) => {
                crate::commands::win_pane_close(k);
            }
            None => {}
        }
        return;
    }
    let restore = {
        let mut windows = WINDOWS.lock();
        match windows.get_mut(handle) {
            Some(Some(w)) => {
                let was = w.visible;
                w.visible = visible;
                // Hiding has the same problem as closing: the pixels are
                // already on the screen and nothing else holds what they
                // covered.
                if was && !visible {
                    Some((w.x, w.y, w.width, w.height))
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    if let Some((x, y, width, height)) = restore {
        crate::screen::compose_rect(x, y, width, height);
        redraw_all();
        crate::screen::flush_all();
    }
}

/// Copies a window's buffer onto the screen.
///
/// Reads the frames through the physical-memory mapping rather than
/// through the owner's address space, because this can be asked for
/// while another process's tables are active - and the owner's virtual
/// address means nothing then. The frames are the same either way.
pub fn present(handle: usize) -> bool {
    let drawn = paint(handle);
    // Only the rows the window occupies - `blit_bgra` marks them - rather
    // than the whole screen, which on this laptop is 43 ms a time.
    crate::screen::flush();
    drawn
}

/// Draws every visible window again, over whatever is now underneath.
///
/// This is the whole of the compositor, and it exists because the
/// console and the windows share one buffer. A line of console output
/// scrolls that buffer, and a window's pixels go up with it - so the
/// picture ends up displaced by however far the text scrolled. Before
/// this, a program could not print anything after showing a window
/// without moving it.
///
/// Redrawing everything on every change is the simplest thing that
/// works and is not the cheapest: a line of text costs a full repaint of
/// every visible window. Nothing here draws enough for that to matter,
/// and the alternative - tracking which part of which window the text
/// overlapped - is a real compositor, which this is not pretending to
/// be.
///
/// Returns whether anything was drawn, so a caller can skip the flush.
pub fn redraw_all() -> bool {
    // Checked first and cheaply, because this is called after every
    // line of output and almost always has nothing to do.
    let any = {
        let windows = WINDOWS.lock();
        windows.iter().any(|w| w.as_ref().is_some_and(|w| w.visible))
    };
    if !any {
        return false;
    }
    let order: Vec<usize> = {
        let windows = WINDOWS.lock();
        windows
            .iter()
            .enumerate()
            .filter(|(_, w)| w.as_ref()
                .is_some_and(|w| w.visible && w.surface.is_none()))
            .map(|(i, _)| i)
            .collect()
    };
    for handle in order {
        paint(handle);
    }
    true
}

/// Copies one window's buffer into the screen's shadow, without sending
/// it. Shared by `present` and `redraw_all`, which differ only in
/// whether they flush afterwards.
fn paint(handle: usize) -> bool {
    let (x, y, width, height, frames, visible, surface) = {
        let windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get(handle) else {
            return false;
        };
        (w.x, w.y, w.width, w.height, w.frames.clone(), w.visible,
         w.surface)
    };
    if !visible {
        return false;
    }

    // The pane path: rows into the GPU surface at the screen's
    // stride, top-left anchored, and a damage bump. The compositor
    // does everything else; the console's shadow is never touched.
    if let Some(k) = surface {
        let Some((addr, len, stride_px)) = SURFACE.lock()[k] else {
            return false;
        };
        let stride = width * 4;
        let dst_stride = stride_px * 4;
        let mut row = alloc::vec![0u8; stride];
        for line in 0..height {
            let mut filled = 0usize;
            while filled < stride {
                let at = line * stride + filled;
                let frame = at / 0x1000;
                let within = at % 0x1000;
                let Some(f) = frames.get(frame) else { break };
                let take = (0x1000 - within).min(stride - filled);
                unsafe {
                    let from = crate::memory::phys_offset()
                        + f.start_address().as_u64();
                    core::ptr::copy_nonoverlapping(
                        from.as_ptr::<u8>().add(within),
                        row.as_mut_ptr().add(filled),
                        take,
                    );
                }
                filled += take;
            }
            let to = line * dst_stride;
            if to + stride > len {
                break;
            }
            unsafe {
                core::ptr::copy_nonoverlapping(
                    row.as_ptr(),
                    (addr + to) as *mut u8,
                    stride,
                );
            }
        }
        WIN_GEN[k].fetch_add(1, Ordering::Release);
        return true;
    }

    // Row by row, because a row may straddle two frames and the frames
    // are not contiguous. The alternative - copying the whole buffer
    // into a temporary and blitting that - would double the traffic for
    // no benefit.
    let stride = width * 4;
    let mut row = alloc::vec![0u8; stride];
    // One lock and no send for the whole window. It was a lock and a
    // flush per row, which meant a window of a thousand lines made a
    // thousand separate trips across the video bus; the caller sends
    // once now, after every window that needs drawing has been drawn.
    crate::screen::overlay(|s| {
        for line in 0..height {
            let mut filled = 0usize;
            while filled < stride {
                let at = line * stride + filled;
                let frame = at / 0x1000;
                let within = at % 0x1000;
                let Some(f) = frames.get(frame) else { break };
                let take = (0x1000 - within).min(stride - filled);
                unsafe {
                    let from = crate::memory::phys_offset() + f.start_address().as_u64();
                    core::ptr::copy_nonoverlapping(
                        from.as_ptr::<u8>().add(within),
                        row.as_mut_ptr().add(filled),
                        take,
                    );
                }
                filled += take;
            }
            s.blit_bgra(x, y + line, width, 1, &row);
        }
    });
    true
}

/// Closes a window and gives its frames back.
///
/// The owner's mapping of them is not undone: the process is either
/// about to be released, which takes its tables with it, or still
/// running with a mapping to frames that are no longer its own. The
/// second is a real hazard and is why `destroy` is only reached from
/// `release`, never from a program.
pub fn destroy(handle: usize) {
    let taken = {
        let mut windows = WINDOWS.lock();
        match windows.get_mut(handle) {
            Some(slot) => slot.take(),
            None => None,
        }
    };
    let Some(w) = taken else { return };

    // A pane window folds its pane; the surface slot frees with the
    // window and the console was never involved.
    if let Some(k) = w.surface {
        crate::commands::win_pane_close(k);
    }

    // Put the console back where it was, before anything else draws.
    //
    // A window that is simply forgotten leaves its pixels on screen: a
    // closed window stayed as a coloured rectangle with the console
    // writing over the top of it. The console keeps its own layer for
    // exactly this, so the hole is filled from there rather than from
    // anything the window saved - which is what was tried first and is
    // wrong, because a window repaints and the second paint saves the
    // first paint's own pixels.
    if w.visible {
        crate::screen::compose_rect(w.x, w.y, w.width, w.height);
    }
    for f in w.frames {
        unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    }
    // And then every window that is left, because what was put back may
    // have been another window's pixels - saved when this one was drawn
    // over it.
    redraw_all();
    crate::screen::flush_all();
}

/// Closes every window a process owns. Called when it goes.
pub fn close_all(owner: u64) {
    let mine: Vec<usize> = {
        let windows = WINDOWS.lock();
        windows
            .iter()
            .enumerate()
            .filter(|(_, w)| w.as_ref().is_some_and(|w| w.owner == owner))
            .map(|(i, _)| i)
            .collect()
    };
    for handle in mine {
        destroy(handle);
    }
}

/// How many windows exist, for the prompt and for a check.
pub fn count() -> usize {
    WINDOWS.lock().iter().filter(|w| w.is_some()).count()
}
