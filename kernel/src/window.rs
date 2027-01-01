//! Windows: a rectangle of the screen a program owns and draws into.
//!
//! The smallest thing that deserves the name. A program asks for a
//! window, is handed a buffer of its own in its own address space,
//! writes pixels into it, and asks for it to be shown. The kernel copies
//! that buffer onto the screen. On the bare console there is no
//! decoration and no dragging; windows are drawn in an order, the one in
//! front last (`ORDER`), and which one the pointer is over and which has
//! the keyboard is the desk's to say (desk.rs).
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
//! Pixels are four bytes - blue, green, red, and a fourth - because that
//! is what a Windows bitmap holds. The screen's own order may differ and
//! the conversion is the kernel's. The fourth byte is ignored and the
//! window laid down whole, unless its program asked for it to be seen
//! through (`Compose`): then it is how solid the pixel is.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB};

/// GPU-visible window surfaces, carved at channel setup. A window
/// that claims one is copied there instead of into the console's
/// shadow, and the compositor shows it as a pane of its own - the
/// desktop and the win32 layer meeting.
///
/// As many as there may be programs' windows on the desktop at once.
/// There were two: Chrome's browser window and a small one it keeps
/// held both, and its third - the list under the address bar - had none
/// and was never seen. How many there are, and where everything that
/// follows from the count is kept, is `deskplan`'s to say.
pub const SURFACES: usize = crate::deskplan::SURFACES;

/// (buffer address, length, stride in pixels) per adopted surface.
static SURFACE: crate::lock::Mutex<[Option<(usize, usize, usize)>; SURFACES]> =
    crate::lock::Mutex::new([None; SURFACES]);

/// Damage per surface, read by the compositor's pacing.
pub static WIN_GEN: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(0) }; SURFACES];

/// Per surface, the damage count the compositor last copied to the card:
/// it copies a window's surface only when WIN_GEN has moved past this,
/// and stores it once the copy has finished. A FIFO present the card
/// drew is shown only once the copy carrying the frame before it is
/// done, so every frame reaches the glass; which images a program may
/// draw into is the swapchain state's business (`SWAP`).
pub static WIN_STAGED: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(u64::MAX) }; SURFACES];

/// Images per surface slot: the swapchain a program the card draws for
/// presents from. Three: one shown, one the card is still drawing after
/// its present returned, and one the program records the next frame
/// for - so the card never waits for the program between frames. Image 0 is the surface a processor-drawn window uses; the
/// others are carved beside it at boot and mapped into the desktop's
/// channel `IMAGE_STRIDE` apart, so nothing on that channel changes at
/// runtime.
pub const IMAGES: usize = crate::deskplan::va::IMAGES as usize;
pub const IMAGE_STRIDE: u64 = crate::deskplan::va::IMAGE_STRIDE;

/// Each slot's images, by address; zero where one could not be carved.
static IMAGE_AT: crate::lock::Mutex<[[usize; IMAGES]; SURFACES]> =
    crate::lock::Mutex::new([[0; IMAGES]; SURFACES]);

/// Each slot's swapchain state in one word, so the compositor's choice
/// and a program's flip cannot interleave: the front image (bits 1:0,
/// what the compositor copies) and the image being read (bits 3:2, 3 for
/// none). A program may draw into any image that is neither.
pub static SWAP: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(NOT_READING << 2) }; SURFACES];
pub const NOT_READING: u64 = 3;

/// The damage count of each slot's last present, for FIFO: a present
/// waits until that one was copied, so no frame is skipped.
pub static LAST_PRESENT: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(0) }; SURFACES];

pub fn front(state: u64) -> usize {
    (state & 3) as usize
}

pub fn reading(state: u64) -> usize {
    ((state >> 2) & 3) as usize
}

/// The compositor, choosing what to copy: the front image, marked as
/// being read in the same step.
pub fn begin_read(k: usize) -> usize {
    loop {
        let s = SWAP[k].load(Ordering::Acquire);
        let f = s & 3;
        if SWAP[k].compare_exchange(s, (s & !0xc) | f << 2, Ordering::AcqRel,
                                    Ordering::Acquire).is_ok() {
            return f as usize;
        }
    }
}

/// The compositor's copy has finished: nothing is being read.
pub fn end_read(k: usize) {
    SWAP[k].fetch_or(NOT_READING << 2, Ordering::AcqRel);
}

/// A program's present: `image` is the front now.
pub fn flip(k: usize, image: usize) {
    loop {
        let s = SWAP[k].load(Ordering::Acquire);
        if SWAP[k].compare_exchange(s, (s & !3) | image as u64, Ordering::AcqRel,
                                    Ordering::Acquire).is_ok() {
            return;
        }
    }
}

/// Every image of a slot black, and its swapchain back to image 0 with
/// nothing presented: a new window on the slot starts clean.
fn clear_images(k: usize, reset: bool) {
    let len = SURFACE.lock()[k].map(|s| s.1).unwrap_or(0);
    let images = IMAGE_AT.lock()[k];
    for addr in images {
        if addr != 0 && len != 0 {
            unsafe { core::ptr::write_bytes(addr as *mut u8, 0, len) };
        }
    }
    if reset {
        SWAP[k].store(NOT_READING << 2, Ordering::Release);
        LAST_PRESENT[k].store(0, Ordering::Release);
    }
}

/// Another image for slot `i`, carved and mapped by the boot.
pub fn adopt_image(i: usize, j: usize, fb: &'static mut [u8]) {
    if i < SURFACES && j < IMAGES {
        IMAGE_AT.lock()[i][j] = fb.as_mut_ptr() as usize;
    }
}

/// Per surface, the window on it: width << 32 | height. The compositor
/// copies that much of the surface, not the whole screen's worth.
pub static WIN_EXTENT: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(0) }; SURFACES];

/// Per surface: when the user asked the window on it to close (a
/// cycle-counter reading), if the program has not yet been told; zero
/// when nothing is asked.
static CLOSE_ASKED_AT: [AtomicU64; SURFACES] = [const { AtomicU64::new(0) }; SURFACES];

/// How long a close may go untaken before asking again ends the program.
pub const UNANSWERED_MS: u64 = 2000;

/// What asking a window to close came to.
pub enum Closing {
    /// The program will hear WM_CLOSE the next time it reads its input.
    Asked,
    /// Asked before, not taken yet, and not long enough ago to judge.
    StillAsked,
    /// Asked before and never taken: the program is not reading its
    /// input, so it was ended - its id and name.
    Ended(u64, alloc::string::String),
    /// Nothing on that surface.
    Nothing,
}

/// Asks the program whose window is on a surface to close it. The
/// program hears WM_CLOSE the next time it reads its input, and does
/// what it does with that - which is what closing means on Windows.
///
/// Asked again when the first ask has gone untaken for two seconds, the
/// program is ended. A program that never reads its input can never be
/// closed by asking: D3DTEST, on the laptop, sat blocked inside DXVK
/// for good after DXVK's command-stream thread died, and the close box
/// and `q` both went into a queue nothing would ever read. Windows
/// offers to end a program that stops answering; this ends it on the
/// second ask, which is the same choice made by the same person.
pub fn ask_close(surface: usize) -> Closing {
    if surface >= SURFACES {
        return Closing::Nothing;
    }
    let now = crate::time::cycles().max(1);
    let asked = match CLOSE_ASKED_AT[surface].compare_exchange(
        0, now, Ordering::AcqRel, Ordering::Acquire)
    {
        Ok(_) => return Closing::Asked,
        Err(asked) => asked,
    };
    let waited = now.saturating_sub(asked) / crate::time::ms(1).max(1);
    if waited < UNANSWERED_MS {
        return Closing::StillAsked;
    }
    let owner = WINDOWS.lock().iter().flatten()
        .find(|w| w.surface == Some(surface))
        .map(|w| w.owner);
    let Some(owner) = owner else { return Closing::Nothing };
    let ended = crate::process::with_live(&alloc::format!("{}", owner), |p| {
        p.end(crate::user::KILLED);
        alloc::string::String::from(p.name())
    });
    match ended {
        Some(name) => {
            crate::log_println!("  window on surface {}: {} (process {}) left a close \
                                 untaken for {} ms - it is not reading its input, so it \
                                 is ended", surface, name, owner, waited);
            Closing::Ended(owner, name)
        }
        None => Closing::Nothing,
    }
}

/// A surface's requests, gone with the window they were for.
/// Kept, a close asked of a program that was then ended - which never
/// took it - would close the next program's window the moment it
/// appeared on the same surface.
fn forget_asks(k: usize) {
    CLOSE_ASKED_AT[k].store(0, Ordering::Release);
    RESIZE_ASKED[k].store(0, Ordering::Release);
}

/// Each window a process owns that has a surface, with that surface.
fn owned_surfaces(owner: u64) -> Vec<(usize, usize)> {
    let windows = WINDOWS.lock();
    windows.iter().enumerate()
        .filter_map(|(h, o)| o.as_ref()
            .filter(|w| w.owner == owner)
            .and_then(|w| w.surface.map(|k| (h, k))))
        .collect()
}

/// What the user has asked of one of a process's windows through the
/// desktop and the process has not yet been told: the window, what
/// (`desk::CLOSE` or `desk::SIZE`), and for a size its width and height.
/// Taken once. A request to close comes before a size.
pub fn asked_of(owner: u64) -> Option<(usize, u8, i32, i32)> {
    let owned = owned_surfaces(owner);
    for &(h, k) in owned.iter() {
        if CLOSE_ASKED_AT[k].swap(0, Ordering::AcqRel) != 0 {
            return Some((h, crate::desk::CLOSE, 0, 0));
        }
        let size = RESIZE_ASKED[k].swap(0, Ordering::AcqRel);
        if size != 0 {
            return Some((h, crate::desk::SIZE, (size >> 16) as i32, (size & 0xFFFF) as i32));
        }
    }
    None
}

/// The windows on the bare console's screen, the one on top last. On the
/// desktop the panes have the order.
static ORDER: crate::lock::Mutex<Vec<usize>> = crate::lock::Mutex::new(Vec::new());

/// Whether any window is on the bare console's screen.
pub fn any_shown() -> bool {
    !ORDER.lock().is_empty()
}

/// The window a place on the screen is in - the one on top there - and
/// its process. On the desktop that is the pane's own picture, and not
/// the frame the desktop draws round it.
pub fn at(x: usize, y: usize) -> Option<(usize, u64)> {
    if crate::commands::desktop_routes_input() {
        let k = crate::commands::pane_window_at(x as i32, y as i32)?;
        return on_surface(k);
    }
    let order = ORDER.lock().clone();
    let windows = WINDOWS.lock();
    order.iter().rev().find_map(|&h| {
        let w = windows.get(h)?.as_ref()?;
        (h < 255 && w.visible && x >= w.x && x < w.x + w.width && y >= w.y && y < w.y + w.height
            && !clear_at(w, x - w.x, y - w.y))
            .then_some((h, w.owner))
    })
}

/// One pixel of a window's own buffer, as its program left it.
fn pixel(frames: &[PhysFrame<Size4KiB>], width: usize, x: usize, y: usize) -> Option<u32> {
    let at = (y * width + x) * 4;
    let f = frames.get(at / 0x1000)?;
    let from = crate::memory::phys_offset() + f.start_address().as_u64();
    // Four bytes at a multiple of four: never across two frames.
    Some(unsafe { (from.as_ptr::<u8>().add(at % 0x1000) as *const u32).read_unaligned() })
}

/// Whether a place in a window is one where it drew nothing and lets a
/// press through to what is under it: a layered window's pixel that is
/// wholly see-through or of the colour that is its key, and every place
/// in one whose weight over all of it is nothing. Windows does the same
/// for a layered window and for no other - a window whose frame was
/// extended over it takes the press wherever it is, and a layered one
/// that is faint but not clear takes it too. A window the card draws is
/// not looked into: its picture is not in these frames.
fn clear_at(w: &Window, x: usize, y: usize) -> bool {
    if !w.compose.through || x >= w.width || y >= w.height {
        return false;
    }
    if w.compose.constant == 0 {
        return true;
    }
    if w.gpu_drawn {
        return false;
    }
    let Some(p) = pixel(&w.frames, w.width, x, y) else { return false };
    w.compose.key == Some(p & 0xFF_FFFF) || (w.compose.pixels && p >> 24 == 0)
}

/// The same, asked by the desktop of the window on a surface, at a place
/// in its picture.
pub fn clear_on_surface(k: usize, x: i32, y: i32) -> bool {
    if x < 0 || y < 0 {
        return false;
    }
    let windows = WINDOWS.lock();
    windows.iter().flatten().find(|w| w.surface == Some(k))
        .is_some_and(|w| clear_at(w, x as usize, y as usize))
}

/// Each window's owner, by the window's number: what the order of the
/// bare console's windows is kept by.
fn owners() -> Vec<Option<usize>> {
    WINDOWS.lock().iter().map(|w| w.as_ref().and_then(|w| w.owned_by)).collect()
}

/// For each surface, the surface of the window that owns the one on it:
/// the nearest up the line of owners that has a surface, since an owner
/// that is not on the screen still stands between a window and the owner
/// above it. What the desktop keeps its panes' order by (stack.rs).
pub fn owners_by_surface() -> [Option<usize>; SURFACES] {
    let windows = WINDOWS.lock();
    let mut out = [None; SURFACES];
    for w in windows.iter().flatten() {
        let Some(k) = w.surface.filter(|k| *k < SURFACES) else { continue };
        let mut up = w.owned_by;
        for _ in 0..32 {
            let Some(o) = up.and_then(|h| windows.get(h)?.as_ref()) else { break };
            if let Some(ko) = o.surface {
                if ko != k {
                    out[k] = Some(ko);
                }
                break;
            }
            up = o.owned_by;
        }
    }
    out
}

/// Says which window owns another, or that none does. The owned one is
/// the caller's; the one that owns it is any window there is, as on
/// Windows, where a program's dialog may be owned by another program's
/// window - and as the file picker's is, which is a program of its own
/// whoever it is asking for. The owned one is above its owner from here
/// on.
pub fn set_owner(handle: usize, owner: u64, by: Option<usize>) -> bool {
    let visible = {
        let mut windows = WINDOWS.lock();
        if let Some(b) = by {
            if b == handle || !windows.get(b).is_some_and(|w| w.is_some()) {
                return false;
            }
        }
        let Some(Some(w)) = windows.get_mut(handle) else { return false };
        if w.owner != owner {
            return false;
        }
        if w.owned_by == by {
            return true;
        }
        w.owned_by = by;
        w.visible
    };
    let Some(by) = by.filter(|_| visible) else { return true };
    if crate::commands::desktop_routes_input() {
        crate::commands::win_panes_settle(&owners_by_surface());
    } else {
        let owners = owners();
        let moved = {
            let mut order = ORDER.lock();
            let was = order.clone();
            crate::stack::settle(&mut order, by, |h| owners.get(h).copied().flatten());
            *order != was
        };
        if moved {
            redraw_all();
            crate::screen::flush();
        }
    }
    true
}

/// Says what a window's own program calls it.
pub fn set_known_as(handle: usize, owner: u64, name: u64) -> bool {
    let mut windows = WINDOWS.lock();
    match windows.get_mut(handle) {
        Some(Some(w)) if w.owner == owner => {
            w.known_as = name;
            true
        }
        _ => false,
    }
}

/// The window on the screen that a program which started the asker -
/// or started that one, and so on up - calls by this name.
///
/// A window's name means something in its own program only, so a
/// program handed one by another cannot say which window it is - and a
/// program is handed one when it is started to do something on another's
/// behalf: a browser's helper process asks for the file dialog, with the
/// browser's window as the one it is for. Whoever hands a name down is
/// up the line of who started whom, so that is where it is looked for,
/// the nearest first, and nowhere else.
pub fn started_by(asker: &crate::life::Body, name: u64) -> Option<usize> {
    if name == 0 {
        return None;
    }
    let mut up = asker.parent.load(Ordering::Relaxed);
    // No line of programs starting programs is sixteen long.
    for _ in 0..16 {
        if up == 0 {
            break;
        }
        let found = WINDOWS.lock().iter().enumerate().find_map(|(h, w)| {
            let w = w.as_ref()?;
            (w.known_as == name && w.visible && !w.given_up && crate::life::pid_of(w.owner) == up).then_some(h)
        });
        if found.is_some() {
            return found;
        }
        up = crate::life::body(up)?.parent.load(Ordering::Relaxed);
    }
    None
}

/// How a window is to be put over what is under it, asked by its
/// program. `why` is what the program did to ask, for the log: 1 its
/// frame extended over all of it, 2 a layered window given its picture,
/// 4 a layered window given its attributes, 8 a swapchain that asked for
/// its alpha to count.
pub fn set_compose(handle: usize, owner: u64, c: Compose, why: u8) -> bool {
    let (was, visible, surface, gpu_drawn) = {
        let mut windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get_mut(handle) else { return false };
        if w.owner != owner {
            return false;
        }
        (core::mem::replace(&mut w.compose, c), w.visible, w.surface, w.gpu_drawn)
    };
    if was == c {
        return true;
    }
    let (blend, _, refused) = on_the_desktop(&c, gpu_drawn);
    crate::log_println!("  window {} (process {}) is {}{}", handle, owner, said(&c), match why {
        _ if c.solid() => "",
        1 => ": its frame was extended over all of it",
        2 => ": a layered window, given its picture",
        4 => ": a layered window, given its attributes",
        8 => ": its swapchain asked for its alpha to count",
        _ => ": more than one thing it asked says so",
    });
    if let Some(what) = refused {
        say_refused(handle, owner, what);
    }
    if !visible {
        return true;
    }
    match surface {
        Some(k) => {
            crate::commands::win_pane_blend(k, blend, c.through);
            paint(handle);
        }
        None if !crate::commands::desktop_routes_input() => {
            // What is on the screen of it was laid down the old way:
            // every window is put there again.
            redraw_all();
            crate::screen::flush();
        }
        None => {}
    }
    true
}

/// How a window is composed, in words.
fn said(c: &Compose) -> alloc::string::String {
    use alloc::format;
    if c.solid() {
        return alloc::string::String::from("drawn solid");
    }
    let mut s = if c.pixels {
        alloc::string::String::from("blended by its own pixels' alpha")
    } else {
        alloc::string::String::from("see-through")
    };
    if let Some(k) = c.key {
        s.push_str(&format!(", nothing drawn where it is the colour {:06x}", k));
    }
    if c.constant != 255 {
        s.push_str(&format!(", all of it by {} of 255", c.constant));
    }
    if c.through {
        s.push_str(", a press going through where nothing is drawn");
    }
    s
}

/// The one line for something asked of a window's blending that is not
/// done. The same words every time, to be looked for.
fn say_refused(handle: usize, owner: u64, what: &str) {
    crate::log_println!("  window {} (process {}): a blend refused - the card draws this window, so {}",
        handle, owner, what);
}

/// Whether a window is a process's own.
pub fn owned(handle: usize, owner: u64) -> bool {
    WINDOWS.lock().get(handle).is_some_and(|w| w.as_ref().is_some_and(|w| w.owner == owner))
}

/// The window on a surface, and its process.
pub fn on_surface(k: usize) -> Option<(usize, u64)> {
    let windows = WINDOWS.lock();
    windows.iter().enumerate()
        .find_map(|(h, w)| w.as_ref().filter(|w| h < 255 && w.surface == Some(k)).map(|w| (h, w.owner)))
}

/// Where a window is on the screen, and its size: its pane's place on
/// the desktop, its own on the bare console.
pub fn place(handle: usize) -> Option<(i32, i32, usize, usize)> {
    let (x, y, w, h, surface) = {
        let windows = WINDOWS.lock();
        let w = windows.get(handle)?.as_ref()?;
        (w.x as i32, w.y as i32, w.width, w.height, w.surface)
    };
    if crate::commands::desktop_routes_input() {
        if let Some((px, py)) = surface.and_then(crate::commands::pane_place) {
            return Some((px, py, w, h));
        }
    }
    Some((x, y, w, h))
}

/// Puts a process's window in front of every other and gives it the
/// keyboard. False when it is not that process's, or is not shown.
pub fn bring_front(handle: usize, owner: u64) -> bool {
    let surface = {
        let windows = WINDOWS.lock();
        match windows.get(handle) {
            Some(Some(w)) if w.owner == owner && w.visible && handle < 255 => w.surface,
            _ => return false,
        }
    };
    if crate::commands::desktop_routes_input() {
        if let Some(k) = surface {
            crate::commands::win_pane_raise(k, &owners_by_surface());
        }
    } else {
        // With it come its owner and what it owns, each owner under
        // what it owns (stack.rs).
        let owners = owners();
        let raised = {
            let mut order = ORDER.lock();
            let was = order.clone();
            crate::stack::raise(&mut order, handle, |h| owners.get(h).copied().flatten());
            *order != was
        };
        if raised {
            redraw_all();
            crate::screen::flush();
        }
    }
    crate::desk::set_front(Some((handle, owner)));
    true
}

/// Moves a process's window on the screen. Its picture goes with it; what
/// it covered is put back.
pub fn move_to(handle: usize, owner: u64, x: i32, y: i32) -> bool {
    let (x, y) = (x.max(0) as usize, y.max(0) as usize);
    let (was, surface) = {
        let mut windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get_mut(handle) else { return false };
        if w.owner != owner {
            return false;
        }
        let was = (w.x, w.y, w.width, w.height, w.visible);
        w.x = x;
        w.y = y;
        (was, w.surface)
    };
    if crate::commands::desktop_routes_input() {
        if let Some(k) = surface {
            crate::commands::win_pane_move(k, x as i32, y as i32);
        }
        return true;
    }
    if was.4 && (was.0, was.1) != (x, y) {
        crate::screen::compose_rect(was.0, was.1, was.2, was.3);
        redraw_all();
        crate::screen::flush_all();
    }
    true
}

/// A window is on the bare console's screen, on top of the others, or is
/// off it. One that leaves while it was in front hands the front to the
/// one now on top, if there is one.
fn ordered(handle: usize, shown: bool, quiet: bool) {
    {
        let owners = owners();
        let owner = |h: usize| owners.get(h).copied().flatten();
        let mut order = ORDER.lock();
        let there = order.contains(&handle);
        if shown && !there {
            order.push(handle);
            // Shown as the window in front, its owner and all that one
            // owns come with it; shown quietly, only what it owns itself
            // is kept above it.
            if quiet {
                crate::stack::settle(&mut order, handle, owner);
            } else {
                crate::stack::raise(&mut order, handle, owner);
            }
        } else if !shown && there {
            order.retain(|&h| h != handle);
        }
    }
    crate::desk::windows_changed();
    if !shown && crate::desk::window_gone(handle) && !crate::commands::desktop_routes_input() {
        let top = ORDER.lock().last().copied();
        let next = top.and_then(|h| {
            let windows = WINDOWS.lock();
            windows.get(h)?.as_ref().map(|w| (h, w.owner))
        });
        if next.is_some() {
            crate::desk::set_front(next);
        }
    }
}

/// Takes a carved surface in, after the channel's memory is laid out.
pub fn adopt_surface(i: usize, fb: &'static mut [u8], stride_px: usize) {
    if i < SURFACES {
        IMAGE_AT.lock()[i][0] = fb.as_mut_ptr() as usize;
        SURFACE.lock()[i] = Some((fb.as_mut_ptr() as usize, fb.len(),
                                  stride_px));
    }
}

/// How a window is put over what is under it.
///
/// A window was always laid down whole. Chrome's menus, tooltips and the
/// list under its address bar are windows with rounded corners and a
/// soft shadow round them: they draw nothing where the corner is cut
/// away, and drawn whole that nothing was a black box round each of
/// them. Windows blends such a window - one whose frame was extended
/// over all of it (`DwmExtendFrameIntoClientArea`), or a layered one -
/// by what its own pixels say, and this is what a program asked of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Compose {
    /// Each pixel's fourth byte says how solid it is, and its colours
    /// are already multiplied by that, as Windows has them.
    pub pixels: bool,
    /// How solid all of it is, of 255.
    pub constant: u8,
    /// A colour that is not drawn at all: blue, green and red in the low
    /// three bytes, as a pixel has them.
    pub key: Option<u32>,
    /// A press where nothing of it is drawn goes to what is under it. So
    /// it is for a layered window; one whose frame was extended takes
    /// the press wherever it is. Asked of Windows 11 with
    /// `WindowFromPoint` over windows nobody sees (2026-12-31).
    pub through: bool,
}

impl Compose {
    pub const SOLID: Compose = Compose { pixels: false, constant: 255, key: None, through: false };

    /// Whether it hides everything under it.
    pub fn solid(&self) -> bool {
        !self.pixels && self.constant == 255 && self.key.is_none()
    }
}

/// How the desktop blends a window's pane: what is left of `Compose`
/// once the pixels are in the surface the card samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blend {
    /// Laid down whole.
    Solid,
    /// By each pixel's own alpha, its colours multiplied by it already.
    Pixels,
    /// By one weight for all of it, of 255.
    Constant(u8),
}

/// What is done to a window's pixels on the way to where they are
/// blended. Nothing, for a window that is solid, and for one the blend
/// unit can do all of: the copy is then the copy it always was.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cook {
    AsIs,
    /// Made into pixels that carry their own alpha: nothing where the
    /// colour is the key, the pixel's own alpha (`own`) or solid
    /// elsewhere, and all four bytes then taken down to `part` of 255.
    Made { key: Option<u32>, own: bool, part: u8 },
}

impl Cook {
    fn row(&self, row: &mut [u8]) {
        let Cook::Made { key, own, part } = *self else { return };
        for px in row.chunks_exact_mut(4) {
            let p = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            let q = if key == Some(p & 0xFF_FFFF) {
                0
            } else {
                let q = if own { p } else { p | 0xFF00_0000 };
                if part == 255 { q } else { dimmed(q, part as u32) }
            };
            px.copy_from_slice(&q.to_le_bytes());
        }
    }
}

/// Four bytes, each taken down to `by` parts of 255, rounded.
fn dimmed(v: u32, by: u32) -> u32 {
    const TWO: u32 = 0x00FF_00FF;
    let half = |v: u32| {
        let t = (v & TWO) * by + 0x0080_0080;
        (t + (t >> 8 & TWO)) >> 8 & TWO
    };
    half(v) | half(v >> 8) << 8
}

/// How a window's pixels reach the desktop's surface and how its pane
/// is blended there; and, for a window the card draws, what was asked
/// that cannot be done - the card's picture is sampled as it is, and a
/// colour key or a weight on top of the pixels' own alpha needs every
/// pixel changed on the way.
fn on_the_desktop(c: &Compose, gpu_drawn: bool) -> (Blend, Cook, Option<&'static str>) {
    if gpu_drawn {
        let refused = if c.key.is_some() {
            Some("its colour key is not applied")
        } else if c.pixels && c.constant != 255 {
            Some("the weight over all of it is not applied")
        } else {
            None
        };
        let blend = if c.pixels {
            Blend::Pixels
        } else if c.constant != 255 {
            Blend::Constant(c.constant)
        } else {
            Blend::Solid
        };
        return (blend, Cook::AsIs, refused);
    }
    if c.solid() {
        (Blend::Solid, Cook::AsIs, None)
    } else if c.key.is_some() || (c.pixels && c.constant != 255) {
        (Blend::Pixels, Cook::Made { key: c.key, own: c.pixels, part: c.constant }, None)
    } else if c.pixels {
        (Blend::Pixels, Cook::AsIs, None)
    } else {
        (Blend::Constant(c.constant), Cook::AsIs, None)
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
    /// How much address space is held at `mapped_at`, which a resize
    /// can grow into without moving.
    pub reserved: u64,
    pub visible: bool,
    /// The GPU surface this window is copied to, when the desktop is
    /// up and a slot was free - which is what makes it a pane.
    pub surface: Option<usize>,
    /// The card draws this window straight into its surface: a present
    /// copies nothing, it only says the surface changed.
    pub gpu_drawn: bool,
    /// How it was last shown, for the desktop: without being made the
    /// window in front, and with no frame round it.
    quiet: bool,
    bare: bool,
    /// Shown on the desktop while every surface was another window's,
    /// and still without one: its turn among those waiting, the lowest
    /// first. Zero when it is not waiting.
    waiting: u64,
    /// That it has no surface has been said in the log. Said once, not
    /// each time a tooltip that cannot be seen is shown again.
    refused: bool,
    /// How it is put over what is under it.
    compose: Compose,
    /// The window that owns it, which it is kept above (stack.rs).
    owned_by: Option<usize>,
    /// What its own program calls it - a Windows program's handle for
    /// it - or zero for nothing said. Kept so that a program handed the
    /// name by the one that started it can say which window it means
    /// (`started_by`).
    known_as: u64,
    /// Its program destroyed it. It is off the screen for good and keeps
    /// its number and its buffer only until the program makes another
    /// window, which takes both over (`create`).
    given_up: bool,
}

/// Turns handed to the windows waiting for a surface.
static WAITS: AtomicU64 = AtomicU64::new(0);

static WINDOWS: crate::lock::Mutex<Vec<Option<Window>>> = crate::lock::Mutex::new(Vec::new());

/// Makes a window and returns its handle, or nothing.
///
/// The frames are allocated here and mapped by the caller, which is the
/// division that matters: this module knows what a window is and
/// `user::map_window` knows how to put pages in a process.
///
/// A window the program destroyed is made into the new one, number and
/// all. A window's number was its for as long as its program ran, and a
/// program has eight: Chrome's ninth window - a tooltip is a window, and
/// so is every menu - was refused, and Chrome ended itself over the
/// refusal a minute or so into every run.
pub fn create(owner: u64, x: usize, y: usize, width: usize, height: usize) -> Option<usize> {
    if width == 0 || height == 0 || width * height > MAX_PIXELS {
        return None;
    }
    let gone = WINDOWS.lock().iter()
        .position(|w| w.as_ref().is_some_and(|w| w.owner == owner && w.given_up && w.mapped_at != 0));
    if let Some(handle) = gone {
        if take_over(handle, x, y, width, height) {
            return Some(handle);
        }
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
        reserved: 0,
        visible: false,
        surface: None,
        gpu_drawn: false,
        quiet: false,
        bare: false,
        waiting: 0,
        refused: false,
        compose: Compose::SOLID,
        owned_by: None,
        known_as: 0,
        given_up: false,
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
        w.reserved = (w.frames.len() as u64) * 0x1000;
    }
}

/// A window made a new size by its own program: new frames, mapped where
/// the old ones were when they fit the address space held there and at a
/// new address otherwise, the old ones unmapped everywhere before they
/// are freed. Contents are not kept - the program is told and repaints.
///
/// PuTTY sizes its window for a guessed font and then asks for the size
/// its real font needs; this used to ignore the request, so the bottom of
/// its terminal - where the answer to a typed command appears - drew
/// past the end of the window and was never seen.
pub fn resize(handle: usize, width: usize, height: usize) -> bool {
    reshape(handle, width, height, false)
}

/// A window its program destroyed becomes a new window of that program:
/// the same number, new frames of the new size where the old ones were
/// if they fit there, and nothing else of the old window kept. The old
/// frames are not taken from the program until now, long after it
/// stopped drawing on a window it destroyed - taken at the moment it was
/// destroyed, a thread still drawing its last frame would have faulted.
fn take_over(handle: usize, x: usize, y: usize, width: usize, height: usize) -> bool {
    if !reshape(handle, width, height, true) {
        return false;
    }
    let mut windows = WINDOWS.lock();
    let Some(Some(w)) = windows.get_mut(handle) else { return false };
    w.x = x;
    w.y = y;
    w.visible = false;
    w.gpu_drawn = false;
    w.quiet = false;
    w.bare = false;
    w.waiting = 0;
    w.refused = false;
    w.compose = Compose::SOLID;
    w.owned_by = None;
    w.given_up = false;
    true
}

/// `resize`; with `anew`, new and empty frames even at the size it has.
fn reshape(handle: usize, width: usize, height: usize, anew: bool) -> bool {
    if width == 0 || height == 0 || width * height > MAX_PIXELS {
        return false;
    }
    let Some(me) = crate::process::current().map(|p| p.id) else { return false };
    let (old_at, old_pages, reserved, surface) = {
        let windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get(handle) else { return false };
        if w.owner != me || w.mapped_at == 0 {
            return false;
        }
        if w.width == width && w.height == height && !anew {
            return true;
        }
        (w.mapped_at, w.frames.len() as u64, w.reserved, w.surface)
    };
    let pages = (width * height * 4).div_ceil(0x1000);
    let mut frames = Vec::new();
    for _ in 0..pages {
        match crate::memory::GlobalFrames.allocate_frame() {
            Some(f) => {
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
                return false;
            }
        }
    }
    let bytes = pages as u64 * 0x1000;
    // In place if it fits; otherwise a fresh range, with room to grow
    // again before it has to move.
    let (at, held) = if bytes <= reserved {
        (old_at, reserved)
    } else {
        let want = (bytes * 3 / 2).next_multiple_of(0x1000);
        match crate::user::reserve_view(want) {
            Some(at) => (at, want),
            None => {
                for f in frames {
                    unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
                }
                return false;
            }
        }
    };
    unsafe {
        crate::user::unmap_view(old_at, old_pages);
        if !crate::user::map_frames_at(&frames, at) {
            crate::log_println!("  window {} could not be mapped at its new size", handle);
        }
    }
    let old_frames = {
        let mut windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get_mut(handle) else { return false };
        w.width = width;
        w.height = height;
        w.mapped_at = at;
        w.reserved = held;
        core::mem::replace(&mut w.frames, frames)
    };
    for f in old_frames {
        unsafe { crate::memory::GlobalFrames.deallocate_frame(f) };
    }
    if let Some(k) = surface {
        clear_images(k, false);
        WIN_EXTENT[k].store((width as u64) << 32 | height as u64, Ordering::Release);
        crate::commands::win_pane_fit(k, width, height);
        paint(handle);
    }
    true
}

/// Per surface: a size the user gave the window's pane, packed width
/// << 16 | height, not yet told to the program. Zero for none.
static RESIZE_ASKED: [core::sync::atomic::AtomicU32; SURFACES] =
    [const { core::sync::atomic::AtomicU32::new(0) }; SURFACES];

/// The user made a window's pane this size; the program is told, and
/// the window follows when it agrees.
pub fn ask_resize(surface: usize, width: usize, height: usize) {
    if surface < SURFACES && width < 4096 && height < 4096 {
        RESIZE_ASKED[surface].store(((width as u32) << 16) | height as u32, Ordering::Release);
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

/// A window on the desktop, and the surface it is shown in.
struct Seat {
    handle: usize,
    owner: u64,
    k: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    quiet: bool,
    bare: bool,
    compose: Compose,
    gpu_drawn: bool,
    /// How many surfaces are in use with this one, and how many there
    /// are.
    used: usize,
    carved: usize,
}

/// What became of a window that asked to be on the desktop.
enum Seated {
    /// It is on a surface: taken just now, or its own already.
    On(Seat, bool),
    /// Every surface is another window's. `first`: not yet said in the
    /// log. `carved`: how many surfaces there are.
    Waiting { owner: u64, first: bool, carved: usize },
    /// There is no such window, or it is not shown.
    Not,
}

/// Finds a window its surface: the one it has, or the first that is
/// carved and nobody's. `shown_as` is how it has just been shown -
/// without being brought to the front, with no frame; None for a window
/// that was shown before and has waited for a surface since.
fn seat(handle: usize, shown_as: Option<(bool, bool)>) -> Seated {
    let mut windows = WINDOWS.lock();
    let taken: Vec<usize> = windows.iter().flatten().filter_map(|w| w.surface).collect();
    let (free, carved) = {
        let held = SURFACE.lock();
        ((0..SURFACES).find(|&k| held[k].is_some() && !taken.contains(&k)),
         held.iter().filter(|s| s.is_some()).count())
    };
    let Some(Some(w)) = windows.get_mut(handle) else { return Seated::Not };
    if let Some((quiet, bare)) = shown_as {
        w.visible = true;
        w.quiet = quiet;
        w.bare = bare;
    }
    if !w.visible {
        return Seated::Not;
    }
    let (k, new) = match (w.surface, free) {
        (Some(k), _) => (k, false),
        (None, Some(k)) => {
            w.surface = Some(k);
            w.waiting = 0;
            w.refused = false;
            (k, true)
        }
        (None, None) => {
            if w.waiting == 0 {
                w.waiting = WAITS.fetch_add(1, Ordering::Relaxed) + 1;
            }
            let first = !core::mem::replace(&mut w.refused, true);
            return Seated::Waiting { owner: w.owner, first, carved };
        }
    };
    Seated::On(Seat { handle, owner: w.owner, k, x: w.x, y: w.y, width: w.width, height: w.height,
                      quiet: w.quiet, bare: w.bare, compose: w.compose, gpu_drawn: w.gpu_drawn,
                      used: taken.len() + new as usize, carved }, new)
}

/// A window's surface made ready and its pane opened.
fn put_on(s: &Seat) {
    WIN_EXTENT[s.k].store((s.width as u64) << 32 | s.height as u64, Ordering::Release);
    // Cleared before the window paints into it: the surface
    // may have held a bigger window before, and a pane made
    // larger than this window showed what was left of that
    // one below it - PuTTY's settings box under its terminal.
    // Not one the card draws, shown again on the surface it kept while
    // hidden: what is in its images is its program's own drawing, which
    // may be going on now.
    if !s.gpu_drawn {
        clear_images(s.k, true);
    }
    forget_asks(s.k);
    paint(s.handle);
    let (blend, _, _) = on_the_desktop(&s.compose, s.gpu_drawn);
    crate::commands::win_pane_open(s.k, s.x, s.y, s.width, s.height, s.quiet, s.bare,
                                   blend, s.compose.through, &owners_by_surface());
}

/// Which surface a window took, in the log: the first question about a
/// window that cannot be seen is whether it was given anywhere to be.
fn say_seated(s: &Seat, how: &str) {
    crate::log_println!("  window {} (process {}) is on surface {}{}: {}x{} at ({}, {}), {}; {} of {} surfaces in use",
        s.handle, s.owner, s.k, how, s.width, s.height, s.x, s.y, said(&s.compose), s.used, s.carved);
}

/// A surface came free: the windows shown while there was none take it,
/// the one that has waited longest first. A window is never left
/// without a pane for want of a surface that is there.
fn seat_waiting() {
    if !crate::commands::desktop_routes_input() {
        return;
    }
    loop {
        let next = {
            let windows = WINDOWS.lock();
            windows.iter().enumerate()
                .filter_map(|(h, w)| w.as_ref()
                    .filter(|w| w.visible && w.waiting != 0 && w.surface.is_none())
                    .map(|w| (w.waiting, h)))
                .min()
        };
        let Some((_, handle)) = next else { return };
        match seat(handle, None) {
            Seated::On(s, true) => {
                say_seated(&s, ", which came free");
                put_on(&s);
            }
            // Still none, so none for anyone behind it either.
            _ => return,
        }
    }
}

/// Puts a window on the screen or takes it off.
///
/// `quiet` shows it without making it the window in front, and `bare`
/// with no frame round it; both are the desktop's to honour and say
/// nothing when it is hidden.
pub fn show(handle: usize, visible: bool, quiet: bool, bare: bool) {
    // On the desktop, a first show claims a GPU surface and opens a
    // pane; a hide closes the pane and gives the surface back - unless
    // the card draws the window, which keeps it until it is destroyed
    // (below). A window
    // shown while every surface is another window's waits for one and
    // the log says so. Until it has one it has no pane: what it
    // presents is painted into the console's shadow as it is without a
    // desktop, and a window the card draws is not seen at all.
    if crate::commands::desktop_routes_input() {
        if visible {
            match seat(handle, Some((quiet, bare))) {
                Seated::On(s, new) => {
                    if new {
                        say_seated(&s, "");
                    }
                    put_on(&s);
                }
                Seated::Waiting { owner, first: true, carved: 0 } => {
                    crate::log_println!("  window {} (process {}) has no surface, none was carved when the \
                        machine started: it has no pane", handle, owner);
                }
                Seated::Waiting { owner, first: true, carved } => {
                    crate::log_println!("  window {} (process {}) has no surface, all {} are in use: it has \
                        no pane until one comes free", handle, owner, carved);
                }
                Seated::Waiting { .. } | Seated::Not => {}
            }
            return;
        }
        // (the surface given back, the surface kept with only its pane closed)
        let (gave, kept) = {
            let mut windows = WINDOWS.lock();
            match windows.get_mut(handle) {
                Some(Some(w)) => {
                    w.visible = false;
                    w.waiting = 0;
                    if w.gpu_drawn {
                        // A window the card draws keeps its surface while
                        // it is hidden. Its program's channel has the
                        // surface's images mapped and may be drawing into
                        // one this moment, on another thread than the one
                        // that hides the window: a browser hid the list
                        // under its address bar with a frame of it in
                        // flight, the images were taken out of its channel
                        // at once, the card found no page where it was
                        // told to draw, and the firmware took the whole
                        // channel down - the browser with it. Hidden, it
                        // is only not shown; the surface goes back when
                        // the window is destroyed.
                        (None, w.surface)
                    } else {
                        // Hidden, so the surface goes back: a program that
                        // hides a window it may never show again - PuTTY
                        // does, before its configuration box - would
                        // otherwise hold one forever. Its pixels are in
                        // its own frames, so showing it again only claims
                        // a surface and paints.
                        (w.surface.take(), None)
                    }
                }
                _ => (None, None),
            }
        };
        if let Some(k) = gave {
            // Nothing of a channel's is mapped onto a surface the
            // processor paints; asked all the same, before the slot is
            // anyone else's.
            crate::gpu::forget_surface(k);
            crate::commands::win_pane_close(k);
            forget_asks(k);
        }
        if let Some(k) = kept {
            crate::commands::win_pane_close(k);
            forget_asks(k);
        }
        crate::desk::window_gone(handle);
        if gave.is_some() {
            seat_waiting();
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
    ordered(handle, visible, quiet);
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
    // On the bare console: the window, and the windows on top of it,
    // which it has just drawn over - inside its own rectangle, so that a
    // see-through one of them is not blended twice where this one is
    // not. A see-through window is blended with what is under it, which
    // is put there again first: the console's layer and every window
    // below, where this one is.
    let (below, above, place): (Option<Vec<usize>>, Vec<usize>, Option<Place>) = {
        let order = ORDER.lock().clone();
        let windows = WINDOWS.lock();
        match (order.iter().position(|&h| h == handle), windows.get(handle).and_then(|w| w.as_ref())) {
            (Some(i), Some(w)) if w.visible && w.surface.is_none() => {
                let below = (!w.compose.solid()).then(|| order[..i].to_vec());
                (below, order[i + 1..].to_vec(), Some((w.x, w.y, w.width, w.height)))
            }
            _ => (None, Vec::new(), None),
        }
    };
    if let (Some(below), Some((x, y, w, h))) = (below, place) {
        crate::screen::compose_rect(x, y, w, h);
        for h in below {
            paint_in(h, place);
        }
    }
    let drawn = paint(handle);
    for h in above {
        paint_in(h, place);
    }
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
    // From the bottom up, so that the one on top is drawn last.
    let (order, blended): (Vec<usize>, Vec<Place>) = {
        let order = ORDER.lock().clone();
        let windows = WINDOWS.lock();
        let shown = |h: &usize| windows.get(*h).and_then(|w| w.as_ref())
            .filter(|w| w.visible && w.surface.is_none());
        let blended = order.iter().filter_map(|h| shown(h))
            .filter(|w| !w.compose.solid()).map(|w| (w.x, w.y, w.width, w.height)).collect();
        (order.iter().copied().filter(|h| shown(h).is_some()).collect(), blended)
    };
    // A see-through window is blended with what is under it, and blended
    // again over its own last picture it would be twice as solid: the
    // console's layer is put back where each of them is, and the windows
    // below are about to be drawn over that.
    for (x, y, w, h) in blended {
        crate::screen::compose_rect(x, y, w, h);
    }
    for handle in order {
        paint(handle);
    }
    true
}

/// Copies one window's buffer into the screen's shadow, without sending
/// it. Shared by `present` and `redraw_all`, which differ only in
/// whether they flush afterwards.
fn paint(handle: usize) -> bool {
    paint_in(handle, None)
}

/// A rectangle of the screen: x, y, width, height.
type Place = (usize, usize, usize, usize);

/// `paint`, and on the bare console only what of the window is inside
/// `within`: for a window drawn again because one under it was.
fn paint_in(handle: usize, within: Option<Place>) -> bool {
    let (x, y, width, height, frames, visible, surface, gpu_drawn, compose) = {
        let windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get(handle) else {
            return false;
        };
        (w.x, w.y, w.width, w.height, w.frames.clone(), w.visible,
         w.surface, w.gpu_drawn, w.compose)
    };
    if !visible {
        return false;
    }
    // The card drew it where the compositor reads it: nothing to copy,
    // only the damage to say.
    if let (Some(k), true) = (surface, gpu_drawn) {
        WIN_GEN[k].fetch_add(1, Ordering::Release);
        return true;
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
        let Some(mut row) = crate::heap::zeroed(stride) else { return false };
        // What the blend unit cannot do by itself is done to the pixels
        // here, on their way: nothing at all for a window that is solid,
        // or blended by its pixels as they are, or by one weight.
        let (_, cook, _) = on_the_desktop(&compose, false);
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
            cook.row(&mut row[..stride]);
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
    let Some(mut row) = crate::heap::zeroed(stride) else { return false };
    // The rows and columns of it that are wanted: all, or those inside
    // the rectangle given.
    let (rows, cols) = match within {
        None => (0..height, 0..width),
        Some((cx, cy, cw, ch)) => (
            cy.saturating_sub(y).min(height)..(cy + ch).saturating_sub(y).min(height),
            cx.saturating_sub(x).min(width)..(cx + cw).saturating_sub(x).min(width),
        ),
    };
    if rows.is_empty() || cols.is_empty() {
        return true;
    }
    // A solid window is copied as it always was. One that is not is
    // made into pixels that carry their own alpha and laid over what
    // the screen holds there.
    let cook = if compose.solid() {
        Cook::AsIs
    } else {
        Cook::Made { key: compose.key, own: compose.pixels, part: compose.constant }
    };
    // One lock and no send for the whole window. It was a lock and a
    // flush per row, which meant a window of a thousand lines made a
    // thousand separate trips across the video bus; the caller sends
    // once now, after every window that needs drawing has been drawn.
    crate::screen::overlay(|s| {
        for line in rows {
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
            let part = &mut row[cols.start * 4..cols.end * 4];
            if cook == Cook::AsIs {
                s.blit_bgra(x + cols.start, y + line, cols.len(), 1, part);
            } else {
                cook.row(part);
                s.blend_bgra(x + cols.start, y + line, cols.len(), 1, part);
            }
        }
    });
    true
}

/// Takes a window off the screen for good, for the program that
/// destroyed it: hidden, its pane closed and its surface slot given
/// back, so that the next window to show can have it - a dialog that has
/// ended is never shown again, and one that kept its surface would in
/// the end leave none for the next. The buffer stays mapped, because a
/// thread of the program may still be drawing into it; the number and
/// the buffer are the program's next window's (`create`), or go when the
/// process does.
pub fn release(handle: usize, owner: u64) {
    if !owned(handle, owner) {
        return;
    }
    show(handle, false, false, false);
    let freed = {
        let mut windows = WINDOWS.lock();
        // Nothing is owned by a window that is no more.
        for o in windows.iter_mut().flatten() {
            if o.owned_by == Some(handle) {
                o.owned_by = None;
            }
        }
        match windows.get_mut(handle) {
            Some(Some(w)) => {
                w.gpu_drawn = false;
                w.given_up = true;
                w.owned_by = None;
                w.surface.take()
            }
            _ => None,
        }
    };
    // What the desk had queued for it is for no window now, and would be
    // told of the next window to have its number.
    crate::desk::forget(owner, handle);
    if let Some(k) = freed {
        crate::gpu::forget_surface(k);
        seat_waiting();
    }
}

/// Closes a window and gives its frames back, and its surface to a
/// window that was waiting for one.
///
/// The owner's mapping of them is not undone: the process is either
/// about to be released, which takes its tables with it, or still
/// running with a mapping to frames that are no longer its own. The
/// second is a real hazard and is why `destroy` is only reached from
/// `release`, never from a program.
pub fn destroy(handle: usize) {
    destroy_one(handle);
    seat_waiting();
}

fn destroy_one(handle: usize) {
    let taken = {
        let mut windows = WINDOWS.lock();
        match windows.get_mut(handle) {
            Some(slot) => slot.take(),
            None => None,
        }
    };
    let Some(w) = taken else { return };
    ordered(handle, false, false);
    // Nothing is owned by a window that is no more: its number will be
    // another window's.
    for o in WINDOWS.lock().iter_mut().flatten() {
        if o.owned_by == Some(handle) {
            o.owned_by = None;
        }
    }

    // A pane window folds its pane; the surface slot frees with the
    // window and the console was never involved.
    if let Some(k) = w.surface {
        crate::gpu::forget_surface(k);
        crate::commands::win_pane_close(k);
        forget_asks(k);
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
    // All of them first, and only then their surfaces to whoever waits:
    // one of the process's own windows may be among those waiting.
    for handle in mine {
        destroy_one(handle);
    }
    seat_waiting();
    crate::desk::owner_gone(owner);
}

/// How many windows exist, for the prompt and for a check.
/// A window's surface, for its owner to have the card draw into: (slot,
/// each image's address or 0, bytes an image, stride in pixels, width,
/// height). None when it has no surface - no desktop, or not shown.
pub fn surface_for(handle: usize, owner: u64)
    -> Option<(usize, [usize; IMAGES], usize, usize, usize, usize)>
{
    let k = {
        let windows = WINDOWS.lock();
        let w = windows.get(handle)?.as_ref()?;
        if w.owner != owner {
            return None;
        }
        (w.surface?, w.width, w.height)
    };
    let (_, len, stride) = SURFACE.lock()[k.0]?;
    let images = IMAGE_AT.lock()[k.0];
    Some((k.0, images, len, stride, k.1, k.2))
}

/// The card draws this window from now on (or not): presents stop (or
/// start) copying its buffer.
pub fn set_gpu_drawn(handle: usize, drawn: bool) {
    let on = {
        let mut windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get_mut(handle) else { return };
        if core::mem::replace(&mut w.gpu_drawn, drawn) == drawn {
            return;
        }
        w.surface.map(|k| (k, w.compose, w.owner))
    };
    // What the card draws is sampled as it is: its pane is blended by
    // what the blend unit can do of what the window asked.
    if let Some((k, c, owner)) = on.filter(|o| !o.1.solid()) {
        let (blend, _, refused) = on_the_desktop(&c, drawn);
        crate::commands::win_pane_blend(k, blend, c.through);
        if let Some(what) = refused {
            say_refused(handle, owner, what);
        }
    }
}

pub fn count() -> usize {
    WINDOWS.lock().iter().filter(|w| w.is_some()).count()
}
