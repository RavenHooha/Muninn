//! Text. There is one font for GDI, fixed in width, from the kernel - see
//! `muninn_glyph`: an intensity for every pixel of a character's cell.
//!
//! A program can ask for any font and is given back what it asked for by
//! `GetObject`; what is drawn, and so everything measured, is the one
//! there is. Claiming a size that was asked for and drawing another would
//! make every layout wrong.


use crate::blit::{compose, each_row, lay, picture, Mix, Place, HALFTONE};
use crate::dc::{drawing, Map};
use crate::object::{fail, with, Gdi, Handle, LogFont, Object, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::paint;
use crate::region::{Rect, RGN_AND};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_glyph(ch: u32, out: *mut u8, max: u64) -> u64;
    fn muninn_log(text: *const u8, len: u64) -> u64;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
}

const FACE: &[u8] = b"Muninn Mono";

/// A character's width and height.
pub fn cell() -> (i32, i32) {
    static CELL: AtomicU64 = AtomicU64::new(0);
    let mut v = CELL.load(Ordering::Relaxed);
    if v == 0 {
        v = unsafe { muninn_glyph('M' as u32, null_mut(), 0) };
        if v == u64::MAX {
            return (8, 16);
        }
        CELL.store(v, Ordering::Relaxed);
    }
    (v as u32 as i32, (v >> 32) as i32)
}

fn ascent() -> i32 {
    cell().1 * 4 / 5
}

/// A character's intensities, asked of the kernel once.
fn glyph(g: &mut Gdi, ch: u32) -> &[u8] {
    g.glyphs.entry(ch).or_insert_with(|| {
        let (w, h) = cell();
        let mut v = alloc::vec![0u8; (w * h) as usize].into_boxed_slice();
        let size = unsafe { muninn_glyph(ch, v.as_mut_ptr(), v.len() as u64) };
        // A character is as wide as its cell and not as high: the gap to
        // the next line is under it.
        if size == u64::MAX || size as u32 != w as u32 {
            v.fill(0);
        }
        v
    })
}

// ---- strings -------------------------------------------------------------------

/// A program's wide string: `n` of it, or as far as its end.
pub unsafe fn wide_from(p: *const u16, n: Option<usize>) -> Vec<u16> {
    let mut v = Vec::new();
    if !p.is_null() {
        unsafe {
            let mut i = 0;
            while n.map_or_else(|| p.add(i).read_volatile() != 0, |n| i < n) {
                v.push(p.add(i).read_unaligned());
                i += 1;
            }
        }
    }
    v
}

/// The same from the ANSI code page.
pub unsafe fn wide_of(p: *const u8, n: Option<usize>) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    unsafe {
        let n = n.unwrap_or_else(|| {
            let mut i = 0;
            while p.add(i).read_volatile() != 0 {
                i += 1;
            }
            i
        });
        if n == 0 {
            return Vec::new();
        }
        let mut v = alloc::vec![0u16; n];
        let made = MultiByteToWideChar(0, 0, p, n as i32, v.as_mut_ptr(), n as i32);
        v.truncate(made.max(0) as usize);
        v
    }
}

fn narrow(c: u16) -> u8 {
    if c < 256 { c as u8 } else { b'?' }
}

/// A face's name in the A calls' structures.
pub fn narrow_face(face: &[u16; 32], out: &mut [u8]) {
    for (o, &c) in out.iter_mut().zip(face) {
        *o = narrow(c);
    }
}

// ---- fonts -----------------------------------------------------------------------

/// The one there is, described.
pub fn own_font() -> LogFont {
    let (w, h) = cell();
    let mut f = LogFont { n: [h, w, 0, 0, 400], b: [0, 0, 0, 0, 0, 0, 0, 0x31], face: [0; 32] };
    f.face.iter_mut().zip(FACE).for_each(|(o, &c)| *o = c as u16);
    f
}

fn made(f: LogFont) -> Handle {
    with(|g| g.add(Object::Font(Box::new(f))))
}

unsafe fn asked(p: *const u8, wide: bool) -> Option<LogFont> {
    if p.is_null() {
        return None;
    }
    unsafe {
        if wide {
            return Some((p as *const LogFont).read_unaligned());
        }
        let mut f = LogFont { n: (p as *const [i32; 5]).read_unaligned(), b: (p.add(20) as *const [u8; 8]).read_unaligned(), face: [0; 32] };
        for i in 0..32 {
            let c = p.add(28 + i).read();
            if c == 0 {
                break;
            }
            f.face[i] = c as u16;
        }
        Some(f)
    }
}

unsafe fn font(p: *const u8, wide: bool) -> Handle {
    match unsafe { asked(p, wide) } {
        Some(f) => made(f),
        None => {
            fail(ERROR_INVALID_PARAMETER);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectA(p: *const u8) -> Handle {
    unsafe { font(p, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectW(p: *const u8) -> Handle {
    unsafe { font(p, true) }
}

macro_rules! create_font {
    ($($name:ident $t:ty, $text:ident;)*) => {$(
        #[allow(clippy::too_many_arguments)]
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $name(
            height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32,
            struck: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const $t,
        ) -> Handle {
            let b = [(italic != 0) as u8, (underline != 0) as u8, (struck != 0) as u8, charset as u8, out as u8, clip as u8, quality as u8, pitch as u8];
            let mut f = LogFont { n: [height, width, escapement, orientation, weight], b, face: [0; 32] };
            let name = unsafe { $text(face, None) };
            f.face[..31].iter_mut().zip(name).for_each(|(o, c)| *o = c);
            made(f)
        }
    )*};
}
create_font! {
    CreateFontA u8, wide_of;
    CreateFontW u16, wide_from;
}

// ---- what the font is like ---------------------------------------------------------

/// `TEXTMETRIC`, narrow or wide: eleven numbers, four characters, and
/// five bytes. How long it is.
fn metrics(out: &mut [u8], wide: bool) -> usize {
    let (w, h) = cell();
    // The baseline sits four fifths of the way down; the rest follows from
    // the cell.
    let n = [h, ascent(), h - ascent(), 0, 0, w, w, 400, 0, 96, 96];
    for (o, v) in out.chunks_exact_mut(4).zip(n) {
        o.copy_from_slice(&v.to_le_bytes());
    }
    // First, last, the one for a character there is not, and the space.
    let marks = [32u8, 255, b'?', b' '];
    let at = if wide {
        for (i, m) in marks.iter().enumerate() {
            out[44 + 2 * i] = *m;
            out[45 + 2 * i] = 0;
        }
        52
    } else {
        out[44..48].copy_from_slice(&marks);
        48
    };
    // Not italic, underlined or struck out. The low bit of the pitch says
    // variable, which this is not; and the ANSI characters.
    out[at..at + 5].copy_from_slice(&[0, 0, 0, 0x30, 0]);
    if wide { 60 } else { 56 }
}

fn there(dc: Handle) -> bool {
    let is = with(|g| g.dc(dc).is_some());
    if !is {
        fail(ERROR_INVALID_HANDLE);
    }
    is
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextMetricsA(dc: Handle, out: *mut u8) -> i32 {
    unsafe { metrics_to(dc, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextMetricsW(dc: Handle, out: *mut u8) -> i32 {
    unsafe { metrics_to(dc, out, true) }
}

unsafe fn metrics_to(dc: Handle, out: *mut u8, wide: bool) -> i32 {
    // No context is no error of its own here.
    if out.is_null() || with(|g| g.dc(dc).is_none()) {
        return 0;
    }
    let mut v = [0u8; 60];
    let n = metrics(&mut v, wide);
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, n) };
    1
}

/// None: the font is no outline, and a program that is told so goes by
/// `TEXTMETRIC`.
#[unsafe(no_mangle)]
pub extern "win64" fn GetOutlineTextMetricsA(dc: Handle, _size: u32, _out: *mut u8) -> u32 {
    there(dc);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetOutlineTextMetricsW(dc: Handle, _size: u32, _out: *mut u8) -> u32 {
    there(dc);
    0
}

/// GDI_ERROR: there is no font file to read from, as with Windows' own
/// bitmap fonts.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFontData(dc: Handle, _table: u32, _offset: u32, _out: *mut u8, _n: u32) -> u32 {
    there(dc);
    u32::MAX
}

/// The face's name. The A call counts its characters and the W call the
/// zero after them too, unless asked how much room is needed.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextFaceA(dc: Handle, room: i32, out: *mut u8) -> i32 {
    unsafe { face_to(dc, room, FACE.len() as i32, out.is_null(), |i, c| out.add(i).write(c)) - !out.is_null() as i32 }.max(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32 {
    unsafe { face_to(dc, room, FACE.len() as i32, out.is_null(), |i, c| out.add(i).write_unaligned(c as u16)) }
}

fn face_to(dc: Handle, room: i32, n: i32, ask: bool, put: impl Fn(usize, u8)) -> i32 {
    if !there(dc) {
        return 0;
    }
    if ask {
        return n + 1;
    }
    if room <= 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let n = n.min(room - 1);
    FACE[..n as usize].iter().enumerate().for_each(|(i, &c)| put(i, c));
    put(n as usize, 0);
    n + 1
}

/// Calls back for each font of a name and a character set: here, for the
/// one there is or not at all.
unsafe fn enumerated(
    dc: Handle, name: &[u16], charset: u8, each: Option<unsafe extern "win64" fn(*const u8, *const u8, u32, isize) -> i32>,
    with_: isize, wide: bool,
) -> i32 {
    if !there(dc) {
        return 0;
    }
    let Some(each) = each else { return 0 };
    const ANSI_CHARSET: u8 = 0;
    const DEFAULT_CHARSET: u8 = 1;
    let named = name.is_empty() || name.len() == FACE.len()
        && name.iter().zip(FACE).all(|(&c, f)| c < 128 && (c as u8).eq_ignore_ascii_case(f));
    if !named || (charset != ANSI_CHARSET && charset != DEFAULT_CHARSET) {
        return 1;
    }
    // ENUMLOGFONTEX: the font, its full name, its style and its script.
    let mut font = [0u8; 348];
    let own = own_font();
    let whole = unsafe { core::slice::from_raw_parts(&raw const own as *const u8, 92) };
    if wide {
        font[..92].copy_from_slice(whole);
        FACE.iter().enumerate().for_each(|(i, &c)| font[92 + 2 * i] = c);
        b"Western".iter().enumerate().for_each(|(i, &c)| font[284 + 2 * i] = c);
    } else {
        font[..28].copy_from_slice(&whole[..28]);
        narrow_face(&own.face, &mut font[28..60]);
        font[60..60 + FACE.len()].copy_from_slice(FACE);
        font[156..163].copy_from_slice(b"Western");
    }
    // NEWTEXTMETRICEX: what follows the metrics is about outlines and
    // character sets of theirs, and is nothing.
    let mut like = [0u8; 100];
    metrics(&mut like, wide);
    const RASTER_FONTTYPE: u32 = 1;
    unsafe { each(font.as_ptr(), like.as_ptr(), RASTER_FONTTYPE, with_) }
}

type EachFont = Option<unsafe extern "win64" fn(*const u8, *const u8, u32, isize) -> i32>;

macro_rules! enumerations {
    ($($ex:ident $plain:ident $t:ty, $text:ident, $wide:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $ex(dc: Handle, like: *const u8, each: EachFont, with: isize, _flags: u32) -> i32 {
            unsafe {
                let Some(f) = asked(like, $wide) else { return 0 };
                let n = f.face.iter().position(|&c| c == 0).unwrap_or(32);
                enumerated(dc, &f.face[..n], f.b[3], each, with, $wide)
            }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $plain(dc: Handle, face: *const $t, each: EachFont, with: isize) -> i32 {
            unsafe { enumerated(dc, &$text(face, None), 1, each, with, $wide) }
        }
    )*};
}
enumerations! {
    EnumFontFamiliesExA EnumFontFamiliesA u8, wide_of, false;
    EnumFontFamiliesExW EnumFontFamiliesW u16, wide_from, true;
}

// ---- measuring ------------------------------------------------------------------------

unsafe fn widths(dc: Handle, first: u32, last: u32, out: *mut i32) -> i32 {
    if !there(dc) || out.is_null() || last < first || last > 0xFFFF {
        return 0;
    }
    let (w, _) = cell();
    for i in 0..=(last - first) as usize {
        unsafe { out.add(i).write_unaligned(w) };
    }
    1
}

macro_rules! widths {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $name(dc: Handle, first: u32, last: u32, out: *mut i32) -> i32 {
            unsafe { widths(dc, first, last, out) }
        }
    )*};
}
widths! { GetCharWidth32A GetCharWidth32W GetCharWidthA GetCharWidthW }

/// A, B and C widths: nothing hangs over either side of a cell, so the
/// whole of it is B.
unsafe fn abc<T: Copy>(dc: Handle, first: u32, last: u32, out: *mut [T; 3], one: [T; 3]) -> i32 {
    if !there(dc) || out.is_null() || last < first || last > 0xFFFF {
        return 0;
    }
    for i in 0..=(last - first) as usize {
        unsafe { out.add(i).write_unaligned(one) };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsA(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> i32 {
    unsafe { abc(dc, first, last, out, [0, cell().0, 0]) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsW(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> i32 {
    unsafe { abc(dc, first, last, out, [0, cell().0, 0]) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsFloatA(dc: Handle, first: u32, last: u32, out: *mut [f32; 3]) -> i32 {
    unsafe { abc(dc, first, last, out, [0.0, cell().0 as f32, 0.0]) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsFloatW(dc: Handle, first: u32, last: u32, out: *mut [f32; 3]) -> i32 {
    unsafe { abc(dc, first, last, out, [0.0, cell().0 as f32, 0.0]) }
}

/// How big a string is; how much of it fits in `most`, if that is asked;
/// and how far each character of it reaches.
unsafe fn extent(dc: Handle, count: i32, most: Option<i32>, fit: *mut i32, reach: *mut i32, size: *mut [i32; 2]) -> i32 {
    if !there(dc) {
        return 0;
    }
    if count < 0 || size.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let (w, h) = cell();
    unsafe {
        let fits = if fit.is_null() { count } else { most.map_or(count, |m| (m.max(0) / w).min(count)) };
        if !fit.is_null() {
            fit.write_unaligned(fits);
        }
        if !reach.is_null() {
            (0..fits).for_each(|i| reach.add(i as usize).write_unaligned(w * (i + 1)));
        }
        size.write_unaligned(if count == 0 { [0, 0] } else { [w.saturating_mul(count), h] });
    }
    1
}

macro_rules! extents {
    ($($plain:ident $older:ident $ex:ident $t:ty;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $plain(dc: Handle, _text: *const $t, count: i32, size: *mut [i32; 2]) -> i32 {
            unsafe { extent(dc, count, None, null_mut(), null_mut(), size) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $older(dc: Handle, _text: *const $t, count: i32, size: *mut [i32; 2]) -> i32 {
            unsafe { extent(dc, count, None, null_mut(), null_mut(), size) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $ex(
            dc: Handle, _text: *const $t, count: i32, most: i32, fit: *mut i32, reach: *mut i32, size: *mut [i32; 2],
        ) -> i32 {
            unsafe { extent(dc, count, Some(most), fit, reach, size) }
        }
    )*};
}
extents! {
    GetTextExtentPoint32A GetTextExtentPointA GetTextExtentExPointA u8;
    GetTextExtentPoint32W GetTextExtentPointW GetTextExtentExPointW u16;
}

/// Zero: how a script orders its characters is more than this font can
/// say, and a program goes its simple way.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCharacterPlacementW(
    _dc: Handle, _text: *const u16, _count: i32, _most: i32, _results: *mut u8, _flags: u32,
) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn TranslateCharsetInfo(_from: *mut u32, _info: *mut u8, _flags: u32) -> i32 {
    fail(ERROR_INVALID_PARAMETER);
    0
}

// ---- drawing -----------------------------------------------------------------------------

/// The first few pieces of text a program draws, to the log: for finding
/// out whether one that shows nothing draws nothing, or draws it
/// somewhere else.
fn told(text: &[u16], x: i32, y: i32, onto: bool) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    // Blanks are a terminal clearing itself; only text is news.
    if text.iter().all(|&c| c == b' ' as u16) || SAID.load(Ordering::Relaxed) >= 40 || SAID.fetch_add(1, Ordering::Relaxed) >= 40 {
        return;
    }
    let mut line: Vec<u8> = Vec::with_capacity(120);
    let number = |line: &mut Vec<u8>, v: i32| {
        if v < 0 {
            line.push(b'-');
        }
        let v = v.unsigned_abs();
        let mut unit = 1_000_000_000;
        while unit > 1 && v < unit {
            unit /= 10;
        }
        while unit > 0 {
            line.push(b'0' + (v / unit % 10) as u8);
            unit /= 10;
        }
    };
    line.extend_from_slice(b"gdi32: text at ");
    number(&mut line, x);
    line.push(b',');
    number(&mut line, y);
    line.extend_from_slice(b" count ");
    number(&mut line, text.len() as i32);
    line.extend_from_slice(if onto { b": \"" } else { b" onto NO SURFACE: \"" });
    line.extend(text.iter().take(40).map(|&c| if (32..127).contains(&c) { c as u8 } else { b'.' }));
    line.push(b'"');
    unsafe { muninn_log(line.as_ptr(), line.len() as u64) };
}

const ETO_OPAQUE: u32 = 0x0002;
const ETO_CLIPPED: u32 = 0x0004;
const ETO_GLYPH_INDEX: u32 = 0x0010;
const ETO_PDY: u32 = 0x2000;

const TA_UPDATECP: u32 = 1;
const TA_RIGHT: u32 = 2;
const TA_CENTER: u32 = 6;
const TA_BOTTOM: u32 = 8;
const TA_BASELINE: u32 = 24;

/// `steps` are how far each character moves on, across and up; without
/// them each moves on its cell.
fn draw(dc: Handle, x: i32, y: i32, options: u32, rect: Option<Rect>, text: &[u16], steps: Option<Vec<(i32, i32)>>) -> i32 {
    let (cw, ch) = cell();
    let done = drawing(dc, |g, t, now| {
        let map = now.map();
        let (ink, paper) = g.dc(dc).map_or((0, 0), |d| (d.rgb(g, now.text), d.rgb(g, now.back)));
        let flat = paint::flat(&t.canvas.format, paper, paper);
        if let (Some(r), true) = (rect, options & ETO_OPAQUE != 0) {
            compose(t, &map.region(&r), 0xF0, Some(&flat), None);
        }
        // Where each character starts, from the first; and how far they
        // all go.
        let mut at: Vec<(i32, i32)> = Vec::with_capacity(text.len());
        let mut pen = (0i32, 0i32);
        for i in 0..text.len() {
            at.push(pen);
            let step = steps.as_ref().map_or((cw, 0), |s| s[i]);
            pen = (pen.0.saturating_add(step.0), pen.1.saturating_sub(step.1));
        }
        let align = now.align;
        let (x, y) = if align & TA_UPDATECP != 0 { now.at } else { (x, y) };
        // The alignment says what the point is on the text: its left edge,
        // its right or its middle; its top, its bottom or its baseline.
        let left = match align & TA_CENTER {
            TA_RIGHT => x.saturating_sub(pen.0),
            TA_CENTER => x.saturating_sub(pen.0 / 2),
            _ => x,
        };
        let up = match align & TA_BASELINE {
            TA_BASELINE => ascent(),
            TA_BOTTOM => ch,
            _ => 0,
        };
        // A mapping that turns the page over does not turn the letters:
        // they hang from their point either way.
        let map = if map.straight() {
            let p = map.at(left as f64, y as f64);
            let (a, d) = (map.a.abs(), map.d.abs());
            Map { a, d, b: 0.0, c: 0.0, e: p.0 - left as f64 * a, f: p.1 - y as f64 * d }
        } else {
            map
        };
        let top = y.saturating_sub(up);
        let clipped;
        let t = match rect {
            Some(r) if options & ETO_CLIPPED != 0 => {
                clipped = crate::dc::Target {
                    canvas: t.canvas.clone(),
                    clip: t.clip.combined(&now.map().region(&r), RGN_AND),
                };
                &clipped
            }
            _ => t,
        };
        if now.back_mode != 1 && pen.0 != 0 && pen.1 == 0 {
            let behind = Rect::new(left, top, left.saturating_add(pen.0), top.saturating_add(ch)).sorted();
            compose(t, &map.region(&behind), 0xF0, Some(&flat), None);
        }
        // All of it as one picture of intensities, laid on like any other;
        // of the characters that can be seen, when nothing stretches them.
        let seen = t.clip.bounds();
        let (ox, oy) = if map.plain() { map.point(left, top) } else { (0, 0) };
        let shown: Vec<usize> = (0..text.len()).filter(|&i| text[i] != b' ' as u16 && (!map.plain() || {
            let (px, py) = (ox.saturating_add(at[i].0), oy.saturating_add(at[i].1));
            px < seen.right && px.saturating_add(cw) > seen.left && py < seen.bottom && py.saturating_add(ch) > seen.top
        })).collect();
        let least = |f: fn(&(i32, i32)) -> i32| shown.iter().map(|&i| f(&at[i])).min().unwrap_or(0);
        let most = |f: fn(&(i32, i32)) -> i32| shown.iter().map(|&i| f(&at[i])).max().unwrap_or(0);
        let (l, o) = (least(|p| p.0), least(|p| p.1));
        let (w, h) = (most(|p| p.0) as i64 - l as i64 + cw as i64, most(|p| p.1) as i64 - o as i64 + ch as i64);
        if !shown.is_empty() && !seen.empty() && w * h < 1 << 26 {
            let (w, h) = (w as i32, h as i32);
            let mut pixels = alloc::vec![0u32; (w * h) as usize];
            for &i in &shown {
                let (px, py) = ((at[i].0 - l) as usize, (at[i].1 - o) as usize);
                for (k, row) in glyph(g, text[i] as u32).chunks_exact(cw as usize).enumerate() {
                    let into = &mut pixels[(py + k) * w as usize + px..][..cw as usize];
                    for (o, &v) in into.iter_mut().zip(row) {
                        *o = (*o).max(v as u32 * 0x01_0101);
                    }
                }
            }
            let c = picture(&mut pixels, w);
            let place = Place { x: left + l, y: top + o, w, h };
            let laid = lay(t, &map, place, &c, &Rect::new(0, 0, w, h), Place { x: 0, y: 0, w, h }, HALFTONE, &c.format, Mix::Same);
            let part = |over: u32, under: u32, v: u32| (over * v + under * (255 - v)) / 255;
            each_row(t, &laid, false, |d, s| {
                for (d, &s) in d.iter_mut().zip(s) {
                    let v = s & 0xFF;
                    if v == 255 {
                        *d = ink;
                    } else if v != 0 {
                        let one = |shift: u32| part(ink >> shift & 0xFF, *d >> shift & 0xFF, v) << shift;
                        *d = one(16) | one(8) | one(0);
                    }
                }
            });
        }
        if align & TA_UPDATECP != 0 {
            let x = match align & TA_CENTER {
                TA_RIGHT => left,
                TA_CENTER => x,
                _ => x.saturating_add(pen.0),
            };
            if let Some(d) = g.dc_mut(dc) {
                d.now.at = (x, y);
            }
        }
    });
    told(text, x, y, done.is_some());
    done.is_some() as i32
}

unsafe fn text_out(dc: Handle, x: i32, y: i32, count: i32, null: bool, text: impl FnOnce(usize) -> Vec<u16>) -> i32 {
    if !there(dc) {
        return 0;
    }
    if count < 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if count == 0 {
        return 1;
    }
    if null {
        return 0;
    }
    draw(dc, x, y, 0, None, &text(count as usize), None)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, count: i32) -> i32 {
    unsafe { text_out(dc, x, y, count, text.is_null(), |n| wide_of(text, Some(n))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutW(dc: Handle, x: i32, y: i32, text: *const u16, count: i32) -> i32 {
    unsafe { text_out(dc, x, y, count, text.is_null(), |n| wide_from(text, Some(n))) }
}

#[allow(clippy::too_many_arguments)]
unsafe fn ext_text_out(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, null: bool, count: u32, steps: *const i32,
    text: impl FnOnce(usize) -> Vec<u16>,
) -> i32 {
    // Numbers of glyphs come from calls that are not here to give them.
    if options & ETO_GLYPH_INDEX != 0 || count > 8192 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !there(dc) {
        return 0;
    }
    let n = if null { 0 } else { count as usize };
    let rect = if rect.is_null() { None } else { Some(unsafe { rect.read_unaligned() }) };
    let steps = if steps.is_null() {
        None
    } else {
        let pairs = options & ETO_PDY != 0;
        Some((0..n).map(|i| unsafe {
            if pairs { (steps.add(2 * i).read_unaligned(), steps.add(2 * i + 1).read_unaligned()) } else { (steps.add(i).read_unaligned(), 0) }
        }).collect::<Vec<_>>())
    };
    let mut text = if n == 0 { Vec::new() } else { text(n) };
    // One step for each byte, and a character for each here.
    text.resize(n, b' ' as u16);
    draw(dc, x, y, options, rect, &text, steps)
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutA(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, text: *const u8, count: u32, steps: *const i32,
) -> i32 {
    unsafe { ext_text_out(dc, x, y, options, rect, text.is_null(), count, steps, |n| wide_of(text, Some(n))) }
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutW(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, text: *const u16, count: u32, steps: *const i32,
) -> i32 {
    unsafe { ext_text_out(dc, x, y, options, rect, text.is_null(), count, steps, |n| wide_from(text, Some(n))) }
}
