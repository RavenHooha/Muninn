//! Moving pixels: one bitmap onto another, through the raster operations,
//! the stretching and the blending Windows has.
//!
//! Everything comes down to `compose`: rows of a destination, each made
//! from what is there, what a brush lays down and what a source has, by
//! one byte that says for every one of the eight ways three bits can be
//! what comes of them. A source that is not simply moved - stretched,
//! turned, blended - is first made into a picture that is.

use crate::bitmap::{info_for, swapped, Canvas, Colours, Format, Info};
use crate::dc::{drawing, Map, State, Target};
use crate::heap::{floor, whole_part};
use crate::object::{fail, with, Handle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::paint::{self, Ink};
use crate::region::{Rect, Region, RGN_AND};
use alloc::boxed::Box;
use alloc::vec::Vec;

const PLAIN: Format = Format { bits: 32, colours: Colours::Plain };

// ---- one format's pixels as another's ---------------------------------------

pub enum Mix {
    /// The numbers mean the same.
    Same,
    /// A number is looked up.
    Table(Vec<u32>),
    /// One for this number and nothing for every other: a colour picture
    /// made one of a single bit, its background marked.
    Is(u32),
    /// Through the colour.
    Colour(Box<(Format, Format)>),
}

impl Mix {
    /// `text` and `back` are `COLORREF`s: what a one-bit picture's two
    /// numbers become, or (`back`) which colour becomes its one.
    pub fn between(from: &Format, to: &Format, text: u32, back: u32) -> Mix {
        if from == to {
            return Mix::Same;
        }
        let back = swapped(back);
        match (&from.colours, &to.colours) {
            (Colours::Mono, _) => Mix::Table(alloc::vec![to.pixel(swapped(text)), to.pixel(back)]),
            (Colours::Table(t), Colours::Mono) => {
                let paper = crate::bitmap::nearest(t, back) as usize;
                Mix::Table((0..t.len()).map(|i| (i == paper) as u32).collect())
            }
            (Colours::Table(t), _) => Mix::Table(t.iter().map(|&c| to.pixel(c)).collect()),
            (_, Colours::Mono) => Mix::Is(from.pixel(back)),
            _ => Mix::Colour(Box::new((from.clone(), to.clone()))),
        }
    }

    pub fn apply(&self, row: &mut [u32]) {
        match self {
            Mix::Same => {}
            Mix::Table(t) => {
                for v in row {
                    *v = t.get(*v as usize).copied().unwrap_or(0);
                }
            }
            Mix::Is(k) => {
                for v in row {
                    *v = (*v == *k) as u32;
                }
            }
            Mix::Colour(both) => {
                let (from, to) = &**both;
                if let (Colours::Plain, Colours::Plain) = (&from.colours, &to.colours) {
                    for v in row {
                        *v &= 0xFF_FFFF;
                    }
                    return;
                }
                if !matches!(to.colours, Colours::Table(_)) {
                    for v in row {
                        *v = to.pixel(from.rgb(*v));
                    }
                    return;
                }
                // Finding the nearest of a table's colours is slow and a
                // picture's colours repeat, so what was found is kept.
                let mut found: Vec<(u32, u32)> = alloc::vec![(u32::MAX, 0); 1024];
                for v in row {
                    let rgb = from.rgb(*v);
                    let slot = &mut found[((rgb ^ rgb >> 7 ^ rgb >> 14) & 1023) as usize];
                    if slot.0 != rgb {
                        *slot = (rgb, to.pixel(rgb));
                    }
                    *v = slot.1;
                }
            }
        }
    }
}

// ---- raster operations ---------------------------------------------------------

/// The third byte of a `COPYPEN`-style call: a drawing mode (R2_BLACK 1 to
/// R2_WHITE 16) as the operation on a pattern it is.
pub fn of_rop2(rop2: i32) -> u8 {
    let r = if (1..=16).contains(&rop2) { rop2 as u8 - 1 } else { 12 };
    (r & 3) * 0x05 | (r >> 2) * 0x50
}

fn uses_source(code: u8) -> bool {
    (code >> 2 ^ code) & 0x33 != 0
}
fn uses_pattern(code: u8) -> bool {
    (code >> 4 ^ code) & 0x0F != 0
}
fn uses_what_is_there(code: u8) -> bool {
    (code >> 1 ^ code) & 0x55 != 0
}

fn combine(code: u8, d: &mut [u32], s: &[u32], p: &[u32]) {
    let n = d.len();
    let (s, p) = (&s[..n], &p[..n]);
    macro_rules! each {
        (|$d:ident, $s:ident, $p:ident| $made:expr) => {
            for i in 0..n {
                let ($d, $s, $p) = (d[i], s[i], p[i]);
                d[i] = $made;
            }
        };
    }
    match code {
        0x00 => d.fill(0),
        0xFF => d.fill(!0),
        0xCC => d.copy_from_slice(s),
        0xF0 => d.copy_from_slice(p),
        0x55 => each!(|d, _s, _p| !d),
        0x5A => each!(|d, _s, p| d ^ p),
        0x66 => each!(|d, s, _p| d ^ s),
        0x88 => each!(|d, s, _p| d & s),
        0xEE => each!(|d, s, _p| d | s),
        0xAA => {}
        _ => {
            // Any of the 256: the ways that give a one, put together.
            let m: [u32; 8] = core::array::from_fn(|i| if code >> i & 1 != 0 { !0 } else { 0 });
            each!(|d, s, p| {
                let low = !s & (!d & m[0] | d & m[1]) | s & (!d & m[2] | d & m[3]);
                let high = !s & (!d & m[4] | d & m[5]) | s & (!d & m[6] | d & m[7]);
                !p & low | p & high
            })
        }
    }
}

// ---- the one loop -----------------------------------------------------------------

/// A source lying ready: the pixel at (x, y) is its (x + dx, y + dy).
pub struct Source<'a> {
    pub canvas: &'a Canvas,
    pub dx: i32,
    pub dy: i32,
    pub mix: &'a Mix,
}

fn memory(c: &Canvas) -> (usize, usize) {
    let (a, b) = (c.at as isize, c.at as isize + c.stride * (c.h as isize - 1).max(0));
    (a.min(b) as usize, a.max(b) as usize + c.stride.unsigned_abs())
}

/// Draws on the pixels of `area` the target's clipping lets through.
/// Every one of them must be on the source, if there is one.
pub fn compose(t: &Target, area: &Region, code: u8, ink: Option<&Ink>, source: Option<Source>) {
    let area = t.clip.combined(area, RGN_AND);
    if area.rects.is_empty() {
        return;
    }
    let source = source.filter(|_| uses_source(code));
    let ink = ink.filter(|_| uses_pattern(code));
    // Onto itself: what is read must not have been written yet. One
    // rectangle is done from the end that is safe; several are done from
    // a copy.
    let mut own: Vec<u32> = Vec::new();
    let mut backwards = false;
    let mut copied = None;
    if let Some(s) = &source {
        let (a, b) = (memory(&t.canvas), memory(s.canvas));
        if a.0 < b.1 && b.0 < a.1 {
            if let [r] = area.rects[..] {
                let (to, from) = unsafe { (t.canvas.row(r.top) as usize, s.canvas.row(r.top + s.dy) as usize) };
                backwards = (to > from) == (t.canvas.stride > 0);
            } else {
                let b = area.bounds();
                let w = (b.right - b.left) as usize;
                own.resize(w * (b.bottom - b.top) as usize, 0);
                for r in &area.rects {
                    for y in r.top..r.bottom {
                        let at = (y - b.top) as usize * w + (r.left - b.left) as usize;
                        unsafe { s.canvas.load(r.left + s.dx, y + s.dy, &mut own[at..at + (r.right - r.left) as usize]) };
                    }
                }
                copied = Some((picture(&mut own, w as i32), -b.left, -b.top));
            }
        }
    }
    let source = match (&source, &copied) {
        (Some(s), Some((c, dx, dy))) => Some(Source { canvas: c, dx: *dx, dy: *dy, mix: s.mix }),
        _ => source,
    };

    let widest = area.rects.iter().map(|r| r.right - r.left).max().unwrap_or(0) as usize;
    let deep = t.canvas.format.bits == 32;
    // Copying and filling, the two that matter, need nothing beside.
    let straight = match (code, &source, ink) {
        (0xCC, Some(s), _) => deep && s.canvas.format.bits == 32 && matches!(s.mix, Mix::Same),
        (0xF0, _, Some(Ink::Solid(_))) => deep,
        _ => false,
    };
    let room = if straight { 0 } else { widest };
    let mut from: Vec<u32> = alloc::vec![0; room];
    let mut pattern: Vec<u32> = alloc::vec![0; room];
    let mut there: Vec<u32> = alloc::vec![0; room];
    if let Some(Ink::Solid(v)) = ink {
        pattern.fill(*v);
    }
    let tiled = ink.filter(|i| !matches!(i, Ink::Solid(_)));
    let leaving = ink.filter(|i| i.leaves_some());
    let needs = !deep && (uses_what_is_there(code) || leaving.is_some());

    for r in &area.rects {
        let w = (r.right - r.left) as usize;
        for k in 0..r.bottom - r.top {
            let y = if backwards { r.bottom - 1 - k } else { r.top + k };
            unsafe {
                let at = t.canvas.row(y).add(4 * r.left as usize) as *mut u32;
                if straight {
                    if let Some(s) = &source {
                        let from = s.canvas.row(y + s.dy).add(4 * (r.left + s.dx) as usize);
                        core::ptr::copy(from, at as *mut u8, 4 * w);
                    } else if let Some(Ink::Solid(v)) = ink {
                        core::slice::from_raw_parts_mut(at, w).fill(*v);
                    }
                    continue;
                }
                if let Some(s) = &source {
                    s.canvas.load(r.left + s.dx, y + s.dy, &mut from[..w]);
                    s.mix.apply(&mut from[..w]);
                }
                if let Some(i) = tiled {
                    i.row(r.left, y, &mut pattern[..w]);
                }
                let d = if deep {
                    core::slice::from_raw_parts_mut(at, w)
                } else {
                    if needs {
                        t.canvas.load(r.left, y, &mut there[..w]);
                    }
                    &mut there[..w]
                };
                if let Some(i) = leaving {
                    // Where the brush lets what is there through, it is
                    // put back by taking it as the pattern's own result.
                    let was = d.to_vec();
                    combine(code, d, &from[..w], &pattern[..w]);
                    for (k, (d, was)) in d.iter_mut().zip(was).enumerate() {
                        if i.leaves(r.left + k as i32, y) {
                            *d = was;
                        }
                    }
                } else {
                    combine(code, d, &from[..w], &pattern[..w]);
                }
                if !deep {
                    t.canvas.store(r.left, y, &there[..w]);
                }
            }
        }
    }
}

/// Pixels of our own as a canvas: 32 bits each, whatever they mean.
pub fn picture(pixels: &mut Vec<u32>, w: i32) -> Canvas {
    let h = if w > 0 { pixels.len() as i32 / w } else { 0 };
    Canvas { at: pixels.as_mut_ptr() as *mut u8, stride: w as isize * 4, w, h, format: PLAIN }
}

// ---- where a source's pixels fall ---------------------------------------------------

/// One direction of a stretch: `n` pixels from `start`, over `m` of the
/// source's from `first`.
struct Axis {
    start: i32,
    n: i32,
    first: i32,
    m: i32,
    mirrored: bool,
    /// Pixel for pixel, for as far as both go.
    near: bool,
    /// Where a pixel lies between two of the source's alike, the first is
    /// taken: how the smooth mode makes a picture larger.
    first_of_two: bool,
}

impl Axis {
    /// Both directions, from a place and a length each, any of which may
    /// run backwards: such a one starts at its first pixel and goes down
    /// from it.
    ///
    /// Two sizes that are the same, or one apart both ways, are not
    /// stretched at all - Windows copies what there is - and the same
    /// size run backwards at both ends is a plain copy of what lies
    /// between.
    fn both(d: &Place, s: &Place) -> (Axis, Axis) {
        let turned = |d: i32, s: i32| (d < 0) != (s < 0);
        let (tx, ty) = (turned(d.w, s.w), turned(d.h, s.h));
        let apart = |a: i32, b: i32| a.saturating_abs().abs_diff(b.saturating_abs());
        let (ax, ay) = (apart(d.w, s.w), apart(d.h, s.h));
        let near = !tx && !ty && ax <= 1 && ay <= 1;
        let past = !(near && ax == 0 && ay == 0) as i32;
        let one = |d: i32, dn: i32, s: i32, sn: i32, mirrored: bool| {
            let least = |at: i32, n: i32| if n >= 0 { at } else { at.saturating_add(n).saturating_add(past) };
            Axis { start: least(d, dn), n: dn.saturating_abs(), first: least(s, sn), m: sn.saturating_abs(), mirrored, near, first_of_two: false }
        };
        (one(d.x, d.w, s.x, s.w, tx), one(d.y, d.h, s.y, s.h, ty))
    }

    /// The source's pixel for the i-th.
    fn cell(&self, i: i32) -> i32 {
        let (n, m) = (self.n as i64, self.m as i64);
        if self.near { i.min(self.m - 1) } else { (((2 * i as i64 + 1) * m - self.first_of_two as i64) / (2 * n)) as i32 }
    }

    /// For the pixel at `x`: the first and the last of the source's that
    /// come together there, and which of the two is its own.
    fn at(&self, x: i32) -> (i32, i32, i32) {
        let i = x - self.start;
        let c = self.cell(i);
        let from = if i == 0 { 0 } else { (self.cell(i - 1) + 1).min(c) };
        if self.mirrored {
            let end = self.first + self.m - 1;
            (end - c, end - from, end - c)
        } else {
            (self.first + from, self.first + c, self.first + c)
        }
    }

    /// How much of which source pixels the pixel at `x` is, for a smooth
    /// picture: the average of what it covers, or a mix of the two it lies
    /// between.
    fn shares(&self, x: i32) -> Vec<(i32, f32)> {
        let mut out = Vec::new();
        let i = x - self.start;
        let i = if self.mirrored { self.n - 1 - i } else { i };
        let ratio = self.m as f64 / self.n as f64;
        if self.n <= self.m {
            let (a, b) = (i as f64 * ratio, (i + 1) as f64 * ratio);
            for k in floor(a)..self.m.min(floor(b) + 1) {
                let part = b.min((k + 1) as f64) - a.max(k as f64);
                if part > 1e-9 {
                    out.push((self.first + k, (part / ratio) as f32));
                }
            }
        } else {
            let c = (i as f64 + 0.5) * ratio - 0.5;
            let k = floor(c);
            let part = (c - k as f64) as f32;
            let held = |k: i32| self.first + k.clamp(0, self.m - 1);
            out.push((held(k), 1.0 - part));
            out.push((held(k + 1), part));
        }
        out
    }
}

/// A source made ready for `compose`.
pub struct Laid {
    /// The pixels `canvas` is on, when they were made for it.
    _own: Vec<u32>,
    canvas: Canvas,
    mix: Mix,
    dx: i32,
    dy: i32,
    pub area: Region,
}

impl Laid {
    pub fn source(&self) -> Source<'_> {
        Source { canvas: &self.canvas, dx: self.dx, dy: self.dy, mix: &self.mix }
    }
}

pub const BLACKONWHITE: i32 = 1;
pub const WHITEONBLACK: i32 = 2;
pub const HALFTONE: i32 = 4;
/// For `lay`: colour on colour, with even one pixel more or less spread
/// over the whole of it, which `StretchBlt` does not do.
const SPREAD: i32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
pub const COLORONCOLOR: i32 = 3;

/// A place and a size, both of which may run backwards.
#[derive(Clone, Copy)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Place {
    /// The same in pixels.
    fn through(&self, m: &Map) -> Place {
        let (x, y) = m.point(self.x, self.y);
        let (r, b) = m.point(self.x.saturating_add(self.w), self.y.saturating_add(self.h));
        Place { x, y, w: r - x, h: b - y }
    }
    fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.x.saturating_add(self.w), self.y.saturating_add(self.h))
    }
}

/// Lays the part `s` of a source (in its own pixels) on `d` (in the
/// program's units). Pixels the source does not have are left out.
#[allow(clippy::too_many_arguments)]
pub fn lay(t: &Target, map: &Map, d: Place, from: &Canvas, there: &Rect, s: Place, mode: i32, to: &Format, mix: Mix) -> Laid {
    let none = |mix| Laid { _own: Vec::new(), canvas: from.clone(), mix, dx: 0, dy: 0, area: Region::default() };
    let seen = t.clip.bounds();
    if !map.straight() {
        return turned(&seen, map, d, from, there, s, mix);
    }
    let p = d.through(map);
    if p.w == 0 || p.h == 0 || s.w == 0 || s.h == 0 {
        return none(mix);
    }
    let (mut ax, mut ay) = Axis::both(&p, &s);
    if mode == SPREAD {
        (ax.near, ay.near) = (false, false);
    }
    if mode == HALFTONE {
        (ax.first_of_two, ay.first_of_two) = (true, true);
        (ax.near, ay.near) = (ax.near && ax.n == ax.m, ay.near && ay.n == ay.m);
    }
    let covers = Rect::new(ax.start, ay.start, ax.start.saturating_add(ax.n), ay.start.saturating_add(ay.n));
    if ax.n == ax.m && ay.n == ay.m && !ax.mirrored && !ay.mirrored {
        let (dx, dy) = (ax.first - ax.start, ay.first - ay.start);
        let area = covers.and(&there.moved(-dx, -dy));
        return Laid { _own: Vec::new(), canvas: from.clone(), mix, dx, dy, area: if area.empty() { Region::default() } else { Region::rect(area) } };
    }
    // The part of it that is seen and that the source has.
    let area = covers.and(&seen);
    if area.empty() {
        return none(mix);
    }
    // For each column: where it is, the source's that come together there,
    // and its own.
    let list = |from: i32, to: i32, axis: &Axis, least: i32, most: i32| (from..to).map(|x| (x, axis.at(x)))
        .filter(|(_, c)| c.2 >= least && c.2 < most)
        .map(|(x, c)| (x, c.0.max(least), c.1.min(most - 1), c.2)).collect::<Vec<_>>();
    let xs = list(area.left, area.right, &ax, there.left, there.right);
    let ys = list(area.top, area.bottom, &ay, there.top, there.bottom);
    let (Some(x0), Some(x1), Some(y0), Some(y1)) = (xs.first(), xs.last(), ys.first(), ys.last()) else { return none(mix) };
    let area = Rect::new(x0.0, y0.0, x1.0 + 1, y1.0 + 1);
    let w = xs.len();
    let mut own: Vec<u32> = alloc::vec![0; w * ys.len()];
    // Windows smooths a picture only where it makes it smaller.
    if mode == HALFTONE && (ax.n < ax.m || ay.n < ay.m) {
        smoothed(from, there, to, &ax, &ay, &area, &mut own);
    } else {
        let gather = |all: &mut u32, v: u32| match mode {
            WHITEONBLACK => *all |= v,
            BLACKONWHITE => *all &= v,
            _ => {}
        };
        let groups = mode == BLACKONWHITE || mode == WHITEONBLACK;
        // The columns of the source that are looked at.
        let least = xs.iter().map(|c| c.1).min().unwrap_or(0);
        let most = xs.iter().map(|c| c.2).max().unwrap_or(0);
        let mut row: Vec<u32> = alloc::vec![0; (most - least + 1) as usize];
        let mut had = None;
        for (k, &(_, a, b, own_row)) in ys.iter().enumerate() {
            // The row just made again, for a picture made taller.
            if had == Some((a, b)) {
                own.copy_within((k - 1) * w..k * w, k * w);
                continue;
            }
            had = Some((a, b));
            let out = &mut own[k * w..(k + 1) * w];
            let across = |row: &[u32], c: &(i32, i32, i32, i32)| {
                let mut v = row[(c.3 - least) as usize];
                if groups {
                    row[(c.1 - least) as usize..=(c.2 - least) as usize].iter().for_each(|&o| gather(&mut v, o));
                }
                v
            };
            // Pixels come together as the destination's numbers.
            unsafe { from.load(least, own_row, &mut row) };
            mix.apply(&mut row);
            out.iter_mut().zip(&xs).for_each(|(o, c)| *o = across(&row, c));
            if groups {
                for y in (a..=b).filter(|&y| y != own_row) {
                    unsafe { from.load(least, y, &mut row) };
                    mix.apply(&mut row);
                    out.iter_mut().zip(&xs).for_each(|(o, c)| gather(o, across(&row, c)));
                }
            }
        }
    }
    let canvas = picture(&mut own, w as i32);
    Laid { _own: own, canvas, mix: Mix::Same, dx: -area.left, dy: -area.top, area: Region::rect(area) }
}

type Three = [f32; 3];

/// One direction of the smooth way: the places kept between its two
/// halves, and which of them make each pixel.
struct Lane {
    /// What of the source each place is: an average where the picture
    /// shrinks, and the source's own pixels where it does not.
    gathered: Vec<Vec<(i32, f32)>>,
    /// Which places each pixel is a mix of.
    spread: Vec<Vec<(i32, f32)>>,
    shrinks: bool,
    grows: bool,
}

impl Lane {
    /// For the pixels from `from` to `to`; the source has those from
    /// `least` to `most`. Each side has one place more, where there is
    /// one, to be a neighbour.
    fn new(a: &Axis, from: i32, to: i32, least: i32, most: i32) -> Lane {
        let (shrinks, grows) = (a.n < a.m, a.n > a.m);
        let held = |v: Vec<(i32, f32)>| v.into_iter().map(|s| (s.0.clamp(least, most - 1), s.1)).collect::<Vec<_>>();
        if shrinks {
            let (x0, x1) = ((from - 1).max(a.start), (to + 1).min(a.start + a.n));
            return Lane {
                gathered: (x0..x1).map(|x| held(a.shares(x))).collect(),
                spread: (from..to).map(|x| alloc::vec![(x - x0, 1.0)]).collect(),
                shrinks, grows,
            };
        }
        let spread: Vec<Vec<(i32, f32)>> = (from..to).map(|x| held(a.shares(x))).collect();
        let (mut x0, mut x1) = (most, least);
        spread.iter().flatten().for_each(|s| (x0, x1) = (x0.min(s.0), x1.max(s.0 + 1)));
        let (x0, x1) = ((x0 - 1).max(a.first).max(least), (x1 + 1).min(a.first + a.m).min(most));
        Lane {
            gathered: (x0..x1).map(|k| alloc::vec![(k, 1.0)]).collect(),
            spread: spread.into_iter().map(|v| v.into_iter().map(|s| (s.0 - x0, s.1)).collect()).collect(),
            shrinks, grows,
        }
    }
}

/// What averaging loses, given back: each value half as much again, less
/// `part` of each neighbour. At an end a value is its own neighbour.
fn sharpened(from: &[Three], w: usize, part: f32, across: bool, down: bool) -> Vec<Three> {
    let h = from.len() / w;
    let mut out = Vec::with_capacity(from.len());
    for y in 0..h {
        let (up, low) = (y.saturating_sub(1) * w, (y + 1).min(h - 1) * w);
        for x in 0..w {
            let it = &from[y * w + x];
            let (l, r) = (&from[y * w + x.saturating_sub(1)], &from[y * w + (x + 1).min(w - 1)]);
            let (u, d) = (&from[up + x], &from[low + x]);
            out.push(core::array::from_fn(|i| {
                let mut sides = 0.0;
                if across {
                    sides += l[i] + r[i];
                }
                if down {
                    sides += u[i] + d[i];
                }
                (it[i] * 1.5 - sides * part).clamp(0.0, 255.0)
            }));
        }
    }
    out
}

/// The smooth way, as Windows does it: averaged where the picture shrinks,
/// made sharper, and mixed where it grows.
fn smoothed(from: &Canvas, there: &Rect, to: &Format, ax: &Axis, ay: &Axis, area: &Rect, own: &mut [u32]) {
    let x = Lane::new(ax, area.left, area.right, there.left, there.right);
    let y = Lane::new(ay, area.top, area.bottom, there.top, there.bottom);
    let w = x.gathered.len();
    let mut row: Vec<u32> = alloc::vec![0; (there.right - there.left) as usize];
    let mut between: Vec<Three> = Vec::with_capacity(w * y.gathered.len());
    for shares in &y.gathered {
        let at = between.len();
        between.resize(at + w, [0.0; 3]);
        for &(sy, down) in shares {
            unsafe { from.load(there.left, sy, &mut row) };
            for (o, shares) in between[at..].iter_mut().zip(&x.gathered) {
                for &(sx, across) in shares {
                    let c = from.format.rgb(row[(sx - there.left) as usize]);
                    let part = across * down;
                    o[0] += (c >> 16 & 0xFF) as f32 * part;
                    o[1] += (c >> 8 & 0xFF) as f32 * part;
                    o[2] += (c & 0xFF) as f32 * part;
                }
            }
        }
    }
    if x.shrinks && y.shrinks {
        between = sharpened(&between, w, 0.125, true, true);
    } else {
        between = sharpened(&between, w, 0.25, x.shrinks, y.shrinks);
        if x.grows || y.grows {
            between = sharpened(&between, w, 0.25, x.grows, y.grows);
        }
    }
    let wide = x.spread.len();
    for (out, down) in own.chunks_exact_mut(wide).zip(&y.spread) {
        for (o, across) in out.iter_mut().zip(&x.spread) {
            let mut v = [0.0f32; 3];
            for &(sy, a) in down {
                for &(sx, b) in across {
                    let c = &between[sy as usize * w + sx as usize];
                    (0..3).for_each(|i| v[i] += c[i] * a * b);
                }
            }
            // A hair over, so that a whole number made of parts is whole.
            let b = |v: f32| whole_part(v + 0.004).min(255);
            *o = to.pixel(b(v[0]) << 16 | b(v[1]) << 8 | b(v[2]));
        }
    }
}

/// Through a transform that turns: every pixel looks up where it came
/// from.
fn turned(seen: &Rect, map: &Map, d: Place, from: &Canvas, there: &Rect, s: Place, mix: Mix) -> Laid {
    let shape = map.region(&d.rect()).combined(&Region::rect(*seen), RGN_AND);
    let b = shape.bounds();
    let none = Laid { _own: Vec::new(), canvas: from.clone(), mix: Mix::Same, dx: 0, dy: 0, area: Region::default() };
    let Some(back) = map.inverse() else { return none };
    if b.empty() || d.w == 0 || d.h == 0 {
        return none;
    }
    let w = (b.right - b.left) as usize;
    let mut own = alloc::vec![0u32; w * (b.bottom - b.top) as usize];
    let mut spans = Vec::new();
    // A quarter turn is still whole pixels, and their middles are read; any
    // other is read at the points where pixels lie.
    let half = if map.a == 0.0 && map.d == 0.0 { (0.5, 0.5) } else { (0.0, 0.0) };
    let (kx, ky) = (s.w as f64 / d.w as f64, s.h as f64 / d.h as f64);
    for r in &shape.rects {
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let (u, v) = back.at(x as f64 + half.0, y as f64 + half.1);
                let (sx, sy) = (floor(s.x as f64 + (u - d.x as f64) * kx), floor(s.y as f64 + (v - d.y as f64) * ky));
                if sx >= there.left && sx < there.right && sy >= there.top && sy < there.bottom {
                    let at = (y - b.top) as usize * w + (x - b.left) as usize;
                    unsafe { from.load(sx, sy, &mut own[at..at + 1]) };
                    match spans.last_mut() {
                        Some((ly, _, right)) if *ly == y && *right == x => *right = x + 1,
                        _ => spans.push((y, x, x + 1)),
                    }
                }
            }
        }
    }
    mix.apply(&mut own);
    let canvas = picture(&mut own, w as i32);
    Laid { _own: own, canvas, mix: Mix::Same, dx: -b.left, dy: -b.top, area: Region::of_spans(spans) }
}

// ---- the calls ------------------------------------------------------------------------

/// The ink of the brush a context has selected. Between a hatch's lines
/// these calls put the background whatever the background mode: only
/// shapes let through what is there.
fn selected_ink(g: &crate::object::Gdi, dc: Handle, now: &State, format: &Format) -> Option<Ink> {
    let d = g.dc(dc)?;
    let mut now = now.clone();
    now.back_mode = 2;
    paint::brush(g, now.brush, &now, |c| d.rgb(g, c), format)
}

/// A context's pixels as a source, and which of them there are.
fn reading(g: &crate::object::Gdi, dc: Handle) -> Result<(Canvas, Rect, State), u32> {
    let Some(d) = g.dc(dc) else { return Err(0) };
    let Some((c, mine)) = d.canvas(g) else { return Err(ERROR_NOT_SUPPORTED) };
    let now = d.now.clone();
    // Turned sources are not read, on Windows either.
    if !now.map().straight() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((c, mine.bounds(), now))
}

fn stretch(dc: Handle, d: Place, source: Handle, s: Place, rop: u32) -> i32 {
    let code = (rop >> 16) as u8;
    let r = drawing(dc, |g, t, now| {
        let ink = selected_ink(g, dc, &now, &t.canvas.format);
        if uses_pattern(code) && ink.is_none() {
            // A brush that draws nothing leaves everything be.
            return Ok(());
        }
        if !uses_source(code) {
            compose(t, &now.map().region(&d.rect()), code, ink.as_ref(), None);
            return Ok(());
        }
        let (c, there, from) = reading(g, source)?;
        let mono = matches!(c.format.colours, Colours::Mono);
        let mix = Mix::between(&c.format, &t.canvas.format, now.text, if mono { now.back } else { from.back });
        let s = s.through(&from.map());
        let laid = lay(t, &now.map(), d, &c, &there, s, now.stretch, &t.canvas.format, mix);
        compose(t, &laid.area, code, ink.as_ref(), Some(laid.source()));
        Ok(())
    });
    match r {
        Some(Ok(())) => 1,
        Some(Err(code)) => {
            if code != 0 {
                fail(code);
            }
            0
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn BitBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, source: Handle, sx: i32, sy: i32, rop: u32) -> i32 {
    stretch(dc, Place { x, y, w, h }, source, Place { x: sx, y: sy, w, h }, rop)
}

#[unsafe(no_mangle)]
pub extern "win64" fn StretchBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, source: Handle, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32,
) -> i32 {
    stretch(dc, Place { x, y, w, h }, source, Place { x: sx, y: sy, w: sw, h: sh }, rop)
}

#[unsafe(no_mangle)]
pub extern "win64" fn PatBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32 {
    if uses_source((rop >> 16) as u8) {
        return 0;
    }
    stretch(dc, Place { x, y, w, h }, core::ptr::null_mut(), Place { x: 0, y: 0, w: 0, h: 0 }, rop)
}

/// For user32 and the controls: a rectangle of one colour, with no brush
/// made for it.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_fill(dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32) -> i32 {
    if w == 0 || h == 0 {
        return 1;
    }
    drawing(dc, |_, t, now| {
        let ink = paint::flat(&t.canvas.format, swapped(colour), swapped(now.back));
        compose(t, &now.map().region(&Place { x, y, w, h }.rect()), 0xF0, Some(&ink), None);
    }).is_some() as i32
}

// ---- from a program's own memory --------------------------------------------------------

/// Pixels in memory, stretched onto a context. The rows of a picture that
/// lies bottom up are counted from the bottom.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StretchDIBits(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32,
    bits: *const u8, info: *const u8, usage: u32, rop: u32,
) -> i32 {
    let code = (rop >> 16) as u8;
    drawing(dc, |g, t, now| {
        let ink = selected_ink(g, dc, &now, &t.canvas.format);
        let d = Place { x, y, w, h };
        if !uses_source(code) {
            if ink.is_some() || !uses_pattern(code) {
                compose(t, &now.map().region(&d.rect()), code, ink.as_ref(), None);
            }
            return h.saturating_abs();
        }
        let Some(i) = (unsafe { info_for(g, dc, info, usage) }).filter(|_| !bits.is_null()) else {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        };
        // Windows has two ways here. A plain copy counts the picture's rows
        // from its bottom, whichever way up they lie; with any other raster
        // operation a picture that lies top down is counted from its top,
        // and the answer is the height as the header has it.
        let plain = rop == SRCCOPY;
        let (mut d, mut s) = (d, Place { x: sx, y: sy, w: sw, h: sh });
        // Of a copy one for one from the first row, only what is wanted is
        // read - and taken for the whole picture.
        let rows = if plain && w > 0 && sx == 0 && (w, h) == (sw, sh) && sy == 0 && (0..i.h).contains(&h) { h } else { i.h };
        if plain || i.up {
            s.y = rows.saturating_sub(sy).saturating_sub(sh);
        }
        if plain {
            // Backwards at both ends is forwards.
            let ahead = |at: &mut i32, n: &mut i32| (*at, *n) = (at.saturating_add(*n).saturating_add(1), n.saturating_neg());
            if d.w < 0 && s.w < 0 {
                ahead(&mut d.x, &mut d.w);
                ahead(&mut s.x, &mut s.w);
            }
            if d.h < 0 && s.h < 0 {
                ahead(&mut d.y, &mut d.h);
                ahead(&mut s.y, &mut s.h);
            }
        }
        let c = i.canvas(bits, rows);
        let there = Rect::new(0, 0, c.w, c.h);
        let mix = Mix::between(&c.format, &t.canvas.format, now.text, now.back);
        let (ax, ay) = Axis::both(&d, &s);
        let read = Rect::new(ax.first, ay.first, ax.first.saturating_add(ax.m), ay.first.saturating_add(ay.m));
        if plain && read.and(&there).empty() {
            return 0;
        }
        let laid = lay(t, &now.map(), d, &c, &there, s, if plain && now.stretch == COLORONCOLOR { SPREAD } else { now.stretch }, &t.canvas.format, mix);
        if ink.is_some() || !uses_pattern(code) {
            compose(t, &laid.area, code, ink.as_ref(), Some(laid.source()));
        }
        if plain || i.up { rows } else { -rows }
    }).unwrap_or(0)
}

/// Some rows of a picture, one for one. `sy` counts from the bottom of the
/// picture, whichever way it lies.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDIBitsToDevice(
    dc: Handle, x: i32, y: i32, w: u32, h: u32, sx: i32, sy: i32, start: u32, lines: u32,
    bits: *const u8, info: *const u8, usage: u32,
) -> i32 {
    drawing(dc, |g, t, now| {
        let Some(i) = (unsafe { info_for(g, dc, info, usage) }).filter(|_| !bits.is_null()) else {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let (c, first, lines) = unsafe { i.part(bits, start, lines) };
        let (w, h) = (w.min(i32::MAX as u32) as i32, h.min(i32::MAX as u32) as i32);
        let top = i.h.saturating_sub(sy).saturating_sub(h);
        let (px, py) = now.map().point(x, y);
        // From the context's rows to those of the whole picture.
        let (dx, dy) = (sx.saturating_sub(px), top.saturating_sub(py));
        let here = Rect::new(0, first.max(0), c.w, first.saturating_add(c.h).min(i.h));
        let area = Rect::new(px, py, px.saturating_add(w), py.saturating_add(h)).and(&here.moved(-dx, -dy));
        if !area.empty() {
            let mix = Mix::between(&c.format, &t.canvas.format, now.text, now.back);
            compose(t, &Region::rect(area), 0xCC, None, Some(Source { canvas: &c, dx, dy: dy.saturating_sub(first), mix: &mix }));
        }
        let wanted = sy.saturating_add(h).saturating_sub(start.min(i32::MAX as u32) as i32);
        if i.up && wanted >= 0 { lines.min(wanted) } else { lines }
    }).unwrap_or(0)
}

// ---- blending ------------------------------------------------------------------------------

const TWO: u32 = 0x00FF_00FF;

/// Two bytes at a time, each by a part in 255, rounded.
fn parted(v: u32, by: u32) -> u32 {
    let t = (v & TWO) * by + 0x0080_0080;
    (t + (t >> 8 & TWO)) >> 8 & TWO
}

fn dimmed(v: u32, by: u32) -> u32 {
    parted(v, by) | parted(v >> 8, by) << 8
}

/// One picture laid over another by how solid it is: the same everywhere
/// (a constant), by its own fourth byte, or both.
#[unsafe(no_mangle)]
pub extern "win64" fn GdiAlphaBlend(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, source: Handle, sx: i32, sy: i32, sw: i32, sh: i32, how: u32,
) -> i32 {
    let (op, constant, own) = (how & 0xFF, how >> 16 & 0xFF, how >> 24);
    let done = drawing(dc, |g, t, now| {
        let (c, there, from) = reading(g, source).map_err(|e| if e == 0 { ERROR_INVALID_HANDLE } else { e })?;
        let s = Place { x: sx, y: sy, w: sw, h: sh }.through(&from.map());
        let inside = Rect::new(s.x, s.y, s.x.saturating_add(s.w), s.y.saturating_add(s.h));
        if op != 0 || own > 1 || (own == 1 && c.format.bits != 32) || w < 0 || h < 0 || s.w < 0 || s.h < 0
            || inside.and(&there) != inside
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mix = Mix::between(&c.format, &PLAIN, now.text, now.back);
        // Wholly solid it is a copy like any other.
        let copy = constant == 255 && own == 0;
        let mode = if copy { COLORONCOLOR } else { SPREAD };
        let laid = lay(t, &now.map(), Place { x, y, w, h }, &c, &there, s, mode, &PLAIN, mix);
        each_row(t, &laid, false, |d, s| {
            if own == 1 {
                for (d, &s) in d.iter_mut().zip(s) {
                    let s = if constant == 255 { s } else { dimmed(s, constant) };
                    *d = match s >> 24 {
                        255 => s,
                        // Colours stronger than their own fourth byte run over
                        // into the next one.
                        a => s.wrapping_add(dimmed(*d, 255 - a)),
                    };
                }
            } else {
                let rest = 255 - constant;
                // Pictures without a fourth byte count as solid.
                let solid = if copy || c.format.bits == 32 { 0 } else { 0xFF00_0000 };
                for (d, &s) in d.iter_mut().zip(s) {
                    let half = |s: u32, d: u32| {
                        let t = (s & TWO) * constant + (d & TWO) * rest + 0x0080_0080;
                        (t + (t >> 8 & TWO)) >> 8 & TWO
                    };
                    *d = half(s, *d) | half((s | solid) >> 8, *d >> 8) << 8;
                }
            }
        });
        Ok(())
    });
    match done {
        Some(Ok(())) => 1,
        Some(Err(e)) => {
            fail(e);
            0
        }
        None => 0,
    }
}

/// Runs over the rows of what was laid out: what is there, as colours,
/// and what came. With `keep`, a pixel left alone keeps its number, bits
/// that mean nothing and all.
pub fn each_row(t: &Target, laid: &Laid, keep: bool, mut f: impl FnMut(&mut [u32], &[u32])) {
    let area = t.clip.combined(&laid.area, RGN_AND);
    let b = area.bounds();
    let s = laid.source();
    let plain = t.canvas.format == PLAIN;
    let mut from = alloc::vec![0u32; (b.right - b.left) as usize];
    let mut there = alloc::vec![0u32; from.len()];
    let mut had = Vec::new();
    // Onto itself: read whole, first.
    let mut own = Vec::new();
    let w = from.len();
    let (m, n) = (memory(&t.canvas), memory(s.canvas));
    if m.0 < n.1 && n.0 < m.1 {
        own.resize(w * (b.bottom - b.top) as usize, 0);
        for r in &area.rects {
            for y in r.top..r.bottom {
                let at = (y - b.top) as usize * w + (r.left - b.left) as usize;
                unsafe { s.canvas.load(r.left + s.dx, y + s.dy, &mut own[at..at + (r.right - r.left) as usize]) };
            }
        }
    }
    for r in &area.rects {
        let n = (r.right - r.left) as usize;
        for y in r.top..r.bottom {
            unsafe {
                if own.is_empty() {
                    s.canvas.load(r.left + s.dx, y + s.dy, &mut from[..n]);
                } else {
                    let at = (y - b.top) as usize * w + (r.left - b.left) as usize;
                    from[..n].copy_from_slice(&own[at..at + n]);
                }
                s.mix.apply(&mut from[..n]);
                let d = &mut there[..n];
                t.canvas.load(r.left, y, d);
                if !plain {
                    had.clear();
                    had.extend(d.iter().map(|&v| (v, t.canvas.format.rgb(v))));
                    d.iter_mut().zip(&had).for_each(|(v, o)| *v = o.1);
                }
                f(d, &from[..n]);
                if !plain {
                    d.iter_mut().zip(&had).for_each(|(v, o)| *v = if keep && *v == o.1 { o.0 } else { t.canvas.format.pixel(*v & 0xFF_FFFF) });
                }
                t.canvas.store(r.left, y, d);
            }
        }
    }
}

/// A copy that leaves out one of the source's colours.
#[unsafe(no_mangle)]
pub extern "win64" fn GdiTransparentBlt(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, source: Handle, sx: i32, sy: i32, sw: i32, sh: i32, colour: u32,
) -> i32 {
    let done = drawing(dc, |g, t, now| {
        let (c, there, from) = reading(g, source).map_err(|e| if e == 0 { ERROR_INVALID_HANDLE } else { e })?;
        let s = Place { x: sx, y: sy, w: sw, h: sh }.through(&from.map());
        if w < 0 || h < 0 || s.w < 0 || s.h < 0 || s.rect().and(&there) != s.rect() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mix = Mix::between(&c.format, &PLAIN, now.text, now.back);
        let laid = lay(t, &now.map(), Place { x, y, w, h }, &c, &there, s, SPREAD, &PLAIN, mix);
        let key = c.format.rgb(c.format.pixel(swapped(colour)));
        each_row(t, &laid, true, |d, s| {
            for (d, &s) in d.iter_mut().zip(s) {
                if s & 0xFF_FFFF != key {
                    *d = s & 0xFF_FFFF;
                }
            }
        });
        Ok(())
    });
    match done {
        Some(Ok(())) => 1,
        Some(Err(e)) => {
            fail(e);
            0
        }
        None => 0,
    }
}

/// How a source that is read alone is read: for `GetPixel`.
pub fn pixel_at(dc: Handle, x: i32, y: i32) -> Option<u32> {
    with(|g| {
        let d = g.dc(dc)?;
        let t = d.target(g)?;
        let (x, y) = d.now.map().point(x, y);
        if !t.clip.has(x, y) {
            return None;
        }
        let mut v = [0];
        unsafe { t.canvas.load(x, y, &mut v) };
        Some(swapped(t.canvas.format.rgb(v[0])))
    })
}
