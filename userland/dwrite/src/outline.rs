//! A glyph's shape: closed contours of lines and curves, in design units
//! with y up, and the changes made to one before it is drawn.

use crate::num::sqrt;
use crate::sfnt::{Font, Outlines};
use alloc::vec::Vec;

pub type Point = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(Point),
    Curve(Point, Point, Point),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Contour {
    pub start: Point,
    pub segments: Vec<Segment>,
}

/// Each contour is closed by a straight line to its start, which is not
/// among its segments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub contours: Vec<Contour>,
}

/// The shape of a glyph at a place on the font's axes (normalised, empty
/// for a font as it is). Nothing for a glyph the font does not have, or
/// whose description is broken.
pub fn glyph(font: &Font, data: &[u8], glyph: u16, at: &[f32]) -> Path {
    if glyph >= font.glyphs {
        return Path::default();
    }
    match font.outlines {
        Outlines::TrueType => crate::glyf::outline(font, data, glyph, at),
        Outlines::Cff => crate::cff::outline(font, data, glyph),
        Outlines::None => None,
    }
    .unwrap_or_default()
}

impl Path {
    pub fn is_empty(&self) -> bool {
        self.contours.is_empty()
    }

    pub fn move_to(&mut self, p: Point) {
        self.contours.push(Contour { start: p, segments: Vec::new() });
    }

    pub fn line_to(&mut self, p: Point) {
        if let Some(c) = self.contours.last_mut() {
            c.segments.push(Segment::Line(p));
        }
    }

    pub fn curve_to(&mut self, a: Point, b: Point, p: Point) {
        if let Some(c) = self.contours.last_mut() {
            c.segments.push(Segment::Curve(a, b, p));
        }
    }

    /// A quadratic curve, as TrueType has them, as the cubic that is the
    /// same curve.
    pub fn quad_to(&mut self, from: Point, c: Point, p: Point) {
        let third = |e: Point| (e.0 + (c.0 - e.0) * 2.0 / 3.0, e.1 + (c.1 - e.1) * 2.0 / 3.0);
        self.curve_to(third(from), third(p), p);
    }

    /// Every point moved by `f`, control points too - right for any
    /// transform that keeps straight lines straight.
    pub fn map(&mut self, f: impl Fn(Point) -> Point) {
        for c in &mut self.contours {
            c.start = f(c.start);
            for s in &mut c.segments {
                *s = match *s {
                    Segment::Line(p) => Segment::Line(f(p)),
                    Segment::Curve(a, b, p) => Segment::Curve(f(a), f(b), f(p)),
                };
            }
        }
    }

    /// Left, bottom, right, top of the shape itself: where a curve turns,
    /// and not where its control points are. `None` when there is none.
    pub fn bounds(&self) -> Option<[f32; 4]> {
        let mut b: Option<[f32; 4]> = None;
        let mut take = |p: Point| {
            b = Some(match b {
                None => [p.0, p.1, p.0, p.1],
                Some(b) => [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)],
            });
        };
        for c in &self.contours {
            let mut from = c.start;
            take(from);
            for s in &c.segments {
                match *s {
                    Segment::Line(p) => {
                        take(p);
                        from = p;
                    }
                    Segment::Curve(p1, p2, p) => {
                        take(p);
                        for t in turns(from.0, p1.0, p2.0, p.0).into_iter().chain(turns(from.1, p1.1, p2.1, p.1)) {
                            if t > 0.0 && t < 1.0 {
                                take(on_curve(from, p1, p2, p, t));
                            }
                        }
                        from = p;
                    }
                }
            }
        }
        b
    }

    /// The bold DirectWrite makes for a family without one. The shape
    /// grows by `amount` in all, to the right and upwards; its left and
    /// bottom edges stay.
    ///
    /// Each point moves away from the ink by half the amount along both
    /// of its edges' normals, and then everything moves right and up by
    /// that half.
    pub fn embolden(&mut self, amount: f32) {
        let area: f32 = self.contours.iter().map(|c| signed_area(&points(c))).sum();
        // Which side of an edge is outside follows from which way round
        // the outer contours go; TrueType and CFF differ.
        let side = if area < 0.0 { -0.5 } else { 0.5 } * amount;
        for c in &mut self.contours {
            let old = points(c);
            let mut new = old.clone();
            for (i, p) in new.iter_mut().enumerate() {
                let (Some(a), Some(b)) = (edge(&old, i, false), edge(&old, i, true)) else { continue };
                // The meeting point of the two moved edges, held to the
                // amount each way so that a sharp corner does not spike.
                let dot = (1.0 + a.0 * b.0 + a.1 * b.1).max(0.05);
                let (x, y) = ((a.1 + b.1) / dot, -(a.0 + b.0) / dot);
                p.0 += x.clamp(-1.0, 1.0) * side + amount / 2.0;
                p.1 += y.clamp(-1.0, 1.0) * side + amount / 2.0;
            }
            put_points(c, &new);
        }
    }
}

/// The contour's points in order, control points included.
fn points(c: &Contour) -> Vec<Point> {
    let mut out = Vec::with_capacity(1 + c.segments.len() * 3);
    out.push(c.start);
    for s in &c.segments {
        match *s {
            Segment::Line(p) => out.push(p),
            Segment::Curve(a, b, p) => out.extend([a, b, p]),
        }
    }
    out
}

fn put_points(c: &mut Contour, from: &[Point]) {
    let mut from = from.iter().copied();
    let mut next = || from.next().unwrap_or_default();
    c.start = next();
    for s in &mut c.segments {
        *s = match s {
            Segment::Line(_) => Segment::Line(next()),
            Segment::Curve(..) => Segment::Curve(next(), next(), next()),
        };
    }
}

/// The direction of the edge into (or out of) point `i`, passing over
/// points in the same place.
fn edge(p: &[Point], i: usize, out: bool) -> Option<Point> {
    let n = p.len();
    for k in 1..n {
        let j = if out { (i + k) % n } else { (i + n - k) % n };
        let (dx, dy) = if out { (p[j].0 - p[i].0, p[j].1 - p[i].1) } else { (p[i].0 - p[j].0, p[i].1 - p[j].1) };
        let length = sqrt(dx * dx + dy * dy);
        if length > 0.01 {
            return Some((dx / length, dy / length));
        }
    }
    None
}

fn signed_area(p: &[Point]) -> f32 {
    let mut sum = 0.0;
    for (i, a) in p.iter().enumerate() {
        let b = p[(i + 1) % p.len()];
        sum += a.0 * b.1 - b.0 * a.1;
    }
    sum / 2.0
}

pub fn on_curve(a: Point, b: Point, c: Point, d: Point, t: f32) -> Point {
    let u = 1.0 - t;
    let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (a.0 * w0 + b.0 * w1 + c.0 * w2 + d.0 * w3, a.1 * w0 + b.1 * w1 + c.1 * w2 + d.1 * w3)
}

/// Where a cubic stops going one way along an axis: the roots of its
/// derivative. A place that is not on the curve comes back as -1.
fn turns(a: f32, b: f32, c: f32, d: f32) -> [f32; 2] {
    let (p, q, r) = (d - a + 3.0 * (b - c), 2.0 * (a - 2.0 * b + c), b - a);
    if p.abs() < 1e-4 {
        return [if q.abs() < 1e-6 { -1.0 } else { -r / q }, -1.0];
    }
    let under = q * q - 4.0 * p * r;
    if under < 0.0 {
        return [-1.0; 2];
    }
    let root = sqrt(under);
    [(-q + root) / (2.0 * p), (-q - root) / (2.0 * p)]
}
