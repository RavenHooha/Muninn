//! Turning outlines into pixels: how much of each pixel the ink covers.
//!
//! A pixel row is sampled on sixteen lines, and on each line the covered
//! stretch is measured exactly, so an upright stem's edge is right to a
//! 255th of a pixel and a slope's to a sixteenth of a row. Contours are
//! filled by winding number, which is how both font formats mean them:
//! overlapping parts stay solid.

use crate::num::{ceil, floor, sqrt};
use crate::outline::{on_curve, Path, Point, Segment};
use alloc::vec;
use alloc::vec::Vec;

/// A straight edge, in pixels with y down, going from the upper end to
/// the lower; `way` says which way the contour ran. A level edge crosses
/// no sampling line and is kept for `on_or_off`, which turns the page.
#[derive(Clone, Copy, Debug)]
struct Edge {
    top: Point,
    bottom: Point,
    way: i32,
}

/// The sampling lines in a row of pixels.
const LINES: usize = 16;

/// The furthest from the origin a point may be, and the most pixels a
/// picture may have. Past either there is no picture: DirectWrite has a
/// limit too (its bounds come back empty), and a caller then fills the
/// outline itself.
const FAR: f32 = 16_000.0;
const MOST: i64 = 1 << 24;

/// Shapes to be drawn together, as edges.
#[derive(Default)]
pub struct Ink {
    edges: Vec<Edge>,
    /// Left, top, right, bottom.
    bounds: Option<[f32; 4]>,
    too_far: bool,
}

/// A 2x3 matrix, in the order DWRITE_MATRIX and D2D's have:
/// x' = x*m[0] + y*m[2] + m[4], y' = x*m[1] + y*m[3] + m[5].
pub type Matrix = [f32; 6];

pub fn apply(m: &Matrix, p: Point) -> Point {
    (p.0 * m[0] + p.1 * m[2] + m[4], p.0 * m[1] + p.1 * m[3] + m[5])
}

/// `a`, then `b`.
pub fn then(a: &Matrix, b: &Matrix) -> Matrix {
    let o = apply(b, (a[4], a[5]));
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        o.0,
        o.1,
    ]
}

impl Ink {
    /// Adds a shape under a matrix that takes it to pixels.
    pub fn add(&mut self, path: &Path, m: &Matrix) {
        for c in &path.contours {
            let start = apply(m, c.start);
            let mut here = start;
            for s in &c.segments {
                match *s {
                    Segment::Line(p) => {
                        let p = apply(m, p);
                        self.edge(here, p);
                        here = p;
                    }
                    Segment::Curve(a, b, p) => {
                        let (a, b, p) = (apply(m, a), apply(m, b), apply(m, p));
                        // As many pieces as keep each within a twentieth
                        // of a pixel of the curve.
                        let bend = |a: Point, b: Point, c: Point| {
                            let (x, y) = (a.0 - 2.0 * b.0 + c.0, a.1 - 2.0 * b.1 + c.1);
                            x * x + y * y
                        };
                        let most = sqrt(bend(here, a, b).max(bend(a, b, p)));
                        let n = ceil(sqrt(15.0 * most)).clamp(1.0, 128.0) as u32;
                        let from = here;
                        for i in 1..=n {
                            let q = if i == n { p } else { on_curve(from, a, b, p, i as f32 / n as f32) };
                            self.edge(here, q);
                            here = q;
                        }
                    }
                }
            }
            self.edge(here, start);
        }
    }

    fn edge(&mut self, a: Point, b: Point) {
        for p in [a, b] {
            // Written so that a NaN is too far as well.
            if !(p.0.abs() < FAR && p.1.abs() < FAR) {
                self.too_far = true;
                return;
            }
            let r = self.bounds.unwrap_or([p.0, p.1, p.0, p.1]);
            self.bounds = Some([r[0].min(p.0), r[1].min(p.1), r[2].max(p.0), r[3].max(p.1)]);
        }
        if a.1 <= b.1 {
            self.edges.push(Edge { top: a, bottom: b, way: 1 });
        } else {
            self.edges.push(Edge { top: b, bottom: a, way: -1 });
        }
    }

    /// The pixels the ink touches - left, top, right, bottom - each side
    /// moved out by `more` of a pixel across. All zero when there are
    /// none, or too many.
    pub fn pixels(&self, more: f32) -> [i32; 4] {
        let Some(b) = self.bounds else { return [0; 4] };
        if self.too_far || b[0] >= b[2] || b[1] >= b[3] {
            return [0; 4];
        }
        let r = [floor(b[0] - more) as i32, floor(b[1]) as i32, ceil(b[2] + more) as i32, ceil(b[3]) as i32];
        if (r[2] - r[0]) as i64 * (r[3] - r[1]) as i64 > MOST { [0; 4] } else { r }
    }

    /// Calls `with(line, from, to)` for every covered stretch of every
    /// sampling line, `each` lines to a unit of y, line 0 being the first
    /// under `top`.
    fn stretches(&self, top: i32, lines: usize, each: usize, mut with: impl FnMut(usize, f32, f32)) {
        let mut order: Vec<&Edge> = self.edges.iter().collect();
        order.sort_unstable_by(|a, b| a.top.1.total_cmp(&b.top.1));
        let mut next = 0;
        let mut active: Vec<&Edge> = Vec::new();
        let mut cuts: Vec<(f32, i32)> = Vec::new();
        for line in 0..lines {
            let y = top as f32 + (line as f32 + 0.5) / each as f32;
            while next < order.len() && order[next].top.1 <= y {
                active.push(order[next]);
                next += 1;
            }
            active.retain(|e| e.bottom.1 > y);
            cuts.clear();
            for e in &active {
                let t = (y - e.top.1) / (e.bottom.1 - e.top.1);
                cuts.push((e.top.0 + (e.bottom.0 - e.top.0) * t, e.way));
            }
            cuts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let (mut wind, mut from) = (0, 0.0);
            for &(x, way) in &cuts {
                if wind == 0 {
                    from = x;
                }
                wind += way;
                if wind == 0 && x > from {
                    with(line, from, x);
                }
            }
        }
    }

    /// How much of each pixel of a rectangle is covered, 0 to 255, row by
    /// row. `across` splits each pixel into that many columns (three, for
    /// a screen's red, green and blue).
    pub fn cover(&self, area: [i32; 4], across: usize) -> Vec<u8> {
        let (w, h) = ((area[2] - area[0]).max(0) as usize * across, (area[3] - area[1]).max(0) as usize);
        let mut out = vec![0u8; w * h];
        if out.is_empty() || self.too_far {
            return out;
        }
        // `part[i]` is coverage of column i alone; `full[i]` starts (or,
        // negative, ends) a stretch of wholly covered columns.
        let mut part = vec![0.0f32; w + 1];
        let mut full = vec![0i32; w + 2];
        let mut row = 0;
        let mut finish = |row: usize, part: &mut Vec<f32>, full: &mut Vec<i32>| {
            let mut depth = 0;
            for (i, o) in out[row * w..(row + 1) * w].iter_mut().enumerate() {
                depth += full[i];
                let v = (part[i] + depth as f32) * (255.0 / LINES as f32) + 0.5;
                *o = v.clamp(0.0, 255.0) as u8;
            }
            part.fill(0.0);
            full.fill(0);
        };
        self.stretches(area[1], h * LINES, LINES, |line, from, to| {
            while row < line / LINES {
                finish(row, &mut part, &mut full);
                row += 1;
            }
            let at = |x: f32| ((x - area[0] as f32) * across as f32).clamp(0.0, w as f32);
            let (a, b) = (at(from), at(to));
            let (i, j) = (a as usize, b as usize);
            if i == j {
                part[i] += b - a;
            } else {
                part[i] += (i + 1) as f32 - a;
                part[j] += b - j as f32;
                full[i + 1] += 1;
                full[j] -= 1;
            }
        });
        finish(row, &mut part, &mut full);
        out
    }

    /// Black or white: a pixel is on when its middle is covered, 1 or 0
    /// each. A stem or bar too thin to cover any middle still gets the
    /// pixel it is in, so that small text does not lose its strokes.
    pub fn on_or_off(&self, area: [i32; 4]) -> Vec<u8> {
        let (w, h) = ((area[2] - area[0]).max(0) as usize, (area[3] - area[1]).max(0) as usize);
        let mut out = vec![0u8; w * h];
        if out.is_empty() || self.too_far {
            return out;
        }
        let column = |x: f32, first: i32, n: usize| (floor(x) as i32 - first).clamp(0, n as i32 - 1) as usize;
        self.stretches(area[1], h, 1, |line, from, to| {
            let (a, b) = (ceil(from - 0.5) as i32 - area[0], ceil(to - 0.5) as i32 - area[0]);
            if a == b {
                out[line * w + column((from + to) / 2.0, area[0], w)] = 1;
            } else {
                out[line * w + a.clamp(0, w as i32) as usize..line * w + b.clamp(0, w as i32) as usize].fill(1);
            }
        });
        // Bars lying down are found the same way with the page turned.
        let turned = Ink { edges: self.edges_turned(), bounds: None, too_far: false };
        turned.stretches(area[0], w, 1, |x, from, to| {
            if ceil(from - 0.5) == ceil(to - 0.5) {
                out[column((from + to) / 2.0, area[1], h) * w + x] = 1;
            }
        });
        out
    }

    /// The edges with x and y exchanged.
    fn edges_turned(&self) -> Vec<Edge> {
        self.edges
            .iter()
            .map(|e| {
                let (a, b) = ((e.top.1, e.top.0), (e.bottom.1, e.bottom.0));
                if a.1 <= b.1 {
                    Edge { top: a, bottom: b, way: e.way }
                } else {
                    Edge { top: b, bottom: a, way: -e.way }
                }
            })
            .collect()
    }
}

/// Coverage at three columns to the pixel, softened for a screen whose
/// pixels are red, green and blue stripes: each stripe takes a third from
/// either side of it, as DirectWrite's do, so that no edge is a colour.
/// Rows are padded with nothing at the ends, which `Ink::pixels(1.0 /
/// 3.0)` left room for.
pub fn soften(rows: &mut [u8], width: usize) {
    if width == 0 {
        return;
    }
    for row in rows.chunks_exact_mut(width) {
        let mut before = 0;
        for i in 0..width {
            let (here, after) = (row[i] as u32, row.get(i + 1).copied().unwrap_or(0) as u32);
            row[i] = ((before + here + after + 1) / 3) as u8;
            before = here;
        }
    }
}

/// The smallest rectangle around the pixels of a picture that are on.
pub fn trim(picture: &[u8], area: [i32; 4]) -> [i32; 4] {
    let w = (area[2] - area[0]).max(0) as usize;
    let mut r: Option<[i32; 4]> = None;
    for (i, _) in picture.iter().enumerate().filter(|p| *p.1 != 0) {
        let (x, y) = (area[0] + (i % w) as i32, area[1] + (i / w) as i32);
        let b = r.unwrap_or([x, y, x + 1, y + 1]);
        r = Some([b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)]);
    }
    r.unwrap_or([0; 4])
}
