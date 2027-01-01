//! How the picker looks: where each part is, and drawing it.
//!
//! Dark, with the desktop's orange for what is lit and what is to be
//! pressed - the colours the desktop draws a pane's frame in
//! (kernel/src/commands.rs, `pane_verts`) - so that it reads as part of
//! the desktop and not as a visitor's dialog. Everything is drawn again
//! whenever anything changes, into the window's own picture, which the
//! screen is shown only when it is whole.

use crate::files::{self, By};
use crate::state::State;
use crate::text::{size, w};
use crate::wire::Want;
use crate::{GetClientRect, Handle, Rect};
use alloc::vec::Vec;

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32;
    fn CreateFontIndirectW(font: *const LogFont) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn SetTextColor(dc: Handle, colour: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn ExtTextOutW(
        dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, text: *const u16, count: u32, steps: *const i32,
    ) -> i32;
    fn GetTextExtentPoint32W(dc: Handle, text: *const u16, count: i32, size: *mut [i32; 2]) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
}

#[repr(C)]
struct LogFont {
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strike_out: u8,
    char_set: u8,
    out_precision: u8,
    clip_precision: u8,
    quality: u8,
    pitch_and_family: u8,
    face: [u16; 32],
}

/// The size the window asks for; a smaller screen gets a smaller one.
pub const WIDTH: i32 = 820;
pub const HEIGHT: i32 = 540;

/// A row of the list, of the places and of the kinds.
pub const ROW: i32 = 24;
/// Space inside an edge.
pub const PAD: i32 = 6;
const MARGIN: i32 = 12;
const HEAD: i32 = 38;
const TEXT: i32 = 16;

// Colours, as 0x00BBGGRR.
const GROUND: u32 = 0x000E_1216;
const PANEL: u32 = 0x0014_1C24;
const WELL: u32 = 0x000A_0D10;
const EDGE: u32 = 0x0026_2E36;
const ACCENT: u32 = 0x001A_85FA;
const LIT: u32 = 0x000A_57C7;
const MARKED: u32 = 0x0010_325A;
const INK: u32 = 0x00D2_DEE8;
const DIM: u32 = 0x0080_8E9A;
const FAINT: u32 = 0x0050_5A64;
const WARN: u32 = 0x0060_B0FF;
const WHITE: u32 = 0x00FF_FFFF;

const ETO_CLIPPED: u32 = 4;
const TRANSPARENT: i32 = 1;

static mut FONT: Handle = core::ptr::null_mut();
static mut HEAVY: Handle = core::ptr::null_mut();

fn font(heavy: bool) -> Handle {
    unsafe {
        if FONT.is_null() {
            let make = |height: i32, weight: i32| {
                let mut f = LogFont {
                    height,
                    width: 0,
                    escapement: 0,
                    orientation: 0,
                    weight,
                    italic: 0,
                    underline: 0,
                    strike_out: 0,
                    char_set: 1,
                    out_precision: 0,
                    clip_precision: 0,
                    quality: 0,
                    // Letters of their own widths, without feet.
                    pitch_and_family: 0x22,
                    face: [0; 32],
                };
                for (to, from) in f.face.iter_mut().zip("Segoe UI".encode_utf16()) {
                    *to = from;
                }
                CreateFontIndirectW(&f)
            };
            FONT = make(-13, 400);
            HEAVY = make(-15, 600);
        }
        if heavy { HEAVY } else { FONT }
    }
}

/// Where everything is, for a window of one size.
pub struct Lay {
    pub head: Rect,
    pub up: Rect,
    pub path: Rect,
    pub places: Rect,
    pub columns: Rect,
    pub list: Rect,
    pub bar: Rect,
    pub name: Rect,
    /// The kinds of file; no width when the asker named none.
    pub kind: Rect,
    pub message: Rect,
    pub accept: Rect,
    pub cancel: Rect,
    /// Whole rows of the list that fit.
    pub rows: usize,
    /// Where the size and the time of a row begin.
    size_at: i32,
    when_at: i32,
}

pub fn lay(window: Handle, kinds: bool) -> Lay {
    let mut client = Rect::default();
    unsafe { GetClientRect(window, &mut client) };
    let (w, h) = (client.right.max(320), client.bottom.max(240));
    let path_top = HEAD + 8;
    let body_top = path_top + 28 + 8;
    let buttons_top = h - 10 - 30;
    let name_top = buttons_top - 8 - 28;
    let body_bottom = name_top - 10;
    let places = Rect::new(MARGIN, body_top, MARGIN + 148, body_bottom);
    let list_left = places.right + 8;
    let bar = Rect::new(w - MARGIN - 10, body_top + ROW, w - MARGIN, body_bottom);
    let list = Rect::new(list_left, body_top + ROW, bar.left, body_bottom);
    let kind_w = if kinds { (w / 3).clamp(150, 260) } else { 0 };
    let cancel = Rect::new(w - MARGIN - 96, buttons_top, w - MARGIN, buttons_top + 30);
    let accept = Rect::new(cancel.left - 8 - 124, buttons_top, cancel.left - 8, buttons_top + 30);
    let when_at = bar.left - 128;
    Lay {
        head: Rect::new(0, 0, w, HEAD),
        up: Rect::new(MARGIN, path_top, MARGIN + 44, path_top + 28),
        path: Rect::new(MARGIN + 52, path_top, w - MARGIN, path_top + 28),
        places,
        columns: Rect::new(list_left, body_top, w - MARGIN, body_top + ROW),
        list,
        bar,
        name: Rect::new(MARGIN + 56, name_top, w - MARGIN - if kinds { kind_w + 8 } else { 0 }, name_top + 28),
        kind: Rect::new(w - MARGIN - kind_w, name_top, w - MARGIN, name_top + 28),
        message: Rect::new(MARGIN, buttons_top, accept.left - 12, buttons_top + 30),
        accept,
        cancel,
        rows: (list.height() / ROW).max(0) as usize,
        size_at: when_at - 84,
        when_at,
    }
}

/// Which column of the list's heading a place across it is in.
pub fn column_at(lay: &Lay, x: i32) -> By {
    if x >= lay.when_at {
        By::Written
    } else if x >= lay.size_at {
        By::Size
    } else {
        By::Name
    }
}

/// The scroll bar's thumb: its top and its height.
pub fn thumb(lay: &Lay, top: usize, count: usize) -> (i32, i32) {
    let track = lay.bar.height().max(1);
    if count <= lay.rows || count == 0 {
        return (lay.bar.top, track);
    }
    let h = (track as usize * lay.rows / count).max(24).min(track as usize) as i32;
    let over = count - lay.rows;
    let at = ((track - h) as usize * top.min(over) / over) as i32;
    (lay.bar.top + at, h)
}

/// The list of kinds when it is open: above its box, a row to each.
pub fn kinds_box(lay: &Lay, count: usize) -> Rect {
    let h = (count as i32 * ROW + 2).min(lay.kind.top - HEAD - 4);
    Rect::new(lay.kind.left, lay.kind.top - h, lay.kind.right, lay.kind.top)
}

fn width(dc: Handle, text: &[u16]) -> i32 {
    let mut size = [0i32; 2];
    unsafe { GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size) };
    size[0]
}

/// Where in the name a press across its box falls: between the two
/// letters it is nearest the join of.
pub fn caret_at(state: &State, lay: &Lay, x: i32) -> usize {
    unsafe {
        let dc = GetDC(state.window);
        let was = SelectObject(dc, font(false));
        let mut at = state.name.len();
        let mut before = 0;
        for i in 1..=state.name.len() {
            let here = width(dc, &state.name[..i]);
            if lay.name.left + PAD + (before + here) / 2 > x {
                at = i - 1;
                break;
            }
            before = here;
        }
        SelectObject(dc, was);
        ReleaseDC(state.window, dc);
        at
    }
}

struct Pen {
    dc: Handle,
}

impl Pen {
    fn fill(&self, r: Rect, colour: u32) {
        if r.right > r.left && r.bottom > r.top {
            unsafe { muninn_fill(self.dc, r.left, r.top, r.width(), r.height(), colour) };
        }
    }

    /// A rectangle's four sides, a pixel wide.
    fn frame(&self, r: Rect, colour: u32) {
        self.fill(Rect::new(r.left, r.top, r.right, r.top + 1), colour);
        self.fill(Rect::new(r.left, r.bottom - 1, r.right, r.bottom), colour);
        self.fill(Rect::new(r.left, r.top, r.left + 1, r.bottom), colour);
        self.fill(Rect::new(r.right - 1, r.top, r.right, r.bottom), colour);
    }

    /// Text in a rectangle, in the middle of its height, cut at its
    /// edges; from the left, or up against the right.
    fn text(&self, r: Rect, text: &[u16], colour: u32, right: bool) {
        if text.is_empty() || r.right <= r.left {
            return;
        }
        let x = if right { (r.right - width(self.dc, text)).max(r.left) } else { r.left };
        unsafe {
            SetTextColor(self.dc, colour);
            ExtTextOutW(
                self.dc, x, r.top + (r.height() - TEXT) / 2, ETO_CLIPPED, &r, text.as_ptr(), text.len() as u32,
                core::ptr::null(),
            );
        }
    }

    fn centred(&self, r: Rect, text: &[u16], colour: u32) {
        let x = r.left + (r.width() - width(self.dc, text)).max(0) / 2;
        self.text(Rect::new(x, r.top, r.right, r.bottom), text, colour, false);
    }

    /// A button: filled for the one that says yes, an outline for the
    /// other, and faint when it cannot be pressed.
    fn button(&self, r: Rect, words: &[u16], main: bool, live: bool) {
        match (main, live) {
            (true, true) => self.fill(r, LIT),
            _ => self.fill(r, PANEL),
        }
        self.frame(r, if live { if main { ACCENT } else { EDGE } } else { EDGE });
        self.centred(r, words, if !live { FAINT } else if main { WHITE } else { INK });
    }

    /// A small arrowhead, seven across: 0 pointing up, 1 down, 2 right.
    fn arrow(&self, x: i32, y: i32, way: u8, colour: u32) {
        for i in 0..4 {
            let r = match way {
                0 => Rect::new(x + 3 - i, y + i, x + 4 + i, y + i + 1),
                1 => Rect::new(x + i, y + i, x + 7 - i, y + i + 1),
                _ => Rect::new(x + i, y + i, x + i + 1, y + 7 - i),
            };
            self.fill(r, colour);
        }
    }

    /// The mark before a name: a folder's tab and body, or a sheet.
    fn mark(&self, x: i32, y: i32, folder: bool, lit: bool) {
        if folder {
            let c = if lit { WHITE } else { ACCENT };
            self.fill(Rect::new(x, y + 2, x + 6, y + 4), c);
            self.fill(Rect::new(x, y + 4, x + 14, y + 13), c);
        } else {
            let c = if lit { WHITE } else { DIM };
            self.frame(Rect::new(x + 2, y + 1, x + 12, y + 14), c);
            self.fill(Rect::new(x + 4, y + 5, x + 10, y + 6), c);
            self.fill(Rect::new(x + 4, y + 8, x + 10, y + 9), c);
        }
    }
}

/// Draws all of it.
pub fn paint(state: &mut State, dc: Handle) {
    let lay = lay(state.window, !state.request.types.is_empty());
    let pen = Pen { dc };
    let was = unsafe {
        SetBkMode(dc, TRANSPARENT);
        SelectObject(dc, font(true))
    };
    let mut client = Rect::default();
    unsafe { GetClientRect(state.window, &mut client) };
    pen.fill(client, GROUND);

    // The title, and the seam under it.
    pen.fill(lay.head, PANEL);
    pen.fill(Rect::new(0, HEAD - 2, lay.head.right, HEAD), ACCENT);
    pen.text(Rect::new(MARGIN, 0, lay.head.right - MARGIN, HEAD - 2), &state.title(), WHITE, false);
    unsafe { SelectObject(dc, font(false)) };

    // Up, and the path: each part a place to press.
    let at_root = state.folder.len() <= 1;
    pen.button(lay.up, &w("Up"), false, !at_root);
    pen.fill(lay.path, WELL);
    pen.frame(lay.path, EDGE);
    state.crumbs.clear();
    let mut parts: Vec<(Vec<u16>, Vec<u16>)> = alloc::vec![(w("\\"), w("\\"))];
    let mut so_far = Vec::new();
    for part in state.folder.split(|&c| c == b'\\' as u16).filter(|p| !p.is_empty()) {
        so_far.push(b'\\' as u16);
        so_far.extend_from_slice(part);
        parts.push((part.to_vec(), so_far.clone()));
    }
    // As many of the last parts as fit, with a mark that there are more.
    let room = lay.path.width() - 2 * PAD - 24;
    let gap = 18;
    let mut first = parts.len();
    let mut taken = 0;
    while first > 0 {
        let wide = width(dc, &parts[first - 1].0) + gap;
        if taken + wide > room && first < parts.len() {
            break;
        }
        taken += wide;
        first -= 1;
    }
    let mut x = lay.path.left + PAD;
    if first > 0 {
        pen.text(Rect::new(x, lay.path.top, x + 20, lay.path.bottom), &w("..."), DIM, false);
        x += 20;
    }
    for (i, (label, path)) in parts.iter().enumerate().skip(first) {
        let wide = width(dc, label);
        let last = i + 1 == parts.len();
        let r = Rect::new(x, lay.path.top + 1, (x + wide).min(lay.path.right - PAD), lay.path.bottom - 1);
        pen.text(r, label, if last { WHITE } else { INK }, false);
        state.crumbs.push((Rect::new(r.left - 4, r.top, r.right + 4, r.bottom), path.clone()));
        x += wide;
        if !last {
            pen.arrow(x + 7, lay.path.top + 11, 2, FAINT);
        }
        x += gap;
    }
    if state.read_only {
        let words = w("read only");
        let wide = width(dc, &words);
        if x + wide + PAD < lay.path.right {
            pen.text(Rect::new(lay.path.right - PAD - wide, lay.path.top, lay.path.right - PAD, lay.path.bottom), &words, WARN, false);
        }
    }

    // The places.
    pen.fill(lay.places, PANEL);
    for (i, place) in state.places.iter().enumerate() {
        let top = lay.places.top + PAD + i as i32 * ROW;
        if top + ROW > lay.places.bottom {
            break;
        }
        let here = place.path == state.folder;
        let r = Rect::new(lay.places.left, top, lay.places.right, top + ROW);
        if here {
            pen.fill(Rect::new(r.left, r.top, r.left + 3, r.bottom), ACCENT);
        }
        pen.text(Rect::new(r.left + 12, r.top, r.right - PAD, r.bottom), &place.label, if here { WHITE } else { INK }, false);
    }

    // The list: its heading, its rows, and the bar down its side.
    let heading = |r: Rect, words: &str, by: By, right: bool| {
        let words = w(words);
        // The column the list is in order of has an arrowhead after it.
        let mark = if state.by == by { 14 } else { 0 };
        let r = Rect::new(r.left, r.top, r.right - if right { mark } else { 0 }, r.bottom);
        pen.text(r, &words, DIM, right);
        if mark != 0 {
            let x = if right { r.right + 5 } else { (r.left + width(dc, &words) + 6).min(r.right) };
            pen.arrow(x, r.top + 10, state.backwards as u8, DIM);
        }
    };
    let dates = lay.list.width() >= 430;
    let name_right = if dates { lay.size_at - 8 } else { lay.list.right - 100 };
    let size_right = if dates { lay.when_at - 14 } else { lay.list.right - 8 };
    heading(Rect::new(lay.list.left + 30, lay.columns.top, name_right, lay.columns.bottom), "Name", By::Name, false);
    heading(Rect::new(name_right, lay.columns.top, size_right, lay.columns.bottom), "Size", By::Size, true);
    if dates {
        heading(Rect::new(lay.when_at, lay.columns.top, lay.bar.left, lay.columns.bottom), "Changed", By::Written, false);
    }
    pen.fill(Rect::new(lay.list.left, lay.list.top - 1, lay.bar.right, lay.list.top), EDGE);
    pen.fill(Rect::new(lay.list.left, lay.list.top, lay.bar.right, lay.list.bottom), WELL);
    for row in 0..lay.rows {
        let i = state.top + row;
        let Some(e) = state.entries.get(i) else { break };
        let top = lay.list.top + row as i32 * ROW;
        let r = Rect::new(lay.list.left, top, lay.list.right, top + ROW);
        let lit = state.at == Some(i);
        let marked = state.marks.get(i).copied().unwrap_or(false);
        if lit {
            pen.fill(r, LIT);
        } else if marked {
            pen.fill(r, MARKED);
        }
        let ink = if lit { WHITE } else { INK };
        let soft = if lit { WHITE } else { DIM };
        pen.mark(r.left + 8, top + 4, e.folder, lit);
        pen.text(Rect::new(r.left + 30, top, name_right, top + ROW), &e.name, ink, false);
        if !e.folder {
            pen.text(Rect::new(name_right, top, size_right, top + ROW), &size(e.size), soft, true);
        }
        if dates {
            pen.text(Rect::new(lay.when_at, top, lay.bar.left, top + ROW), &files::when(e.written), soft, false);
        }
    }
    if state.entries.is_empty() {
        let words = w(if state.want == Want::Folder { "No folders here." } else { "Nothing here to show." });
        pen.text(Rect::new(lay.list.left + 30, lay.list.top, lay.list.right, lay.list.top + ROW), &words, FAINT, false);
    }
    if state.entries.len() > lay.rows {
        let (top, h) = thumb(&lay, state.top, state.entries.len());
        pen.fill(Rect::new(lay.bar.left + 3, top, lay.bar.right - 1, top + h), EDGE);
    }

    // The name, with the place typing goes marked in it.
    let label = if state.want == Want::Folder { "Folder" } else { "Name" };
    pen.text(Rect::new(MARGIN, lay.name.top, lay.name.left - 4, lay.name.bottom), &w(label), DIM, false);
    pen.fill(lay.name, WELL);
    pen.frame(lay.name, ACCENT);
    let inside = Rect::new(lay.name.left + PAD, lay.name.top + 1, lay.name.right - PAD, lay.name.bottom - 1);
    let before = width(dc, &state.name[..state.caret.min(state.name.len())]);
    // A name too long for the box is shown from where the caret can be seen.
    let shift = (before - (inside.width() - 4)).max(0);
    let text_at = Rect::new(inside.left - shift, inside.top, inside.right, inside.bottom);
    if state.fresh && !state.name.is_empty() {
        let all = width(dc, &state.name).min(inside.width());
        pen.fill(Rect::new(inside.left - 2, inside.top + 4, inside.left + all + 2, inside.bottom - 4), LIT);
    }
    unsafe {
        SetTextColor(dc, WHITE);
        ExtTextOutW(
            dc, text_at.left, inside.top + (inside.height() - TEXT) / 2, ETO_CLIPPED, &inside, state.name.as_ptr(),
            state.name.len() as u32, core::ptr::null(),
        );
    }
    if !state.waiting && !state.fresh {
        let x = inside.left + before - shift;
        pen.fill(Rect::new(x, inside.top + 4, x + 2, inside.bottom - 4), ACCENT);
    }

    // The kind of file.
    if lay.kind.width() > 0 {
        pen.fill(lay.kind, PANEL);
        pen.frame(lay.kind, if state.kinds_open { ACCENT } else { EDGE });
        pen.text(Rect::new(lay.kind.left + PAD + 2, lay.kind.top, lay.kind.right - 22, lay.kind.bottom), &state.kind_words(), INK, false);
        pen.arrow(lay.kind.right - 17, lay.kind.top + 12, 1, DIM);
    }

    // What there is to say, and the two buttons.
    match &state.question {
        Some(q) => pen.text(lay.message, &q.words, WARN, false),
        None if state.waiting => {}
        None if !state.message.is_empty() => pen.text(lay.message, &state.message, WARN, false),
        None => pen.text(lay.message, &state.hint(), FAINT, false),
    }
    pen.button(lay.accept, &state.accept_words(), true, state.can_accept());
    pen.button(lay.cancel, &state.cancel_words(), false, !state.waiting);

    // The kinds, open over everything.
    if state.kinds_open {
        let r = kinds_box(&lay, state.request.types.len());
        pen.fill(r, PANEL);
        pen.frame(r, ACCENT);
        for (i, kind) in state.request.types.iter().enumerate() {
            let top = r.top + 1 + i as i32 * ROW;
            if top + ROW > r.bottom {
                break;
            }
            let row = Rect::new(r.left + 1, top, r.right - 1, top + ROW);
            if i == state.kinds_lit {
                pen.fill(row, LIT);
            }
            pen.text(Rect::new(row.left + PAD, top, row.right - PAD, top + ROW), &kind.0, if i == state.kinds_lit { WHITE } else { INK }, false);
        }
    }
    unsafe { SelectObject(dc, was) };
}
