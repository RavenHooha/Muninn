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
pub const IMAGES: usize = 3;
pub const IMAGE_STRIDE: u64 = 0x4000_0000;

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

/// Keys typed at a window that is on the glass and focused.
///
/// The compositor owns stacking, so it owns focus, so it decides
/// where a keystroke goes: a session's queue, or one of these. A
/// program reads its own through the key syscall, which finds the
/// queue by the window's owner - so two programs with windows do not
/// read each other's typing, which the old shared path could not
/// promise.
static KEYS: crate::lock::Mutex<[alloc::collections::VecDeque<char>; SURFACES]> =
    crate::lock::Mutex::new(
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
    drop(held);
    // The first few keys, for tracing a key that never reached PuTTY's
    // terminal on the laptop: queued here, then taken by key_for_owner.
    static TOLD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if TOLD.fetch_add(1, Ordering::Relaxed) < 12 {
        crate::log_println!("  key {:?} queued for surface {}", c, surface);
    }
}

/// Where the pointer is over each window, and which buttons are down.
///
/// A state rather than a queue, because that is what a pointer is: a
/// program asking twice in a row should get the same answer, and a
/// program that stops asking for a second should not come back to a
/// thousand stale movements. The compositor writes the position in
/// the window's own coordinates - it is the one that knows where the
/// pane was dragged to - and a program reads the latest.
///
/// Packed into one word so reading it is one atomic load and can
/// never catch half of a move: x and y are sixteen bits each, the
/// buttons three, and the top bit says the pointer is over this
/// window at all.
pub static POINTER: [AtomicU64; SURFACES] =
    [const { AtomicU64::new(0) }; SURFACES];

pub const POINTER_HERE: u64 = 1 << 63;

/// The compositor's end of it.
pub fn point_at(surface: usize, x: i32, y: i32, buttons: u8) {
    if surface >= SURFACES {
        return;
    }
    let packed = POINTER_HERE
        | ((buttons as u64 & 7) << 32)
        | (((y.clamp(0, 0xFFFF)) as u64) << 16)
        | (x.clamp(0, 0xFFFF)) as u64;
    POINTER[surface].store(packed, Ordering::Release);
}

/// And the pointer leaving, when the pane loses focus or goes away.
pub fn point_away(surface: usize) {
    if surface < SURFACES {
        POINTER[surface].store(0, Ordering::Release);
    }
}

/// Where the pointer is for a process, by the windows it owns: the one
/// the pointer is over, if it is over any of them. A program with a
/// main window and a dialog up asks once and must hear about the
/// dialog, not about whichever window it made first.
/// A key code meaning "the user asked this window to close" - past the
/// end of Unicode, so no character can be mistaken for it.
pub const CLOSE_CODE: u32 = 0x11_0000;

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

/// A surface's keys and requests, gone with the window they were for.
/// Kept, a close asked of a program that was then ended - which never
/// took it - would close the next program's window the moment it
/// appeared on the same surface.
fn forget_asks(k: usize) {
    KEYS.lock()[k].clear();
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

pub fn pointer_for_owner(owner: u64) -> u64 {
    const HERE: u64 = 1 << 63;
    // Which window, as its handle plus one in bits 48..55, so that the
    // program can address the click to the window it landed in rather
    // than to whichever it made first.
    let named = |v: u64, h: usize| v | ((h as u64 + 1) & 0xFF) << 48;
    let mut first = 0;
    for (n, &(h, k)) in owned_surfaces(owner).iter().enumerate() {
        let v = POINTER[k].load(Ordering::Acquire);
        if v & HERE != 0 {
            return named(v, h);
        }
        if n == 0 {
            first = named(v, h);
        }
    }
    first
}

/// The pointer has left every surface but one - the one it is over.
/// Called before the one it is over is told where, so that a window
/// the pointer used to be over does not go on believing it.
pub fn point_away_except(surface: usize) {
    for k in 0..SURFACES {
        if k != surface {
            POINTER[k].store(0, Ordering::Release);
        }
    }
}

/// The pointer is over no window at all.
pub fn point_away_all() {
    for k in 0..SURFACES {
        POINTER[k].store(0, Ordering::Release);
    }
}

/// The next key for a process, by the window it owns. None when it
/// owns no window on the glass, or nobody has typed at it.
/// The next key for a process, from whichever of its windows has one -
/// keys are queued only for the window whose pane has the focus, so
/// that is the window they come from - and that window's handle. A
/// request to close comes first, as CLOSE_CODE.
///
/// This took the first window with a surface, once: PuTTY makes a
/// hidden window before its configuration box, and every key typed
/// into the box sat in the box's queue while PuTTY was handed the
/// hidden window's, which was empty.
pub fn key_for_owner(owner: u64) -> Option<(u32, usize)> {
    let owned = owned_surfaces(owner);
    for &(h, k) in owned.iter() {
        if CLOSE_ASKED_AT[k].swap(0, Ordering::AcqRel) != 0 {
            return Some((CLOSE_CODE, h));
        }
        let size = RESIZE_ASKED[k].swap(0, Ordering::AcqRel);
        if size != 0 {
            let (w, ht) = (size >> 16, size & 0xFFFF);
            return Some((RESIZE_FLAG | (w & 0xFFF) << 12 | (ht & 0xFFF), h));
        }
    }
    let mut keys = KEYS.lock();
    for &(h, k) in owned.iter() {
        if let Some(c) = keys[k].pop_front() {
            drop(keys);
            static TOLD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if TOLD.fetch_add(1, Ordering::Relaxed) < 12 {
                crate::log_println!("  key {:?} taken by process {} for its window {} (surface {})",
                                    c, owner, h, k);
            }
            return Some((c as u32, h));
        }
    }
    // Keys waiting on a surface this process does not own, said once:
    // the other way a key can be lost.
    static STRAY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    for k in 0..SURFACES {
        if !keys[k].is_empty() && !owned.iter().any(|&(_, ok)| ok == k)
            && STRAY.fetch_add(1, Ordering::Relaxed) < 3
        {
            crate::log_println!("  process {} asked for keys; {} wait on surface {}, which it does not own (it owns {:?})",
                                owner, keys[k].len(), k, owned);
        }
    }
    None
}

/// Takes a carved surface in, after the channel's memory is laid out.
pub fn adopt_surface(i: usize, fb: &'static mut [u8], stride_px: usize) {
    if i < SURFACES {
        IMAGE_AT.lock()[i][0] = fb.as_mut_ptr() as usize;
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
}

static WINDOWS: crate::lock::Mutex<Vec<Option<Window>>> = crate::lock::Mutex::new(Vec::new());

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
        reserved: 0,
        visible: false,
        surface: None,
        gpu_drawn: false,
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
        if w.width == width && w.height == height {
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

/// A key code meaning "the user resized this window's pane": the flag,
/// then the width in bits 12..23 and the height in bits 0..11. Past the
/// end of Unicode, like CLOSE_CODE.
pub const RESIZE_FLAG: u32 = 0x4000_0000;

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
                    } else if visible {
                        w.surface.map(|k| (k, visible, w.x, w.y,
                                           w.width, w.height))
                    } else {
                        // Hidden, so the surface goes back: there are
                        // two, and a program that hides a window it may
                        // never show again - PuTTY does, before its
                        // configuration box - would otherwise hold one
                        // forever. Its pixels are in its own frames, so
                        // showing it again only claims a surface and
                        // paints.
                        w.gpu_drawn = false;
                        w.surface.take().map(|k| (k, false, w.x, w.y,
                                                  w.width, w.height))
                    }
                }
                _ => None,
            }
        };
        match claim {
            Some((k, true, x, y, wd, ht)) => {
                WIN_EXTENT[k].store((wd as u64) << 32 | ht as u64, Ordering::Release);
                // Cleared before the window paints into it: the surface
                // may have held a bigger window before, and a pane made
                // larger than this window showed what was left of that
                // one below it - PuTTY's settings box under its terminal.
                clear_images(k, true);
                forget_asks(k);
                paint(handle);
                crate::commands::win_pane_open(k, x, y, wd, ht);
            }
            Some((k, false, ..)) => {
                // The card may be mapped onto it; it stops being before
                // the slot is anyone else's.
                crate::gpu::forget_surface(k);
                crate::commands::win_pane_close(k);
                point_away(k);
                forget_asks(k);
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
    let (x, y, width, height, frames, visible, surface, gpu_drawn) = {
        let windows = WINDOWS.lock();
        let Some(Some(w)) = windows.get(handle) else {
            return false;
        };
        (w.x, w.y, w.width, w.height, w.frames.clone(), w.visible,
         w.surface, w.gpu_drawn)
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
    let Some(mut row) = crate::heap::zeroed(stride) else { return false };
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
/// Takes a window off the screen for good: hidden, its pane closed and
/// its surface slot given back, so that the next window to show can
/// have it. A hide keeps the surface so that showing again is cheap;
/// a dialog that has ended is never shown again, and with two surfaces
/// the third dialog would otherwise never appear. The buffer stays
/// mapped until the process goes, because the program may still hold
/// a pointer into it.
pub fn release(handle: usize) {
    show(handle, false);
    let freed = {
        let mut windows = WINDOWS.lock();
        match windows.get_mut(handle) {
            Some(Some(w)) => {
                w.gpu_drawn = false;
                w.surface.take()
            }
            _ => None,
        }
    };
    if let Some(k) = freed {
        crate::gpu::forget_surface(k);
        point_away(k);
    }
}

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
    for handle in mine {
        destroy(handle);
    }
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
    if let Some(Some(w)) = WINDOWS.lock().get_mut(handle) {
        w.gpu_drawn = drawn;
    }
}

pub fn count() -> usize {
    WINDOWS.lock().iter().filter(|w| w.is_some()).count()
}
