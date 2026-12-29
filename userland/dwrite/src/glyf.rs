//! TrueType outlines: the `glyf` table.
//!
//! A glyph is contours of points on and off the curve, or a list of other
//! glyphs to put together. The instructions a glyph carries for fitting
//! it to a pixel grid are not run: the outline is the designer's, at
//! every size.

use crate::outline::{Path, Point};
use crate::sfnt::{f2dot14, i16at, u16at, u32at, u8at, Font};
use crate::vary;
use alloc::vec::Vec;

/// How deep glyphs may be made of glyphs, and how many pieces and points
/// one may come to. Real fonts stay far below; a font made to waste time
/// is stopped here.
const DEEP: u32 = 8;
const PIECES: u32 = 256;
const POINTS: usize = 1 << 16;

#[derive(Clone, Copy, Debug, Default)]
struct Dot {
    x: f32,
    y: f32,
    on: bool,
}

#[derive(Default)]
struct Shape {
    dots: Vec<Dot>,
    /// Index one past the last point of each contour.
    ends: Vec<usize>,
    /// Where the glyph's origin is among these points: a glyph is placed
    /// by its left bearing in `hmtx`, which most fonts make the same as
    /// where its points are, and some do not. The axes move it as well.
    origin: f32,
}

/// USE_MY_METRICS: the glyph has this piece's advance and bearing, not
/// those `hmtx` gives it.
const METRICS: u16 = 0x200;

/// Where a glyph's description is, empty for one with no ink.
fn find<'a>(font: &Font, data: &'a [u8], glyph: u16) -> Option<&'a [u8]> {
    let loca = font.table(data, b"loca")?;
    let glyf = font.table(data, b"glyf")?;
    let g = glyph as usize;
    let (start, end) = if font.long_loca {
        (u32at(loca, g * 4)? as usize, u32at(loca, g * 4 + 4)? as usize)
    } else {
        (u16at(loca, g * 2)? as usize * 2, u16at(loca, g * 2 + 2)? as usize * 2)
    };
    // Some fonts' last glyph is said to run past the table; what there is
    // of it is read.
    glyf.get(start..end.min(glyf.len()))
}

/// The box a glyph's description gives: left, bottom, right, top.
pub fn extents(font: &Font, data: &[u8], glyph: u16) -> Option<[i16; 4]> {
    let d = find(font, data, glyph)?;
    if i16at(d, 0)? == 0 {
        return None;
    }
    Some([i16at(d, 2)?, i16at(d, 4)?, i16at(d, 6)?, i16at(d, 8)?])
}

pub fn outline(font: &Font, data: &[u8], glyph: u16, at: &[f32]) -> Option<Path> {
    let mut pieces = 0;
    let shape = load(font, data, glyph, at, 0, &mut pieces)?;
    let mut path = Path::default();
    let mut first = 0;
    for &end in &shape.ends {
        contour(&mut path, &shape.dots[first..end], -shape.origin);
        first = end;
    }
    Some(path)
}

fn origin(font: &Font, data: &[u8], glyph: u16, d: &[u8]) -> f32 {
    i16at(d, 2).unwrap_or(0) as f32 - font.advance(data, glyph).left as f32
}

/// The glyph whose advance a glyph has: itself, or the piece that says
/// so.
pub fn measured_by(font: &Font, data: &[u8], glyph: u16) -> u16 {
    let mut glyph = glyph;
    for _ in 0..DEEP {
        let Some(d) = find(font, data, glyph) else { break };
        if i16at(d, 0).unwrap_or(0) >= 0 {
            break;
        }
        let Some(p) = pieces_of(d).unwrap_or_default().into_iter().rfind(|p| p.flags & METRICS != 0) else { break };
        glyph = p.glyph;
    }
    glyph
}

/// One contour: between two points off the curve there is one on it that
/// the font leaves out, halfway.
fn contour(path: &mut Path, dots: &[Dot], dx: f32) {
    if dots.len() < 2 {
        return;
    }
    let p = |d: Dot| (d.x + dx, d.y);
    let half = |a: Point, b: Point| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let n = dots.len();
    // Where a contour starts shows in a dashed outline, so it is where
    // DirectWrite has it: the first point, or the last if the first is off
    // the curve, or halfway if both are.
    let (start, first, left) = match (dots[0].on, dots[n - 1].on) {
        (true, _) => (p(dots[0]), 1, n - 1),
        (false, true) => (p(dots[n - 1]), 0, n - 1),
        _ => (half(p(dots[n - 1]), p(dots[0])), 0, n),
    };
    path.move_to(start);
    let mut here = start;
    let mut off: Option<Point> = None;
    for k in 0..left {
        let d = dots[(first + k) % n];
        let q = p(d);
        match (off, d.on) {
            (None, true) => {
                path.line_to(q);
                here = q;
            }
            (None, false) => off = Some(q),
            (Some(c), true) => {
                path.quad_to(here, c, q);
                here = q;
                off = None;
            }
            (Some(c), false) => {
                let m = half(c, q);
                path.quad_to(here, c, m);
                here = m;
                off = Some(q);
            }
        }
    }
    if let Some(c) = off {
        path.quad_to(here, c, start);
    }
}

fn load(font: &Font, data: &[u8], glyph: u16, at: &[f32], depth: u32, pieces: &mut u32) -> Option<Shape> {
    *pieces += 1;
    if depth > DEEP || *pieces > PIECES || glyph >= font.glyphs {
        return None;
    }
    let d = find(font, data, glyph)?;
    if d.is_empty() {
        return Some(Shape::default());
    }
    match i16at(d, 0)? {
        n if n >= 0 => simple(font, data, glyph, at, d, n as usize),
        _ => composite(font, data, glyph, at, d, depth, pieces),
    }
}

fn simple(font: &Font, data: &[u8], glyph: u16, at: &[f32], d: &[u8], contours: usize) -> Option<Shape> {
    let mut shape = Shape { origin: origin(font, data, glyph, d), ..Shape::default() };
    let mut last = 0;
    for i in 0..contours {
        let end = u16at(d, 10 + i * 2)? as usize + 1;
        if end < last {
            return None;
        }
        shape.ends.push(end);
        last = end;
    }
    let mut pos = 10 + contours * 2;
    pos += 2 + u16at(d, pos)? as usize;
    // Every point takes at least a third of a flag byte's repeat, so the
    // count - at most 65,536 - bounds this whatever the glyph's size.
    let mut flags = Vec::with_capacity(last);
    while flags.len() < last {
        let f = u8at(d, pos)?;
        pos += 1;
        let mut n = 1;
        if f & 8 != 0 {
            n += u8at(d, pos)? as usize;
            pos += 1;
        }
        for _ in 0..n.min(last - flags.len()) {
            flags.push(f);
        }
    }
    let mut read = |short: u8, same: u8| -> Option<Vec<i32>> {
        let mut out = Vec::with_capacity(last);
        let mut v = 0i32;
        for f in &flags {
            if f & short != 0 {
                let by = u8at(d, pos)? as i32;
                v += if f & same != 0 { by } else { -by };
                pos += 1;
            } else if f & same == 0 {
                v += i16at(d, pos)? as i32;
                pos += 2;
            }
            out.push(v);
        }
        Some(out)
    };
    let (xs, ys) = (read(2, 16)?, read(4, 32)?);
    for ((&x, &y), f) in xs.iter().zip(&ys).zip(&flags) {
        shape.dots.push(Dot { x: x as f32, y: y as f32, on: f & 1 != 0 });
    }
    if !at.is_empty() {
        let points: Vec<Point> = shape.dots.iter().map(|p| (p.x, p.y)).collect();
        if let Some((deltas, shift)) = vary::glyph(font, data, glyph, at, &points, Some(&shape.ends)) {
            for (p, by) in shape.dots.iter_mut().zip(deltas) {
                p.x += by.0;
                p.y += by.1;
            }
            shape.origin += shift;
        }
    }
    Some(shape)
}

struct Piece {
    flags: u16,
    glyph: u16,
    args: (i32, i32),
    matrix: [f32; 4],
}

fn pieces_of(d: &[u8]) -> Option<Vec<Piece>> {
    let mut list = Vec::new();
    let mut pos = 10;
    loop {
        let (flags, piece) = (u16at(d, pos)?, u16at(d, pos + 2)?);
        pos += 4;
        let is_offset = flags & 2 != 0;
        let args = if flags & 1 != 0 {
            let (a, b) = (u16at(d, pos)?, u16at(d, pos + 2)?);
            pos += 4;
            if is_offset { (a as i16 as i32, b as i16 as i32) } else { (a as i32, b as i32) }
        } else {
            let (a, b) = (u8at(d, pos)?, u8at(d, pos + 1)?);
            pos += 2;
            if is_offset { (a as i8 as i32, b as i8 as i32) } else { (a as i32, b as i32) }
        };
        let mut matrix = [1.0, 0.0, 0.0, 1.0];
        if flags & 0x08 != 0 {
            let s = f2dot14(d, pos)?;
            matrix = [s, 0.0, 0.0, s];
            pos += 2;
        } else if flags & 0x40 != 0 {
            matrix = [f2dot14(d, pos)?, 0.0, 0.0, f2dot14(d, pos + 2)?];
            pos += 4;
        } else if flags & 0x80 != 0 {
            matrix = [f2dot14(d, pos)?, f2dot14(d, pos + 2)?, f2dot14(d, pos + 4)?, f2dot14(d, pos + 6)?];
            pos += 8;
        }
        list.push(Piece { flags, glyph: piece, args, matrix });
        if flags & 0x20 == 0 {
            break;
        }
        if list.len() > PIECES as usize {
            return None;
        }
    }
    Some(list)
}

fn composite(
    font: &Font, data: &[u8], glyph: u16, at: &[f32], d: &[u8], depth: u32, pieces: &mut u32,
) -> Option<Shape> {
    let list = pieces_of(d)?;
    let mut shape = Shape { origin: origin(font, data, glyph, d), ..Shape::default() };
    // On the axes a composite moves its pieces, each as if it were one
    // point.
    let mut moves = Vec::new();
    if !at.is_empty() {
        let points: Vec<Point> = list
            .iter()
            .map(|p| if p.flags & 2 != 0 { (p.args.0 as f32, p.args.1 as f32) } else { (0.0, 0.0) })
            .collect();
        if let Some((deltas, shift)) = vary::glyph(font, data, glyph, at, &points, None) {
            moves = deltas;
            shape.origin += shift;
        }
    }
    for (i, p) in list.iter().enumerate() {
        let mut part = load(font, data, p.glyph, at, depth + 1, pieces)?;
        if shape.dots.len() + part.dots.len() > POINTS {
            return None;
        }
        let [a, b, c, e] = p.matrix;
        for q in &mut part.dots {
            (q.x, q.y) = (q.x * a + q.y * c, q.x * b + q.y * e);
        }
        let (dx, dy) = if p.flags & 2 != 0 {
            let by = moves.get(i).copied().unwrap_or((0.0, 0.0));
            let (x, y) = (p.args.0 as f32 + by.0, p.args.1 as f32 + by.1);
            // SCALED_COMPONENT_OFFSET: the offset is in the piece's own
            // units. Unset - or both ways set - it is in the glyph's.
            if p.flags & 0x1800 == 0x800 { (x * a + y * c, x * b + y * e) } else { (x, y) }
        } else {
            // A point of what is there already, and one of the piece to
            // lay on it.
            let to = shape.dots.get(p.args.0 as usize)?;
            let from = part.dots.get(p.args.1 as usize)?;
            (to.x - from.x, to.y - from.y)
        };
        if p.flags & METRICS != 0 {
            shape.origin = part.origin;
        }
        let base = shape.dots.len();
        shape.dots.extend(part.dots.iter().map(|q| Dot { x: q.x + dx, y: q.y + dy, on: q.on }));
        shape.ends.extend(part.ends.iter().map(|e| e + base));
    }
    Some(shape)
}

