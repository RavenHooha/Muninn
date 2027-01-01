//! What user32 draws, and what it draws on: a window's device context,
//! painting, the system's colours, edges and frames, the shape a window
//! is cut to, and layered windows.
//!
//! The contexts themselves are gdi32's. This file knows which surface a
//! window is on and where: a top-level window has a surface of its own, a
//! child is a place on its parent's, a dialog's control on the dialog's,
//! and a window only for messages has none, so that what is drawn on it
//! goes nowhere - as on Windows, where nobody sees it either.
//!
//! Not here, though Windows has it: a window's shape limits what is drawn
//! on it, but the desktop shows its pane whole.
//!
//! A window that is see-through is shown so. Three things a program does
//! make it one, and the kernel is told what they come to together
//! (`composition`): a layered window given its attributes - a weight
//! over all of it, a colour that is not drawn - or given its picture,
//! whose pixels carry their own alpha; a window whose frame was extended
//! over all of it, which Chromium does to every menu, tooltip and bubble
//! so that their rounded corners and shadows show what is behind them;
//! and a swapchain that asked for its alpha to count.

use crate::queue::send;
use crate::wm::{self, WS_CHILD};
use crate::{fail, Handle, PaintStruct, Rect, WindowPos, COMPOSE, DESKTOP, ERROR_INVALID_HANDLE,
            ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE, RESIZE, REFUSED, WM_WINDOWPOSCHANGED,
            WM_WINDOWPOSCHANGING};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::{null, null_mut};

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_window_dc(window: Handle, glass: u64, place: *const Rect, shape: Handle) -> Handle;
    fn muninn_window_dc_moved(dc: Handle, glass: u64, place: *const Rect, shape: Handle) -> i32;
    fn muninn_dc_window(dc: Handle) -> Handle;
    fn muninn_screen_dc() -> Handle;
    fn muninn_dc_kind(dc: Handle) -> i32;
    fn muninn_lasting_brush(colour: u32) -> Handle;
    pub(crate) fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32;
    fn GdiFlush() -> i32;
    fn muninn_gdi_objects(most: i32) -> u32;
    pub(crate) fn DeleteDC(dc: Handle) -> i32;
    pub(crate) fn DeleteObject(object: Handle) -> i32;
    pub(crate) fn SelectObject(dc: Handle, object: Handle) -> Handle;
    pub(crate) fn GetObjectType(object: Handle) -> u32;
    pub(crate) fn GetObjectW(object: Handle, room: i32, out: *mut u8) -> i32;
    pub(crate) fn CreateSolidBrush(colour: u32) -> Handle;
    pub(crate) fn PatBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    pub(crate) fn BitBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, rop: u32) -> i32;
    fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> Handle;
    fn CombineRgn(into: Handle, a: Handle, b: Handle, mode: i32) -> i32;
    fn GetRgnBox(region: Handle, into: *mut Rect) -> i32;
    pub(crate) fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, from: *const u8) -> Handle;
    fn CreatePatternBrush(bitmap: Handle) -> Handle;
    fn SetBrushOrgEx(dc: Handle, x: i32, y: i32, was: *mut i32) -> i32;
    pub(crate) fn SetTextColor(dc: Handle, colour: u32) -> u32;
    pub(crate) fn SetBkColor(dc: Handle, colour: u32) -> u32;
    pub(crate) fn GetStockObject(which: i32) -> Handle;
    fn Polygon(dc: Handle, points: *const i32, n: i32) -> i32;
}

const PATCOPY: u32 = 0x00F0_0021;
const PATINVERT: u32 = 0x005A_0049;
const DSTINVERT: u32 = 0x0055_0009;
pub(crate) const SRCCOPY: u32 = 0x00CC_0020;
const RGN_AND: i32 = 1;
const RGN_COPY: i32 = 5;
const ERROR_DC_NOT_FOUND: u32 = 1425;

/// How many drawing objects the program has, or the most it had.
pub(crate) fn objects(most: bool) -> u32 {
    unsafe { muninn_gdi_objects(most as i32) }
}

// ---- what is kept beside the window --------------------------------------

/// What `SetLayeredWindowAttributes` said, or that the window's picture
/// comes from `UpdateLayeredWindow`.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    Not,
    Attributes { key: u32, alpha: u8, flags: u32 },
    /// Whether the picture's pixels carry their own alpha, how solid all
    /// of it is, and the colour that is not drawn, if there is one.
    Picture { pixels: bool, constant: u8, key: Option<u32> },
}

/// What a window has here that few windows have.
struct Beside {
    window: usize,
    /// The region it is cut to: this file's own copy.
    shape: usize,
    /// The one context of a window whose class says it keeps one.
    own_dc: usize,
    layer: Layer,
    /// Its frame was extended over all of it (dwmapi): what it draws is
    /// blended by its own alpha.
    sheet: bool,
    /// A swapchain on it asked for its alpha to count.
    swapchain: bool,
    /// That its frame was asked part of the way in, which changes
    /// nothing here, has been said in the log.
    part_said: bool,
    /// What the kernel was last told of how it is composed.
    told: u64,
}

struct Kept {
    lock: UnsafeCell<usize>,
    all: UnsafeCell<Vec<Beside>>,
    /// The brushes of the system's colours, made when first asked for.
    brushes: UnsafeCell<[usize; COLOURS.len()]>,
}
unsafe impl Sync for Kept {}
static KEPT: Kept = Kept {
    lock: UnsafeCell::new(0), all: UnsafeCell::new(Vec::new()), brushes: UnsafeCell::new([0; COLOURS.len()]),
};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

/// `f` calls nothing that asks for this lock again. gdi32 has its own and
/// never calls here.
fn kept<R>(f: impl FnOnce(&Kept) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(KEPT.lock.get());
        let r = f(&KEPT);
        ReleaseSRWLockExclusive(KEPT.lock.get());
        r
    }
}

/// What is kept for a window, made if it is wanted and is not there.
fn beside<R>(window: Handle, make: bool, f: impl FnOnce(&mut Beside) -> R) -> Option<R> {
    kept(|k| {
        let all = unsafe { &mut *k.all.get() };
        let i = match all.iter().position(|b| b.window == window as usize) {
            Some(i) => i,
            None if make => {
                all.push(Beside { window: window as usize, shape: 0, own_dc: 0, layer: Layer::Not,
                                  sheet: false, swapchain: false, part_said: false, told: SOLID });
                all.len() - 1
            }
            None => return None,
        };
        Some(f(&mut all[i]))
    })
}

/// A window is no more: what was kept for it goes.
pub(crate) fn window_gone(window: Handle) {
    let was = kept(|k| {
        let all = unsafe { &mut *k.all.get() };
        all.iter().position(|b| b.window == window as usize).map(|i| all.swap_remove(i))
    });
    if let Some(b) = was {
        unsafe {
            if b.shape != 0 { DeleteObject(b.shape as Handle); }
            if b.own_dc != 0 { DeleteDC(b.own_dc as Handle); }
        }
    }
}

// ---- where a window is drawn ------------------------------------------------

/// A surface, or that there is none to be had; where on it the window is,
/// if it is not all of it; and what of that may be drawn on.
struct Where {
    glass: u64,
    place: Option<Rect>,
    /// Made for the asker, who deletes it.
    shape: Handle,
}

fn shape_of(window: Handle) -> usize {
    beside(window, false, |b| b.shape).unwrap_or(0)
}

/// None where every surface a process may have is taken.
fn where_is(window: Handle) -> Option<Where> {
    let whole = |glass: u64| Where { glass, place: None, shape: null_mut() };
    if let (Some((x, y, w, h)), Some(dialog)) = (crate::dialog::control_rect(window), crate::dialog::control_parent(window)) {
        let mut on = whole(wm::glass_made(dialog)? as u64);
        on.place = Some(Rect { left: x, top: y, right: x + w, bottom: y + h });
        return Some(on);
    }
    let copy = |of: usize| unsafe {
        let r = CreateRectRgn(0, 0, 0, 0);
        CombineRgn(r, of as Handle, null_mut(), RGN_COPY);
        r
    };
    let own = shape_of(window);
    let mut shape = if own != 0 { copy(own) } else { null_mut() };
    let (mut up, mut x, mut y) = (window, 0, 0);
    let mut size = None;
    while wm::style(up) & WS_CHILD != 0 {
        let Some((cx, cy, w, h)) = crate::place_of(up) else { break };
        size.get_or_insert((w, h));
        (x, y) = (x + cx, y + cy);
        up = wm::GetParent(up);
        // A child is seen only where all it is in is.
        if let Some((_, _, w, h)) = crate::place_of(up) {
            unsafe {
                let r = CreateRectRgn(-x, -y, w - x, h - y);
                if shape.is_null() {
                    shape = r;
                } else {
                    CombineRgn(shape, shape, r, RGN_AND);
                    DeleteObject(r);
                }
            }
        }
    }
    let nowhere = wm::with(|s| s.window(up).is_none_or(|w| w.message_only || (w.glass.is_none() && !w.shows())));
    let glass = if nowhere { REFUSED } else {
        match wm::glass_made(up) {
            Some(g) => g as u64,
            None => {
                if !shape.is_null() { unsafe { DeleteObject(shape) }; }
                return None;
            }
        }
    };
    let place = size.map(|(w, h)| Rect { left: x, top: y, right: x + w, bottom: y + h });
    Some(Where { glass, place, shape })
}

fn exists(window: Handle) -> bool {
    crate::dialog::control_rect(window).is_some() || wm::with(|s| s.window(window).is_some())
}

const CS_OWNDC: usize = 0x20;

fn context(window: Handle) -> Handle {
    if window.is_null() || window == DESKTOP {
        return unsafe { muninn_screen_dc() };
    }
    if !exists(window) {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    let lasting = crate::dialog::control_rect(window).is_none() && wm::GetClassLongPtrW(window, -26) & CS_OWNDC != 0;
    let Some(on) = where_is(window) else {
        fail(8); // ERROR_NOT_ENOUGH_MEMORY
        return null_mut();
    };
    let place = on.place.as_ref().map_or(null(), |p| p as *const Rect);
    unsafe {
        let had = if lasting { beside(window, false, |b| b.own_dc).unwrap_or(0) } else { 0 };
        let dc = if had != 0 && muninn_window_dc_moved(had as Handle, on.glass, place, on.shape) != 0 {
            had as Handle
        } else {
            let dc = muninn_window_dc(window, on.glass, place, on.shape);
            if lasting && !dc.is_null() {
                beside(window, true, |b| b.own_dc = dc as usize);
            }
            dc
        };
        if !on.shape.is_null() {
            DeleteObject(on.shape);
        }
        dc
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetDC(window: Handle) -> Handle {
    context(window)
}

/// A window here has no frame of its own - the desktop draws the pane
/// round it - so all of it is its client area.
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowDC(window: Handle) -> Handle {
    context(window)
}

/// What was drawn on contexts not given back is seen too, once the
/// program asks for its next message: some keep one and never let go.
pub(crate) fn drawn_so_far() {
    unsafe { GdiFlush() };
}

/// Gives a context back, and what was drawn on it is seen. Which window
/// is named does not matter, to Windows either.
#[unsafe(no_mangle)]
pub extern "win64" fn ReleaseDC(_window: Handle, dc: Handle) -> i32 {
    unsafe {
        if !matches!(muninn_dc_kind(dc), 1 | 2) {
            fail(ERROR_DC_NOT_FOUND);
            return 0;
        }
        GdiFlush();
        let own = kept(|k| (&*k.all.get()).iter().any(|b| b.own_dc == dc as usize));
        if !own {
            DeleteDC(dc);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn WindowFromDC(dc: Handle) -> Handle {
    unsafe {
        if muninn_dc_kind(dc) == 1 { DESKTOP } else { muninn_dc_window(dc) }
    }
}

// ---- painting -----------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BeginPaint(window: Handle, paint: *mut PaintStruct) -> Handle {
    unsafe {
        if window.is_null() || paint.is_null() || !exists(window) {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return null_mut();
        }
        let dc = context(window);
        core::ptr::write_bytes(paint, 0, 1);
        (*paint).hdc = dc;
        crate::GetClientRect(window, &raw mut (*paint).paint);
        dc
    }
}

/// Ends a paint, and puts what was painted on the screen: here rather
/// than at every call, so that a half-drawn picture is never seen.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EndPaint(window: Handle, paint: *const PaintStruct) -> i32 {
    unsafe {
        if !paint.is_null() && !(*paint).hdc.is_null() {
            ReleaseDC(window, (*paint).hdc);
        }
        crate::set_dirty(window, false) as i32
    }
}

// ---- the system's colours --------------------------------------------------------

/// Windows' own, by their numbers, as COLORREFs: 25 and 29 on are ones it
/// has given no name in the old headers.
const COLOURS: [u32; 31] = [
    0xC8C8C8, 0x000000, 0xD1B499, 0xDBCDBF, 0xF0F0F0, 0xFFFFFF, 0x646464, 0x000000,
    0x000000, 0x000000, 0xB4B4B4, 0xFCF7F4, 0xABABAB, 0xD47800, 0xFFFFFF, 0xF0F0F0,
    0xA0A0A0, 0x6D6D6D, 0x000000, 0x000000, 0xFFFFFF, 0x696969, 0xE3E3E3, 0x000000,
    0xE1FFFF, 0x000000, 0xCC6600, 0xEAD1B9, 0xF2E4D7, 0xD47800, 0xF0F0F0,
];
const WINDOW: usize = 5;
const FRAME: usize = 6;
const FACE: usize = 15;
const SHADOW: usize = 16;
const TEXT: usize = 18;
const HILIGHT: usize = 20;
const DARK: usize = 21;
const LIGHT: usize = 22;

#[unsafe(no_mangle)]
pub extern "win64" fn GetSysColor(index: i32) -> u32 {
    COLOURS.get(index as usize).copied().unwrap_or(0)
}

/// The same brush each time, and nobody's to delete.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSysColorBrush(index: i32) -> Handle {
    let Some(&colour) = COLOURS.get(index as usize) else { return null_mut() };
    kept(|k| unsafe {
        let b = &mut (&mut *k.brushes.get())[index as usize];
        if *b == 0 {
            *b = muninn_lasting_brush(colour) as usize;
        }
        *b as Handle
    })
}

// ---- filling ------------------------------------------------------------------------

const OBJ_PEN: u32 = 1;
const OBJ_BRUSH: u32 = 2;
const PS_NULL: u32 = 5;

/// A brush as these calls take one: a handle, or a colour's number and
/// one, as a window class names its background.
fn brush_of(brush: Handle) -> Option<Handle> {
    let v = brush as usize;
    let b = if (1..=COLOURS.len()).contains(&v) { GetSysColorBrush(v as i32 - 1) } else { brush };
    (unsafe { GetObjectType(b) } == OBJ_BRUSH).then_some(b)
}

/// With one brush selected, for as long as `f` runs. A pen will do too, for
/// its colour. Given what is neither, Windows paints with the brush the
/// context has.
fn with_brush(dc: Handle, brush: Handle, f: impl FnOnce()) {
    unsafe {
        let mut made = null_mut();
        let mut pen = [0u32; 4]; // LOGPEN: style, width (two numbers), colour
        let use_it = match brush_of(brush) {
            None if GetObjectW(brush, 16, pen.as_mut_ptr().cast()) == 16 && GetObjectType(brush) == OBJ_PEN => {
                if pen[0] == PS_NULL {
                    return;
                }
                made = CreateSolidBrush(pen[3]);
                Some(made)
            }
            b => b,
        };
        let was = use_it.map(|b| SelectObject(dc, b));
        f();
        if let Some(was) = was {
            SelectObject(dc, was);
        }
        if !made.is_null() {
            DeleteObject(made);
        }
    }
}

/// The four sides of a rectangle, one pixel wide. The upright ones leave
/// the corners to the others, whatever that comes to in a flat rectangle.
fn sides(dc: Handle, r: &Rect, rop: u32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    unsafe {
        PatBlt(dc, r.left, r.top, w, 1, rop);
        PatBlt(dc, r.left, r.bottom - 1, w, 1, rop);
        PatBlt(dc, r.left, r.top + 1, 1, h - 2, rop);
        PatBlt(dc, r.right - 1, r.top + 1, 1, h - 2, rop);
    }
}

/// What kind of context one is; 0 for none.
pub(crate) fn kind(dc: Handle) -> i32 {
    unsafe { muninn_dc_kind(dc) }
}

fn is_dc(dc: Handle) -> bool {
    let is = kind(dc) != 0;
    if !is {
        fail(ERROR_INVALID_HANDLE);
    }
    is
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let r = unsafe { rect.read_unaligned() };
    with_brush(dc, brush, || unsafe {
        PatBlt(dc, r.left, r.top, r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top), PATCOPY);
    });
    1
}

/// One unit of border, inside the rectangle.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FrameRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let r = unsafe { rect.read_unaligned() };
    if r.right < r.left || r.bottom < r.top {
        return 0;
    }
    // Unlike FillRect it knows no colours by number.
    let brush = if (brush as usize) <= COLOURS.len() { null_mut() } else { brush };
    with_brush(dc, brush, || sides(dc, &r, PATCOPY));
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InvertRect(dc: Handle, rect: *const Rect) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let r = unsafe { rect.read_unaligned() };
    unsafe { PatBlt(dc, r.left, r.top, r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top), DSTINVERT) }
}

/// A brush of every other pixel. Whoever makes it deletes it.
fn chequered() -> Handle {
    const EVERY_OTHER: [u16; 8] = [0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA];
    unsafe {
        let b = CreateBitmap(8, 8, 1, 1, EVERY_OTHER.as_ptr() as *const u8);
        let brush = CreatePatternBrush(b);
        DeleteObject(b);
        brush
    }
}

/// A dotted border that a second drawing takes away again.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawFocusRect(dc: Handle, rect: *const Rect) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let r = unsafe { rect.read_unaligned() };
    if r.right < r.left || r.bottom < r.top {
        return 0;
    }
    let brush = chequered();
    unsafe {
        let mut was = [0i32; 2];
        SetBrushOrgEx(dc, 0, 0, was.as_mut_ptr());
        with_brush(dc, brush, || sides(dc, &r, PATINVERT));
        SetBrushOrgEx(dc, was[0], was[1], null_mut());
        DeleteObject(brush);
    }
    1
}

// ---- edges --------------------------------------------------------------------------------

const BF_LEFT: u32 = 1;
const BF_TOP: u32 = 2;
const BF_RIGHT: u32 = 4;
const BF_BOTTOM: u32 = 8;
const BF_RECT: u32 = 15;
const BF_DIAGONAL: u32 = 0x10;
const BF_MIDDLE: u32 = 0x800;
const BF_SOFT: u32 = 0x1000;
const BF_ADJUST: u32 = 0x2000;
const BF_FLAT: u32 = 0x4000;
const BF_MONO: u32 = 0x8000;
const RAISED: u32 = 5;
const SUNKEN: u32 = 10;

fn fill(dc: Handle, l: i32, t: i32, r: i32, b: i32, colour: usize) {
    unsafe { muninn_fill(dc, l, t, r - l, b - t, COLOURS[colour]) };
}

/// The colours of one of an edge's two lines: above and to the left, and
/// below and to the right. `kind` is 1 for raised and 2 for sunken.
fn line_colours(kind: u32, inner: bool, flags: u32) -> (usize, usize) {
    if flags & BF_MONO != 0 {
        return if inner { (WINDOW, WINDOW) } else { (FRAME, FRAME) };
    }
    if flags & BF_FLAT != 0 {
        return if inner { (FACE, FACE) } else { (SHADOW, SHADOW) };
    }
    let soft = flags & BF_SOFT != 0;
    match (kind, inner) {
        (1, false) => (if soft { HILIGHT } else { LIGHT }, DARK),
        (1, true) => (if soft { LIGHT } else { HILIGHT }, SHADOW),
        (_, false) => (if soft { DARK } else { SHADOW }, HILIGHT),
        (_, true) => (if soft { SHADOW } else { DARK }, LIGHT),
    }
}

/// An edge of up to two lines, given what is left inside it.
fn draw_edge(dc: Handle, r: &mut Rect, edge: u32, flags: u32) -> bool {
    // Nowhere to draw an edge that was asked for.
    if edge & 15 != 0 && flags & (BF_RECT | BF_DIAGONAL | BF_MIDDLE) == 0 {
        return false;
    }
    let whole = *r;
    let slanted = flags & BF_DIAGONAL != 0;
    for (kind, within) in [(edge & 3, false), (edge >> 2 & 3, true)] {
        if kind == 0 {
            continue;
        }
        // A line cannot be raised and sunken both, unless that makes no
        // difference to its colour.
        if kind == 3 && flags & (BF_FLAT | BF_MONO) == 0 {
            *r = whole;
            return false;
        }
        let (above, below) = line_colours(kind, within, flags);
        if slanted {
            slant(dc, r, if flags & BF_BOTTOM != 0 { below } else { above }, flags, false);
            continue;
        }
        // Each side takes its line off the rectangle before the next is
        // drawn, which is what settles the corners.
        if flags & BF_RIGHT != 0 {
            r.right -= 1;
            fill(dc, r.right, r.top, r.right + 1, r.bottom, below);
        }
        if flags & BF_BOTTOM != 0 {
            r.bottom -= 1;
            fill(dc, r.left, r.bottom, r.right, r.bottom + 1, below);
        }
        if flags & BF_LEFT != 0 {
            fill(dc, r.left, r.top, r.left + 1, r.bottom, above);
            r.left += 1;
        }
        if flags & BF_TOP != 0 {
            fill(dc, r.left, r.top, r.right, r.top + 1, above);
            r.top += 1;
        }
    }
    if flags & BF_MIDDLE != 0 {
        let colour = if flags & BF_MONO != 0 { WINDOW } else { FACE };
        if slanted {
            slant(dc, &mut { *r }, colour, flags, true);
        } else {
            fill(dc, r.left, r.top, r.right, r.bottom, colour);
        }
    }
    true
}

/// A line from corner to corner, in steps of whole pixels along the longer
/// side, or all there is to one side of it. The rectangle loses a step on
/// the side the next line belongs to. It falls to the right when the sides
/// named are the upper left or the lower right ones, and rises otherwise.
fn slant(dc: Handle, r: &mut Rect, colour: usize, flags: u32, area: bool) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let falls = matches!(flags & BF_RECT, 3 | 12);
    let from_left = flags & BF_TOP != 0;
    let from_top = flags & BF_RIGHT != 0;
    let (sx, sy) = if w >= h { (w / h, 1) } else { (1, h / w) };
    for i in 0..w.min(h) {
        let x = r.left + i * sx;
        let y = if falls { r.top + i * sy } else { r.bottom - (i + 1) * sy };
        let (mut x0, mut x1, mut y0, mut y1) = (x, x + sx, y, y + sy);
        if area && w >= h {
            if from_left { x1 = r.right } else { x0 = r.left }
        } else if area {
            // Windows goes down from a rising line whichever side is meant.
            if falls && !from_top { y0 = r.top } else { y1 = r.bottom }
        }
        fill(dc, x0, y0, x1, y1, colour);
    }
    if from_left { r.left += sx } else { r.right -= sx }
    if from_top { r.top += sy } else { r.bottom -= sy }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawEdge(dc: Handle, rect: *mut Rect, edge: u32, flags: u32) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let mut r = unsafe { rect.read_unaligned() };
    let good = draw_edge(dc, &mut r, edge, flags);
    if flags & BF_ADJUST != 0 {
        unsafe { rect.write_unaligned(r) };
    }
    good as i32
}

// ---- the parts of controls ---------------------------------------------------------------------

const DFCS_INACTIVE: u32 = 0x100;
const DFCS_PUSHED: u32 = 0x200;
const DFCS_CHECKED: u32 = 0x400;
const DFCS_ADJUST: u32 = 0x2000;
const DFCS_FLAT: u32 = 0x4000;
const DFCS_MONO: u32 = 0x8000;

/// A shape on a grid of sixteen, put in the middle of a rectangle at the
/// size of its shorter side.
fn glyph(dc: Handle, r: &Rect, points: &[(i32, i32)], colour: usize, down: i32) {
    let side = (r.right - r.left).min(r.bottom - r.top);
    let (x, y) = ((r.left + r.right - side) / 2 + down, (r.top + r.bottom - side) / 2 + down);
    let at: Vec<[i32; 2]> = points.iter().map(|p| [x + (p.0 * side + 8) / 16, y + (p.1 * side + 8) / 16]).collect();
    unsafe {
        let brush = GetSysColorBrush(colour as i32);
        // No pen: the outline would make a small shape a pixel fatter.
        let pen = SelectObject(dc, GetStockObject(8));
        with_brush(dc, brush, || { Polygon(dc, at.as_ptr() as *const i32, at.len() as i32); });
        SelectObject(dc, pen);
    }
}

/// The marks, each of one or more outlines. They are this system's own:
/// Windows takes them from a font it has for the purpose.
type Outline = &'static [(i32, i32)];
const CLOSE: &[Outline] = &[&[(3, 4), (5, 4), (12, 11), (12, 12), (10, 12), (3, 5)], &[(10, 4), (12, 4), (12, 5), (5, 12), (3, 12), (3, 11)]];
const MINIMISE: &[Outline] = &[&[(3, 11), (10, 11), (10, 13), (3, 13)]];
const MAXIMISE: &[Outline] = &[&[(3, 3), (13, 3), (13, 5), (3, 5)], &[(3, 5), (4, 5), (4, 13), (3, 13)], &[(12, 5), (13, 5), (13, 13), (12, 13)], &[(4, 12), (12, 12), (12, 13), (4, 13)]];
const RESTORE: &[Outline] = &[
    &[(5, 3), (12, 3), (12, 5), (5, 5)], &[(11, 5), (12, 5), (12, 9), (11, 9)], &[(5, 5), (6, 5), (6, 6), (5, 6)],
    &[(3, 6), (10, 6), (10, 8), (3, 8)], &[(3, 8), (4, 8), (4, 13), (3, 13)], &[(9, 8), (10, 8), (10, 13), (9, 13)], &[(4, 12), (9, 12), (9, 13), (4, 13)],
];
const HELP: &[Outline] = &[&[(4, 6), (4, 4), (6, 3), (10, 3), (12, 4), (12, 7), (9, 9), (9, 10), (7, 10), (7, 8), (10, 6), (10, 5), (6, 5), (6, 6)], &[(7, 11), (9, 11), (9, 13), (7, 13)]];
const UP: &[Outline] = &[&[(8, 5), (13, 10), (3, 10)]];
const DOWN: &[Outline] = &[&[(3, 6), (13, 6), (8, 11)]];
const LEFT: &[Outline] = &[&[(5, 8), (10, 3), (10, 13)]];
const RIGHT: &[Outline] = &[&[(6, 3), (11, 8), (6, 13)]];

fn marks(dc: Handle, r: &Rect, what: &[Outline], colour: usize, down: i32) {
    what.iter().for_each(|o| glyph(dc, r, o, colour, down));
}

/// The columns or rows of a disc that wide: how far in each row begins.
fn disc_from(wide: i32, y: i32) -> Option<i32> {
    let down = 2 * y + 1 - wide;
    (0..wide / 2).find(|&x| (2 * x + 1 - wide).pow(2) + down * down < wide * wide)
}

/// A disc whose upper left half has one colour and whose lower right half
/// has another.
fn disc(dc: Handle, l: i32, t: i32, wide: i32, above: usize, below: usize) {
    for y in 0..wide {
        let Some(from) = disc_from(wide, y) else { continue };
        let to = wide - from;
        let turn = (if 2 * y < wide { wide - y } else { wide - 1 - y }).clamp(from, to);
        fill(dc, l + from, t + y, l + turn, t + y + 1, above);
        fill(dc, l + turn, t + y, l + to, t + y + 1, below);
    }
}

/// The face and white by turns.
fn chequer(dc: Handle, r: &Rect) {
    unsafe {
        let (text, back) = (SetTextColor(dc, COLOURS[FACE]), SetBkColor(dc, COLOURS[HILIGHT]));
        let brush = chequered();
        with_brush(dc, brush, || { PatBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, PATCOPY); });
        DeleteObject(brush);
        SetTextColor(dc, text);
        SetBkColor(dc, back);
    }
}

/// A button's frame and ground. One that stays down is chequered.
fn button(dc: Handle, r: &mut Rect, state: u32, soft: u32) {
    let edge = if state & (DFCS_PUSHED | DFCS_CHECKED) != 0 { SUNKEN } else { RAISED };
    draw_edge(dc, r, edge, BF_RECT | soft | state & (DFCS_FLAT | DFCS_MONO));
    if state & DFCS_CHECKED != 0 && state & DFCS_FLAT == 0 {
        chequer(dc, r);
    } else {
        fill(dc, r.left, r.top, r.right, r.bottom, if state & DFCS_MONO != 0 { WINDOW } else { FACE });
    }
}

/// A tick in the middle of a square: down to the right, then up.
fn tick(dc: Handle, r: &Rect, colour: usize) {
    let side = r.right - r.left;
    let (wide, thick) = (side * 7 / 9, (side / 3).max(1));
    let turn = wide * 2 / 7;
    let low = wide - 1 - turn;
    let (l, t) = (r.left + (side - wide) / 2, r.top + (side - low - thick) / 2);
    for x in 0..wide {
        let y = t + low - (x - turn).abs();
        fill(dc, l + x, y, l + x + 1, y + thick, colour);
    }
}

/// The square or the round of a check box or a radio button.
fn box_or_round(dc: Handle, r: &Rect, state: u32) {
    let side = (r.right - r.left).min(r.bottom - r.top);
    let l = r.left + (r.right - r.left - side) / 2;
    let t = r.top + (r.bottom - r.top - side) / 2;
    let inside = if state & (DFCS_INACTIVE | DFCS_PUSHED) != 0 { FACE } else { WINDOW };
    let mut ink = if state & DFCS_INACTIVE != 0 { SHADOW } else { TEXT };
    let plain = state & (DFCS_FLAT | DFCS_MONO) != 0;
    if state & 7 != 0 {
        let wide = if side > 12 { side - 1 } else { side } & !1;
        let (l, t) = (l + (side - wide + 1) / 2, t + (side - wide) / 2);
        // The two pictures a program lays over each other itself: the
        // button on black, and white with a hole for it.
        match state & 7 {
            1 | 5 => fill(dc, r.left, r.top, r.right, r.bottom, TEXT),
            2 | 3 | 6 | 7 => {
                fill(dc, r.left, r.top, r.right, r.bottom, WINDOW);
                return disc(dc, l, t, wide, TEXT, TEXT);
            }
            _ => {}
        }
        let ring = |inner| if plain { (FRAME, FRAME) } else { line_colours(2, inner, 0) };
        let (outer, inner) = (ring(false), ring(true));
        disc(dc, l, t, wide, outer.0, outer.1);
        disc(dc, l + 1, t + 1, wide - 2, inner.0, inner.1);
        disc(dc, l + 2, t + 2, wide - 4, inside, inside);
        if state & DFCS_CHECKED != 0 {
            let dot = (wide * 2 / 5 + 1) & !1;
            disc(dc, l + (wide - dot) / 2, t + (wide - dot) / 2, dot, ink, ink);
        }
        return;
    }
    let mut at = Rect { left: l, top: t, right: l + side, bottom: t + side };
    if plain {
        fill(dc, at.left, at.top, at.right, at.bottom, FRAME);
        at = Rect { left: l + 2, top: t + 2, right: l + side - 2, bottom: t + side - 2 };
    } else {
        draw_edge(dc, &mut at, SUNKEN, BF_RECT);
    }
    if at.right <= at.left {
        return;
    }
    // Neither yes nor no.
    if state & 0x408 == 0x408 && state & (DFCS_INACTIVE | DFCS_PUSHED) == 0 {
        chequer(dc, &at);
        ink = SHADOW;
    } else {
        fill(dc, at.left, at.top, at.right, at.bottom, inside);
        if state & 8 != 0 {
            ink = SHADOW;
        }
    }
    if state & DFCS_CHECKED != 0 {
        tick(dc, &at, ink);
    }
}

/// The corner by which a window is made larger: three ridges across the
/// lower right corner, or the lower left one.
fn grip(dc: Handle, r: &Rect, state: u32) {
    let plain = state & (DFCS_FLAT | DFCS_MONO) != 0;
    fill(dc, r.left, r.top, r.right, r.bottom, if plain { WINDOW } else { FACE });
    let n = (r.right - r.left).min(r.bottom - r.top);
    let step = ((n + 2) / 4).max(2);
    for k in 0..(3 * step).min(n) {
        let colour = match k % step {
            0 if step > 3 => continue,
            _ if plain => FRAME,
            at if at == step - 1 => HILIGHT,
            _ => SHADOW,
        };
        for i in 0..=k {
            let x = if state & 0x10 != 0 { r.right - n + i } else { r.right - 1 - i };
            let y = r.bottom - 1 - (k - i);
            fill(dc, x, y, x + 1, y + 1, colour);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawFrameControl(dc: Handle, rect: *mut Rect, kind: u32, state: u32) -> i32 {
    if rect.is_null() || !is_dc(dc) {
        return 0;
    }
    let whole = unsafe { rect.read_unaligned() };
    let mut r = whole;
    let down = (state & DFCS_PUSHED != 0) as i32;
    let ink = if state & DFCS_INACTIVE != 0 { SHADOW } else { TEXT };
    let mut known = true;
    // Off the frame, also where it is laid down twice.
    let clear = Rect { left: whole.left + 1, top: whole.top + 1, right: whole.right - 1, bottom: whole.bottom - 1 };
    let mark = |what: &[Outline]| {
        if ink == SHADOW {
            // Out of use: cut into the face, lit from the upper left.
            marks(dc, &clear, what, HILIGHT, down + 1);
        }
        marks(dc, &clear, what, ink, down);
    };
    match kind {
        // DFC_CAPTION
        1 => {
            button(dc, &mut r, state, BF_SOFT);
            mark(match state & 0xFF {
                0 => CLOSE,
                1 => MINIMISE,
                2 => MAXIMISE,
                3 => RESTORE,
                _ => HELP,
            });
        }
        // DFC_MENU and DFC_POPUPMENU: a mark on the menu's own ground.
        2 | 5 => {
            fill(dc, r.left, r.top, r.right, r.bottom, WINDOW);
            match (kind, state & 0xFF) {
                (5, _) => marks(dc, &whole, CLOSE, ink, 0),
                (_, 1) => {
                    let side = (r.right - r.left).min(r.bottom - r.top);
                    let (l, t) = ((r.left + r.right - side) / 2, (r.top + r.bottom - side) / 2);
                    let edge = side / 6;
                    tick(dc, &Rect { left: l + edge, top: t + edge, right: l + side - edge, bottom: t + side - edge }, ink);
                }
                (_, 2) => {
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let n = w.min(h) * 6 / 14;
                    let (l, t) = (r.left + (w - n) / 2, r.top + (h - n) / 2);
                    disc(dc, l, t, n, ink, ink);
                }
                (_, 4) => marks(dc, &whole, LEFT, ink, 0),
                _ => marks(dc, &whole, RIGHT, ink, 0),
            }
        }
        // DFC_SCROLL
        3 => match state & 0xFF {
            8 | 0x10 => grip(dc, &r, state),
            way => {
                button(dc, &mut r, state, 0);
                mark(match way {
                    0 => UP,
                    1 | 5 => DOWN,
                    2 => LEFT,
                    _ => RIGHT,
                });
            }
        },
        // DFC_BUTTON
        4 if state & 0x10 == 0 => box_or_round(dc, &r, state),
        _ => {
            button(dc, &mut r, state, BF_SOFT);
            known = kind == 4;
        }
    }
    if state & DFCS_ADJUST != 0 {
        unsafe { rect.write_unaligned(r) };
    }
    known as i32
}

// ---- the shape of a window ------------------------------------------------------------------------

/// `NCCALCSIZE_PARAMS`.
#[repr(C)]
struct CalcSize {
    rects: [Rect; 3],
    pos: *mut WindowPos,
}

const WM_NCCALCSIZE: u32 = 0x0083;
const SWP_FRAMECHANGED: u32 = 0x20;

/// Cuts a window to a region, which is the system's from then on; none
/// makes it whole again. The window hears of a change of its frame.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWindowRgn(window: Handle, region: Handle, _redraw: i32) -> i32 {
    unsafe {
        let Some((x, y, w, h)) = crate::place_of(window) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        let mut new = null_mut();
        if !region.is_null() {
            new = CreateRectRgn(0, 0, 0, 0);
            if CombineRgn(new, region, null_mut(), RGN_COPY) == 0 {
                DeleteObject(new);
                fail(0);
                return 0;
            }
            DeleteObject(region);
        }
        let mut pos = WindowPos {
            window, after: null_mut(), x: 0, y: 0, cx: 0, cy: 0,
            flags: SWP_FRAMECHANGED | crate::SWP_NOSIZE | crate::SWP_NOMOVE | crate::SWP_NOZORDER | crate::SWP_NOACTIVATE,
        };
        send(window, WM_WINDOWPOSCHANGING, 0, &raw mut pos as isize, true);
        let r = Rect { left: x, top: y, right: x + w, bottom: y + h };
        let mut sizes = CalcSize { rects: [r, r, r], pos: &raw mut pos };
        send(window, WM_NCCALCSIZE, 1, &raw mut sizes as isize, true);
        // It may have been taken down in answer.
        let was = if exists(window) { beside(window, true, |b| core::mem::replace(&mut b.shape, new as usize)) } else { Some(new as usize) };
        if let Some(old) = was.filter(|&o| o != 0) {
            DeleteObject(old as Handle);
        }
        (pos.x, pos.y, pos.cx, pos.cy) = (x, y, w, h);
        pos.flags |= crate::SWP_NOCLIENTSIZE | crate::SWP_NOCLIENTMOVE;
        send(window, WM_WINDOWPOSCHANGED, 0, &raw mut pos as isize, true);
        1
    }
}

/// The region a window is cut to: 0 where it is whole, else what kind.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowRgn(window: Handle, into: Handle) -> i32 {
    if !exists(window) {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let shape = shape_of(window);
    if shape == 0 { 0 } else { unsafe { CombineRgn(into, shape as Handle, null_mut(), RGN_COPY) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowRgnBox(window: Handle, into: *mut Rect) -> i32 {
    if !exists(window) {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let shape = shape_of(window);
    if shape == 0 || into.is_null() { 0 } else { unsafe { GetRgnBox(shape as Handle, into) } }
}

// ---- layered windows, and others that are seen through ---------------------------------------------

const WS_EX_LAYERED: u32 = 0x0008_0000;
const LWA_COLORKEY: u32 = 1;
const LWA_ALPHA: u32 = 2;

/// What the kernel is told of a window laid down whole: solid, and
/// nothing else.
const SOLID: u64 = 255 << 8;

/// Tells the kernel how a window is to be put over what is under it, if
/// that has changed: what its layered state, its frame and its swapchain
/// ask together. `new` is a window the kernel has only now a number for,
/// which has been told nothing yet.
///
/// The word: bit 0, its pixels' own alpha counts; bit 1, a colour is its
/// key, in bits 32 to 55 as a pixel has it - blue lowest, where a
/// COLORREF has red; bit 2, a press goes through where nothing is drawn -
/// a pixel wholly clear, one of the key's colour, or all of a window
/// whose weight is nothing - which Windows does for a layered window and
/// for no other; bits 8 to 15, how solid all of it is; bits 56 up, which
/// of the three asked.
pub(crate) fn composition(window: Handle, new: bool) {
    let Some(g) = wm::glass(window) else { return };
    let layered = wm::with(|s| s.window(window).is_some_and(|w| w.ex & WS_EX_LAYERED != 0));
    let word = beside(window, false, |b| {
        let (mut pixels, mut constant, mut key, mut through) = (b.sheet || b.swapchain, 255u8, None, false);
        let mut why = b.sheet as u64 | (b.swapchain as u64) << 3;
        match b.layer {
            Layer::Attributes { key: k, alpha, flags } if layered => {
                if flags & LWA_ALPHA != 0 {
                    constant = alpha;
                }
                if flags & LWA_COLORKEY != 0 {
                    key = Some(k);
                }
                through = flags & (LWA_ALPHA | LWA_COLORKEY) != 0;
                why |= (through as u64) << 2;
            }
            Layer::Picture { pixels: own, constant: c, key: k } if layered => {
                pixels |= own;
                (constant, key, through) = (c, k, true);
                why |= 2;
            }
            _ => {}
        }
        // The key as a pixel has it: a COLORREF's red and blue change
        // places.
        let keyed = key.map_or(0, |k: u32| 2 | (((k & 0xFF) << 16 | k & 0xFF00 | k >> 16 & 0xFF) as u64) << 32);
        let word = pixels as u64 | keyed | (through as u64) << 2 | (constant as u64) << 8 | why << 56;
        let told = if new { SOLID } else { b.told };
        b.told = word;
        (word, told)
    });
    let Some((word, told)) = word else { return };
    // The weight and the key, not who asked: the same composition asked
    // for again is not told again.
    if word & !(0xFF << 56) != told & !(0xFF << 56) {
        unsafe { crate::muninn_window(COMPOSE, g as u64, word, 0) };
    }
}

/// A window's extended style changed: one that is layered no longer has
/// lost what layering gave it, as on Windows, where the attributes are
/// given again if the style is.
pub(crate) fn layering_changed(window: Handle, layered: bool) {
    if !layered {
        beside(window, false, |b| b.layer = Layer::Not);
    }
    composition(window, false);
}

/// For dwmapi's `DwmExtendFrameIntoClientArea`: a top-level window's
/// frame reaches into it by these margins - left, right, top, bottom. A
/// margin below zero is all of it, the "sheet of glass": what the window
/// draws is then blended by its own alpha - how Windows shows such a
/// window, and what Chromium asks for every window of its own that has a
/// rounded corner. Margins of nothing put it back as it was made.
///
/// Margins above zero change nothing, and the log says so once for the
/// window: on Windows the frame's own colour would show behind that much
/// of the window, and a window here has no frame inside its rectangle -
/// the desktop draws one round it.
///
/// Zero when the window is none, is a child, or is only for messages.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_window_sheet(window: Handle, margins: *const [i32; 4]) -> i32 {
    if margins.is_null() || !wm::with(|s| s.window(window).is_some_and(|w| w.style & WS_CHILD == 0 && !w.message_only)) {
        return 0;
    }
    let m = unsafe { margins.read_unaligned() };
    let sheet = m.iter().any(|v| *v < 0);
    let was = beside(window, true, |b| core::mem::replace(&mut b.sheet, sheet)).unwrap_or(false);
    if !sheet && m.iter().any(|v| *v > 0) {
        let said = beside(window, true, |b| core::mem::replace(&mut b.part_said, true)).unwrap_or(true);
        if !said {
            crate::say(&[b"a window asked for its frame to reach ", b", ", b", ", b" and ",
                         b" pixels into it from the left, right, top and bottom: nothing changes, the frame here is round the window"],
                       &[m[0] as i64, m[1] as i64, m[2] as i64, m[3] as i64, i64::MIN]);
        }
    }
    if was != sheet {
        composition(window, false);
    }
    1
}

/// For the Vulkan driver: a swapchain on this window asked for its alpha
/// to count (VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR), or one that did
/// is gone.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_window_alpha(window: Handle, counts: i32) {
    let top = wm::GetAncestor(window, 2);
    if wm::with(|s| s.window(top).is_none()) {
        return;
    }
    beside(top, true, |b| b.swapchain = counts != 0);
    composition(top, false);
}

/// Whether a window is layered: an error, already set, where it is not or
/// is no window.
fn layered(window: Handle) -> bool {
    match wm::with(|s| s.window(window).map(|w| w.ex & WS_EX_LAYERED != 0)) {
        Some(true) => true,
        Some(false) => {
            fail(ERROR_INVALID_PARAMETER);
            false
        }
        None => {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            false
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetLayeredWindowAttributes(window: Handle, key: u32, alpha: u8, flags: u32) -> i32 {
    if flags & !(LWA_COLORKEY | LWA_ALPHA) != 0 {
        fail(if exists(window) { ERROR_INVALID_PARAMETER } else { ERROR_INVALID_WINDOW_HANDLE });
        return 0;
    }
    if !layered(window) {
        return 0;
    }
    beside(window, true, |b| {
        // Only what the flags name is taken; the flags are all taken.
        let (was_key, was_alpha) = match b.layer {
            Layer::Attributes { key, alpha, .. } => (key, alpha),
            _ => (0, 0),
        };
        b.layer = Layer::Attributes {
            key: if flags & LWA_COLORKEY != 0 { key } else { was_key },
            alpha: if flags & LWA_ALPHA != 0 { alpha } else { was_alpha },
            flags,
        };
    });
    composition(window, false);
    1
}

/// Nothing to tell of a window that has been told nothing, or whose
/// picture `UpdateLayeredWindow` gives.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLayeredWindowAttributes(window: Handle, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> i32 {
    if !layered(window) {
        return 0;
    }
    let Some(Layer::Attributes { key: k, alpha: a, flags: f }) = beside(window, false, |b| b.layer) else { return 0 };
    unsafe {
        if !key.is_null() { key.write_unaligned(k); }
        if !alpha.is_null() { alpha.write(a); }
        if !flags.is_null() { flags.write_unaligned(f); }
    }
    1
}

const ULW_COLORKEY: u32 = 1;
const ULW_ALPHA: u32 = 2;
const ULW_OPAQUE: u32 = 4;
const ERROR_GEN_FAILURE: u32 = 31;

/// Gives a layered window its picture, its size and its place at once,
/// without a message. How the picture is put over what is under it comes
/// with it: by each pixel's own alpha and a weight over all of it
/// (ULW_ALPHA, whose BLENDFUNCTION says which), without one colour
/// (ULW_COLORKEY), or whole (ULW_OPAQUE). The pixels are copied as they
/// are, alpha and all, and the kernel blends them.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UpdateLayeredWindow(
    window: Handle, _screen: Handle, place: *const [i32; 2], size: *const [i32; 2], from: Handle, at: *const [i32; 2],
    key: u32, blend: *const u32, flags: u32,
) -> i32 {
    unsafe {
        if !layered(window) {
            return 0;
        }
        // What asked for the attributes first keeps the window.
        if flags & !(ULW_COLORKEY | ULW_ALPHA | ULW_OPAQUE) != 0
            || matches!(beside(window, false, |b| b.layer), Some(Layer::Attributes { .. }))
        {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        if flags & ULW_ALPHA != 0 && blend.is_null() {
            fail(ERROR_GEN_FAILURE);
            return 0;
        }
        if !place.is_null() && wm::style(window) & WS_CHILD != 0 {
            let p = place.read_unaligned();
            wm::with(|s| if let Some(w) = s.window(window) { (w.x, w.y) = (p[0], p[1]); });
        }
        if from.is_null() || size.is_null() {
            return 1;
        }
        let [w, h] = size.read_unaligned();
        if w <= 0 || h <= 0 || w > 4095 || h > 4095 || muninn_dc_kind(from) != 3 {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        if crate::place_of(window).is_some_and(|p| (p.2, p.3) != (w, h)) {
            if let Some(g) = wm::glass(window) {
                if crate::muninn_window(RESIZE, g as u64, w as u64 | (h as u64) << 16, 0) == REFUSED {
                    fail(ERROR_INVALID_PARAMETER);
                    return 0;
                }
            }
            wm::with(|s| if let Some(v) = s.window(window) { (v.w, v.h) = (w, h); });
        }
        // A BLENDFUNCTION: the operation, flags, the weight over all of
        // it, and whether the pixels have an alpha of their own
        // (AC_SRC_ALPHA).
        let how = if flags & ULW_ALPHA != 0 { blend.read_unaligned() } else { 0x00FF_0000 };
        beside(window, true, |b| b.layer = Layer::Picture {
            pixels: flags & ULW_ALPHA != 0 && how >> 24 & 1 != 0,
            constant: (how >> 16) as u8,
            key: (flags & ULW_COLORKEY != 0).then_some(key & 0xFF_FFFF),
        });
        let [sx, sy] = if at.is_null() { [0, 0] } else { at.read_unaligned() };
        let dc = context(window);
        if dc.is_null() {
            return 0;
        }
        let r = BitBlt(dc, 0, 0, w, h, from, sx, sy, SRCCOPY);
        ReleaseDC(window, dc);
        // Told before the picture is shown, so that it is never on the
        // screen laid down whole.
        composition(window, false);
        if let Some(g) = wm::glass(window) {
            crate::muninn_window(crate::PRESENT, g as u64, 0, 0);
        }
        r
    }
}

const WM_NCPAINT: u32 = 0x0085;

/// A window's picture, in another context. One that is owed a paint is
/// painted first.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PrintWindow(window: Handle, dc: Handle, _flags: u32) -> i32 {
    unsafe {
        let Some((x, y, w, h)) = crate::place_of(window).map(|p| (0, 0, p.2, p.3)) else {
            fail(ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        let owed = wm::with(|s| s.window(window).is_some_and(|w| w.dirty || w.glass.is_none()));
        if owed {
            send(window, crate::WM_PAINT, 0, 0, true);
            send(window, WM_NCPAINT, 1, 0, true);
        }
        let from = context(window);
        if !from.is_null() {
            BitBlt(dc, x, y, w, h, from, 0, 0, SRCCOPY);
            ReleaseDC(window, from);
        }
        1
    }
}
