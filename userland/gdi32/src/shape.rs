//! Lines and shapes: pens along paths, brushes inside them.
//!
//! A shape is worked out as a region - the pixels it is - and then drawn
//! in one go, so that where a path crosses itself it is drawn once, and
//! clipping and raster operations are `compose`'s and nobody else's.

use crate::bitmap::swapped;
use crate::blit::{compose, of_rop2};
use crate::dc::{drawing, Dc, Map, State, Target};
use crate::heap::{ceil, floor, round, sqrt};
use crate::object::{fail, with, Gdi, Handle, Object, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::paint::{self, Pen, PEN_OF_DC, PS_INSIDEFRAME};
use crate::path::{recording, BEZIER, LINE, MOVE};
use crate::region::{Rect, Region, RGN_AND, RGN_DIFF, RGN_OR};
use alloc::vec::Vec;

type Point = (f64, f64);

// ---- curves -----------------------------------------------------------------

/// How far along a quarter's sides the points that pull its curve are.
const PULL: f64 = 0.552_284_749_8;

/// The points of an ellipse in a box, from its right-hand side round by
/// the top, a sixteenth of a pixel fine. Each quarter is one curve cut
/// into straight pieces: more, the bigger it is.
fn ellipse(l: f64, t: f64, r: f64, b: f64) -> Vec<Point> {
    let (cx, cy, a, h) = ((l + r) / 2.0, (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0);
    let side = (r - l).max(b - t);
    let n = if side < 14.0 { 2 } else if side <= 60.0 { 4 } else if side <= 200.0 { 8 } else if side <= 800.0 { 16 } else { 48 };
    let fine = |v: f64| round(v * 16.0) as f64 / 16.0;
    let mut out = Vec::with_capacity(4 * n);
    for (x, y) in [((1.0, 0.0), (0.0, -1.0)), ((0.0, -1.0), (-1.0, 0.0)), ((-1.0, 0.0), (0.0, 1.0)), ((0.0, 1.0), (1.0, 0.0))] {
        for k in 0..n {
            let s = k as f64 / n as f64;
            let u = 1.0 - s;
            let along = u * u * u + 3.0 * u * u * s + 3.0 * u * s * s * PULL;
            let other = s * s * s + 3.0 * s * s * u + 3.0 * s * u * u * PULL;
            out.push((fine(cx + a * (x.0 * along + y.0 * other)), fine(cy + h * (x.1 * along + y.1 * other))));
        }
    }
    out
}

/// An ellipse pulled apart, each quarter in its own corner of a box.
fn rounded(l: f64, t: f64, r: f64, b: f64, w: f64, h: f64) -> Vec<Point> {
    let (w, h) = (w.min(r - l), h.min(b - t));
    if w <= 0.0 || h <= 0.0 {
        return alloc::vec![(r, t), (l, t), (l, b), (r, b)];
    }
    let e = ellipse(0.0, 0.0, w, h);
    let quarter = e.len() / 4;
    let mut out = Vec::with_capacity(e.len() + 4);
    for (k, (x, y)) in [(r - w, t), (l, t), (l, b - h), (r - w, b - h)].into_iter().enumerate() {
        out.extend((0..=quarter).map(|i| {
            let p = e[(k * quarter + i) % e.len()];
            (p.0 + x, p.1 + y)
        }));
    }
    out
}

/// The box that a round shape with no pen round it fills: a pixel's middle
/// short on the right and below, and a quarter of one tighter all round.
fn tight(r: &Rect) -> (f64, f64, f64, f64) {
    (r.left as f64 - 0.25, r.top as f64 - 0.25, r.right as f64 - 1.75, r.bottom as f64 - 1.75)
}

/// What an ellipse covers, with no pen round it.
pub fn ellipse_inside(r: Rect) -> Region {
    let (l, t, r, b) = tight(&r);
    if l >= r || t >= b { Region::default() } else { Region::of_outlines(&[ellipse(l, t, r, b)], true) }
}

/// A rectangle with its corners cut to quarters of a `w` by `h` ellipse,
/// with no pen round it.
pub fn round_inside(r: Rect, w: i32, h: i32) -> Region {
    let (l, t, r, b) = tight(&r);
    if l >= r || t >= b {
        return Region::default();
    }
    Region::of_outlines(&[rounded(l, t, r, b, w.saturating_abs() as f64 - 0.5, h.saturating_abs() as f64 - 0.5)], true)
}

/// The part of a closed path from where one ray from the middle meets it
/// to where another does, going the way the path goes.
fn between(path: &[Point], middle: Point, from: Point, to: Point) -> Vec<Point> {
    let cross = |u: Point, v: Point| u.0 * v.1 - u.1 * v.0;
    let off = |p: Point| (p.0 - middle.0, p.1 - middle.1);
    let meets = |ray: Point| {
        let ray = off(ray);
        for i in 0..path.len() {
            let (a, b) = (off(path[i]), off(path[(i + 1) % path.len()]));
            let (u, v) = (cross(a, ray), cross(b, ray));
            if u <= 0.0 && v > 0.0 {
                let k = u / (u - v);
                return (i, k, (middle.0 + a.0 + k * (b.0 - a.0), middle.1 + a.1 + k * (b.1 - a.1)));
            }
        }
        (0, 0.0, path[0])
    };
    let (s, e) = (meets(from), meets(to));
    let mut out = alloc::vec![s.2];
    let whole = (s.0, s.1) >= (e.0, e.1);
    let n = if whole { e.0 + path.len() - s.0 } else { e.0 - s.0 };
    out.extend((1..=n).map(|k| path[(s.0 + k) % path.len()]));
    out.push(e.2);
    out
}

pub(crate) fn curve(p: [Point; 4], out: &mut Vec<Point>) {
    let far = |a: Point, b: Point| (a.0 - b.0).abs().max((a.1 - b.1).abs());
    let size = far(p[0], p[1]) + far(p[1], p[2]) + far(p[2], p[3]);
    let n = (ceil(sqrt(size)) + 1).clamp(2, 200);
    for k in 1..=n {
        let s = k as f64 / n as f64;
        let u = 1.0 - s;
        let w = [u * u * u, 3.0 * u * u * s, 3.0 * u * s * s, s * s * s];
        let f = |g: fn(Point) -> f64| (0..4).map(|i| w[i] * g(p[i])).sum::<f64>();
        out.push((f(|p| p.0), f(|p| p.1)));
    }
}

// ---- pens ---------------------------------------------------------------------

/// The pixels of a line one pixel wide: the nearest to it in every column,
/// or every row if it is steep, the end left off unless `joined` - a
/// curve's pieces end between pixels, and must not leave a gap where they
/// meet. `each` is given them in order.
fn thin(a: Point, b: Point, seen: &Rect, joined: bool, mut each: impl FnMut(i32, i32)) -> i64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let steep = dy.abs() > dx.abs();
    // Along, across: the way it goes most, and the other.
    let (a, d, least, most) = if steep {
        ((a.1, a.0), (dy, dx), seen.top, seen.bottom)
    } else {
        (a, (dx, dy), seen.left, seen.right)
    };
    if d.0 == 0.0 {
        return 0;
    }
    let end = a.0 + d.0;
    let mut put = |v: i32| {
        let across = ceil(a.1 + (v as f64 - a.0) * d.1 / d.0 - 0.5);
        if steep { each(across, v) } else { each(v, across) }
    };
    // Only what can be seen is walked, however long the line is.
    if d.0 > 0.0 {
        let (from, to) = (ceil(a.0), if joined { floor(end) + 1 } else { ceil(end) });
        (from.max(least)..to.min(most)).for_each(&mut put);
        (to - from) as i64
    } else {
        let (from, to) = (floor(a.0), if joined { ceil(end) - 1 } else { floor(end) });
        ((to + 1).max(least)..(from + 1).min(most)).rev().for_each(&mut put);
        (from - to) as i64
    }
}

/// The lengths of a broken line's strokes and gaps in turn.
fn dashes(pen: &Pen) -> Vec<i64> {
    let fixed: &[i64] = match pen.style {
        1 => &[18, 6],
        2 => &[3, 3],
        3 => &[9, 6, 3, 6],
        4 => &[9, 3, 3, 3, 3, 3],
        // The program's own, which `ExtCreatePen` took, in units of
        // three pixels as the styles above are; and every other pixel.
        7 => return pen.more.map_or(Vec::new(), |m| m.strokes[..m.count as usize].iter().map(|&s| s as i64 * 3).collect()),
        8 => &[1, 1],
        _ => &[],
    };
    fixed.to_vec()
}

/// The pixels a pen leaves along some paths, and those of the gaps
/// between its strokes.
pub(crate) fn stroked(paths: &[Vec<Point>], pen: &Pen, width: i32, seen: &Rect, curved: bool) -> (Region, Region) {
    let mut ink: Vec<(i32, i32, i32)> = Vec::new();
    let mut gaps: Vec<(i32, i32, i32)> = Vec::new();
    let add = |to: &mut Vec<(i32, i32, i32)>, x: i32, y: i32| match to.last_mut() {
        Some(l) if l.0 == y && l.2 == x => l.2 = x + 1,
        _ => to.push((y, x, x + 1)),
    };
    for path in paths {
        if width > 1 {
            for p in path.windows(2) {
                let at = |p: Point| (round(p.0), round(p.1));
                Region::stroke(&mut ink, at(p[0]), at(p[1]), width, (seen.top, seen.bottom));
            }
            continue;
        }
        let dashes = dashes(pen);
        let long: i64 = dashes.iter().sum();
        let mut walked = 0;
        let mut last: Option<(i32, i32)> = None;
        for p in path.windows(2) {
            if dashes.is_empty() {
                let mut started = !curved;
                thin(p[0], p[1], seen, curved, |x, y| {
                    // Two pieces of a curve, one steep and one flat, can
                    // miss each other by a pixel: the one they meet in.
                    if !started && last.is_some_and(|(lx, ly): (i32, i32)| (lx - x).abs() > 1 || (ly - y).abs() > 1) {
                        add(&mut ink, ceil(p[0].0 - 0.5), ceil(p[0].1 - 0.5));
                    }
                    started = true;
                    last = Some((x, y));
                    add(&mut ink, x, y);
                });
                continue;
            }
            let steep = (p[1].1 - p[0].1).abs() > (p[1].0 - p[0].0).abs();
            let start = if steep { round(p[0].1) } else { round(p[0].0) };
            let gone = thin(p[0], p[1], seen, curved, |x, y| {
                let mut k = (walked + (if steep { y } else { x } - start).unsigned_abs() as i64) % long;
                let mut n = 0;
                while k >= dashes[n] {
                    k -= dashes[n];
                    n += 1;
                }
                add(if n % 2 == 0 { &mut ink } else { &mut gaps }, x, y);
            });
            walked += gone;
        }
    }
    (Region::of_spans(ink), Region::of_spans(gaps))
}

/// A context's pen, and how many pixels wide it is there. None for the
/// one that draws nothing.
pub(crate) fn pen_of(g: &Gdi, now: &State) -> Option<(Pen, i32)> {
    let Some(Object::Pen(p)) = g.get(now.pen) else { return None };
    if p.none() {
        return None;
    }
    let m = now.map();
    let long = sqrt(m.a * m.a + m.b * m.b);
    Some((*p, round(p.width as f64 * long).max(1)))
}

fn colour(g: &Gdi, dc: Handle, c: u32) -> u32 {
    g.dc(dc).map_or(swapped(c), |d: &Dc| d.rgb(g, c))
}

/// Draws a pen's pixels, already worked out.
fn ink(g: &Gdi, dc: Handle, t: &Target, now: &State, pen: &Pen, on: &Region, gaps: &Region) {
    let back = colour(g, dc, now.back);
    let c = colour(g, dc, if pen.style == PEN_OF_DC { now.dc_pen } else { pen.colour });
    let code = of_rop2(now.rop2);
    if !gaps.rects.is_empty() && now.back_mode != 1 {
        compose(t, gaps, code, Some(&paint::flat(&t.canvas.format, back, back)), None);
    }
    compose(t, on, code, Some(&paint::flat(&t.canvas.format, c, back)), None);
}

pub(crate) fn filled(g: &Gdi, dc: Handle, t: &Target, now: &State, area: &Region) {
    if let Some(i) = paint::brush(g, now.brush, now, |c| colour(g, dc, c), &t.canvas.format) {
        compose(t, area, of_rop2(now.rop2), Some(&i), None);
    }
}

pub(crate) fn lines(g: &Gdi, dc: Handle, t: &Target, now: &State, paths: &[Vec<Point>], curved: bool) {
    let Some((pen, width)) = pen_of(g, now) else { return };
    let seen = t.clip.bounds();
    // A drawing mode that turns pixels over does it once for every line
    // that crosses one, when the lines are thin and solid.
    if width == 1 && !curved && dashes(&pen).is_empty() && !matches!(now.rop2, 1 | 4 | 13 | 16) {
        for p in paths.iter().flat_map(|p| p.windows(2)) {
            let (on, _) = stroked(&[p.to_vec()], &pen, width, &seen, false);
            ink(g, dc, t, now, &pen, &on, &Region::default());
        }
        return;
    }
    let (on, gaps) = stroked(paths, &pen, width, &seen, curved);
    ink(g, dc, t, now, &pen, &on, &gaps);
}

/// Fills the inside of closed paths and draws round them.
fn shape(g: &Gdi, dc: Handle, t: &Target, now: &State, mut paths: Vec<Vec<Point>>, curved: bool) {
    let b = t.clip.bounds();
    filled(g, dc, t, now, &Region::of_outlines_between(&paths, now.fill_mode == 2, b.top, b.bottom));
    for p in &mut paths {
        if let Some(&first) = p.first() {
            p.push(first);
        }
    }
    lines(g, dc, t, now, &paths, curved);
}

// ---- into a path --------------------------------------------------------------------

/// The context's position, in pixels.
fn here(now: &State) -> Point {
    now.map().fine(now.at.0, now.at.1)
}

/// The sides a round shape's curves run along, for a path, and how its
/// points get to pixels: at once where rectangles stay upright - the
/// right and bottom sides then a pixel in, or not, as the mode says - and
/// through the transform where they do not.
struct Edges {
    sides: (f64, f64, f64, f64),
    through: Option<Map>,
}

impl Edges {
    fn put(&self, p: Point) -> Point {
        self.through.as_ref().map_or(p, |m| m.at(p.0, p.1))
    }
}

fn edges(now: &State, r: Rect) -> Option<Edges> {
    let m = now.map();
    if m.straight() {
        let b = boxed(now, r)?;
        return Some(Edges { sides: (b.left as f64, b.top as f64, b.right as f64 - 1.0, b.bottom as f64 - 1.0), through: None });
    }
    let r = r.sorted();
    Some(Edges { sides: (r.left as f64, r.top as f64, r.right as f64, r.bottom as f64), through: Some(m) })
}

/// A box with its corners rounded to quarters of an ellipse `w` by `h`
/// at the half, as the pieces of a path: from the right side round by
/// the top, each corner one curve, with a straight side between them
/// where `sides` says there are any.
fn round_corners(l: f64, t: f64, r: f64, b: f64, w: f64, h: f64, sides: bool) -> Vec<(Point, u8)> {
    let (pw, ph) = (w * PULL, h * PULL);
    let mut out = alloc::vec![((r, t + h), MOVE)];
    let mut corner = |out: &mut Vec<(Point, u8)>, by: [Point; 3]| out.extend(by.map(|p| (p, BEZIER)));
    corner(&mut out, [(r, t + h - ph), (r - w + pw, t), (r - w, t)]);
    if sides {
        out.push(((l + w, t), LINE));
    }
    corner(&mut out, [(l + w - pw, t), (l, t + h - ph), (l, t + h)]);
    if sides {
        out.push(((l, b - h), LINE));
    }
    corner(&mut out, [(l, b - h + ph), (l + w - pw, b), (l + w, b)]);
    if sides {
        out.push(((r - w, b), LINE));
    }
    corner(&mut out, [(r - w + pw, b), (r, b - h + ph), (r, b - h)]);
    out
}

// ---- the calls: lines ------------------------------------------------------------

unsafe fn points(p: *const (i32, i32), n: usize, m: &Map) -> Vec<Point> {
    (0..n).map(|i| {
        let p = unsafe { p.add(i).read_unaligned() };
        m.fine(p.0, p.1)
    }).collect()
}

/// Sets the current position, which a drawing call moves only when it
/// worked.
fn moved(dc: Handle, to: (i32, i32)) {
    with(|g| {
        if let Some(d) = g.dc_mut(dc) {
            d.now.at = to;
        }
    });
}

#[unsafe(no_mangle)]
pub extern "win64" fn LineTo(dc: Handle, x: i32, y: i32) -> i32 {
    if recording(dc, |path, now| path.line(here(now), now.map().fine(x, y))).is_some() {
        moved(dc, (x, y));
        return 1;
    }
    let done = drawing(dc, |g, t, now| {
        let path = [now.at, (x, y)];
        let p = unsafe { points(path.as_ptr(), 2, &now.map()) };
        lines(g, dc, t, &now, &[p], false);
    });
    if done.is_some() {
        moved(dc, (x, y));
    }
    done.is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn Polyline(dc: Handle, p: *const (i32, i32), n: i32) -> i32 {
    if p.is_null() || n < 2 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if recording(dc, |path, now| path.figure(&unsafe { points(p, n as usize, &now.map()) }, false)).is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let p = unsafe { points(p, n as usize, &now.map()) };
        lines(g, dc, t, &now, &[p], false);
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PolylineTo(dc: Handle, p: *const (i32, i32), n: u32) -> i32 {
    if p.is_null() || n == 0 {
        return 0;
    }
    let to_path = recording(dc, |path, now| unsafe {
        let mut from = here(now);
        for to in points(p, n as usize, &now.map()) {
            path.line(from, to);
            from = to;
        }
        p.add(n as usize - 1).read_unaligned()
    });
    if let Some(end) = to_path {
        moved(dc, end);
        return 1;
    }
    let done = drawing(dc, |g, t, now| unsafe {
        let m = now.map();
        let mut path = points(&now.at, 1, &m);
        path.extend(points(p, n as usize, &m));
        lines(g, dc, t, &now, &[path], false);
        p.add(n as usize - 1).read_unaligned()
    });
    if let Some(end) = done {
        moved(dc, end);
    }
    done.is_some() as i32
}

unsafe fn several(p: *const (i32, i32), counts: &[usize], m: &Map) -> Vec<Vec<Point>> {
    let mut at = 0;
    counts.iter().map(|&n| {
        let v = unsafe { points(p.add(at), n, m) };
        at += n;
        v
    }).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PolyPolyline(dc: Handle, p: *const (i32, i32), counts: *const u32, n: u32) -> i32 {
    if p.is_null() || counts.is_null() || n == 0 {
        return 0;
    }
    let counts: Vec<usize> = (0..n as usize).map(|i| unsafe { counts.add(i).read_unaligned() as usize }).collect();
    let to_path = recording(dc, |path, now| {
        for figure in unsafe { several(p, &counts, &now.map()) } {
            path.figure(&figure, false);
        }
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let p = unsafe { several(p, &counts, &now.map()) };
        lines(g, dc, t, &now, &p, false);
    }).is_some() as i32
}

/// Curves end to end: `path` begins with where the first starts.
fn curves(path: &[Point]) -> Vec<Point> {
    let mut out = alloc::vec![path[0]];
    let mut at = path[0];
    for c in path[1..].chunks_exact(3) {
        curve([at, c[0], c[1], c[2]], &mut out);
        at = c[2];
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PolyBezier(dc: Handle, p: *const (i32, i32), n: u32) -> i32 {
    if p.is_null() || n < 4 || n % 3 != 1 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let to_path = recording(dc, |path, now| {
        let p = unsafe { points(p, n as usize, &now.map()) };
        path.pieces(p.iter().enumerate().map(|(i, &at)| (at, if i == 0 { MOVE } else { BEZIER })), false);
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let p = unsafe { points(p, n as usize, &now.map()) };
        lines(g, dc, t, &now, &[curves(&p)], true);
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PolyBezierTo(dc: Handle, p: *const (i32, i32), n: u32) -> i32 {
    if p.is_null() || n < 3 || n % 3 != 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let to_path = recording(dc, |path, now| unsafe {
        let mut from = here(now);
        for c in points(p, n as usize, &now.map()).chunks_exact(3) {
            path.curve(from, [c[0], c[1], c[2]]);
            from = c[2];
        }
        p.add(n as usize - 1).read_unaligned()
    });
    if let Some(end) = to_path {
        moved(dc, end);
        return 1;
    }
    let done = drawing(dc, |g, t, now| unsafe {
        let m = now.map();
        let mut path = points(&now.at, 1, &m);
        path.extend(points(p, n as usize, &m));
        lines(g, dc, t, &now, &[curves(&path)], true);
        p.add(n as usize - 1).read_unaligned()
    });
    if let Some(end) = done {
        moved(dc, end);
    }
    done.is_some() as i32
}

// ---- the calls: shapes --------------------------------------------------------------

/// A shape's box in pixels, upright. In the compatible mode its right and
/// bottom edges are one less than the program said; in the advanced they
/// are where it said.
fn boxed(now: &State, r: Rect) -> Option<Rect> {
    let mut b = now.map().corners(&r).sorted();
    if now.graphics == 2 {
        b.right += 1;
        b.bottom += 1;
    }
    if b.empty() { None } else { Some(b) }
}

/// The corners, or an ellipse's points, of a box that a transform turns.
fn placed(now: &State, r: Rect, path: impl Fn(f64, f64, f64, f64) -> Vec<Point>) -> Vec<Point> {
    let m = now.map();
    if m.straight() {
        return match boxed(now, r) {
            Some(b) => path(b.left as f64, b.top as f64, b.right as f64 - 1.0, b.bottom as f64 - 1.0),
            None => Vec::new(),
        };
    }
    let r = r.sorted();
    path(r.left as f64, r.top as f64, r.right as f64, r.bottom as f64).into_iter().map(|p| m.at(p.0, p.1)).collect()
}

#[unsafe(no_mangle)]
pub extern "win64" fn Rectangle(dc: Handle, l: i32, top: i32, r: i32, b: i32) -> i32 {
    let r = Rect::new(l, top, r, b);
    let to_path = recording(dc, |path, now| {
        // The corners its pen would run through, from the top right.
        path.figure(&placed(now, r, |l, t, r, b| alloc::vec![(r, t), (l, t), (l, b), (r, b)]), true);
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        if !now.map().straight() {
            let p = placed(&now, r, |l, t, r, b| alloc::vec![(r, t), (l, t), (l, b), (r, b)]);
            shape(g, dc, t, &now, alloc::vec![p], false);
            return;
        }
        let Some(b) = boxed(&now, r) else { return };
        let Some((pen, w)) = pen_of(g, &now) else {
            filled(g, dc, t, &now, &Region::rect_or_none(Rect::new(b.left, b.top, b.right - 1, b.bottom - 1)));
            return;
        };
        if w == 1 && !dashes(&pen).is_empty() {
            let (l, t_, r, b_) = (b.left as f64, b.top as f64, b.right as f64 - 1.0, b.bottom as f64 - 1.0);
            filled(g, dc, t, &now, &Region::rect_or_none(Rect::new(b.left + 1, b.top + 1, b.right - 1, b.bottom - 1)));
            lines(g, dc, t, &now, &[alloc::vec![(r, t_), (l, t_), (l, b_), (r, b_), (r, t_)]], false);
            return;
        }
        // The pen's middle runs along the box's own edge pixels, square at
        // the corners; or its outside does, for one that stays inside.
        let half = if pen.style == PS_INSIDEFRAME { 0 } else { w / 2 };
        let far = if pen.style == PS_INSIDEFRAME { 0 } else { w - 1 - half };
        // Its box is the one the program said, in either mode.
        let b = if half + far == 0 && w > 1 && now.graphics == 2 { Rect::new(b.left, b.top, b.right - 1, b.bottom - 1) } else { b };
        let outer = Rect::new(b.left - half, b.top - half, b.right + far, b.bottom + far);
        let inner = Rect::new(outer.left + w, outer.top + w, outer.right - w, outer.bottom - w);
        let inside = Region::rect_or_none(inner);
        filled(g, dc, t, &now, &inside);
        ink(g, dc, t, &now, &pen, &Region::rect(outer).combined(&inside, RGN_DIFF), &Region::default());
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn Ellipse(dc: Handle, l: i32, top: i32, r: i32, b: i32) -> i32 {
    let r = Rect::new(l, top, r, b);
    let to_path = recording(dc, |path, now| {
        if let Some(curves) = edges(now, r) {
            let (l, t, r, b) = curves.sides;
            let (w, h) = ((r - l) / 2.0, (b - t) / 2.0);
            path.pieces(round_corners(l, t, r, b, w, h, false).into_iter().map(|(p, kind)| (curves.put(p), kind)), true);
        }
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        if pen_of(g, &now).is_none() && now.map().straight() {
            if let Some(b) = boxed(&now, r) {
                filled(g, dc, t, &now, &ellipse_inside(b));
            }
            return;
        }
        let p = placed(&now, r, ellipse);
        shape(g, dc, t, &now, alloc::vec![p], true);
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn RoundRect(dc: Handle, l: i32, top: i32, r: i32, b: i32, w: i32, h: i32) -> i32 {
    let r = Rect::new(l, top, r, b);
    let to_path = recording(dc, |path, now| {
        if let Some(curves) = edges(now, r) {
            let (l, t, r, b) = curves.sides;
            let m = now.map();
            let (w, h) = (w.saturating_abs() as f64 / 2.0, h.saturating_abs() as f64 / 2.0);
            let (w, h) = if m.straight() { (w * m.a.abs(), h * m.d.abs()) } else { (w, h) };
            let (w, h) = (w.min((r - l) / 2.0), h.min((b - t) / 2.0));
            path.pieces(round_corners(l, t, r, b, w, h, true).into_iter().map(|(p, kind)| (curves.put(p), kind)), true);
        }
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let m = now.map();
        let (w, h) = (w.saturating_abs() as f64, h.saturating_abs() as f64);
        let (w, h) = if m.straight() { (w * m.a.abs(), h * m.d.abs()) } else { (w, h) };
        if pen_of(g, &now).is_none() && m.straight() {
            if let Some(b) = boxed(&now, r) {
                filled(g, dc, t, &now, &round_inside(b, round(w), round(h)));
            }
            return;
        }
        // The corners are as much smaller than was said as the box is.
        let p = placed(&now, r, |l, t, r, b| rounded(l, t, r, b, w - 1.0, h - 1.0));
        shape(g, dc, t, &now, alloc::vec![p], true);
    }).is_some() as i32
}

/// The box an arc is part of and the two points its ends lie towards.
type ArcOf = (Rect, (i32, i32), (i32, i32));

/// An arc's points from its start to its end, the way the context draws
/// arcs, and the middle of its ellipse.
fn arc(now: &State, a: &ArcOf) -> (Vec<Point>, Point) {
    let e = placed(now, a.0, ellipse);
    if e.is_empty() {
        return (e, (0.0, 0.0));
    }
    let half = e.len() / 2;
    let middle = ((e[0].0 + e[half].0) / 2.0, (e[0].1 + e[half].1) / 2.0);
    let m = now.map();
    let at = |p: (i32, i32)| m.at(p.0 as f64, p.1 as f64);
    let (s, f) = (at(a.1), at(a.2));
    if now.arc == 2 {
        let mut p = between(&e, middle, f, s);
        p.reverse();
        (p, middle)
    } else {
        (between(&e, middle, s, f), middle)
    }
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "win64" fn Arc(dc: Handle, l: i32, top: i32, r: i32, b: i32, xs: i32, ys: i32, xe: i32, ye: i32) -> i32 {
    let whole = (Rect::new(l, top, r, b), (xs, ys), (xe, ye));
    if recording(dc, |path, now| path.figure(&arc(now, &whole).0, false)).is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let (p, _) = arc(&now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        lines(g, dc, t, &now, &[p], true);
    }).is_some() as i32
}

/// The same, joined to the current position, which moves to its end.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "win64" fn ArcTo(dc: Handle, l: i32, top: i32, r: i32, b: i32, xs: i32, ys: i32, xe: i32, ye: i32) -> i32 {
    let to_path = recording(dc, |path, now| {
        let (p, _) = arc(now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        let mut from = here(now);
        for &to in &p {
            path.line(from, to);
            from = to;
        }
        let end = p.last().and_then(|&e| now.map().inverse().map(|i| i.at(e.0, e.1)));
        end.map_or(now.at, |e| (round(e.0), round(e.1)))
    });
    if let Some(end) = to_path {
        moved(dc, end);
        return 1;
    }
    let end = drawing(dc, |g, t, now| {
        let (p, _) = arc(&now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        let m = now.map();
        let end = p.last().and_then(|&e| m.inverse().map(|i| i.at(e.0, e.1)));
        let mut path = unsafe { points(&now.at, 1, &m) };
        path.extend(p);
        lines(g, dc, t, &now, &[path], true);
        end.map_or(now.at, |e| (round(e.0), round(e.1)))
    });
    if let Some(end) = end {
        moved(dc, end);
    }
    end.is_some() as i32
}

/// An arc and the straight line between its ends.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "win64" fn Chord(dc: Handle, l: i32, top: i32, r: i32, b: i32, xs: i32, ys: i32, xe: i32, ye: i32) -> i32 {
    let whole = (Rect::new(l, top, r, b), (xs, ys), (xe, ye));
    if recording(dc, |path, now| path.figure(&arc(now, &whole).0, true)).is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let (p, _) = arc(&now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        shape(g, dc, t, &now, alloc::vec![p], true);
    }).is_some() as i32
}

/// An arc and the lines from its ends to the middle.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "win64" fn Pie(dc: Handle, l: i32, top: i32, r: i32, b: i32, xs: i32, ys: i32, xe: i32, ye: i32) -> i32 {
    let to_path = recording(dc, |path, now| {
        let (mut p, middle) = arc(now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        if !p.is_empty() {
            p.push(middle);
        }
        path.figure(&p, true);
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let (mut p, middle) = arc(&now, &(Rect::new(l, top, r, b), (xs, ys), (xe, ye)));
        if !p.is_empty() {
            p.push(middle);
        }
        shape(g, dc, t, &now, alloc::vec![p], true);
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn Polygon(dc: Handle, p: *const (i32, i32), n: i32) -> i32 {
    if p.is_null() || n < 2 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if recording(dc, |path, now| path.figure(&unsafe { points(p, n as usize, &now.map()) }, true)).is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let p = unsafe { points(p, n as usize, &now.map()) };
        shape(g, dc, t, &now, alloc::vec![p], false);
    }).is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PolyPolygon(dc: Handle, p: *const (i32, i32), counts: *const i32, n: i32) -> i32 {
    if p.is_null() || counts.is_null() || n < 1 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let counts: Vec<usize> = (0..n as usize).map(|i| unsafe { counts.add(i).read_unaligned() }.max(0) as usize).collect();
    let to_path = recording(dc, |path, now| {
        for figure in unsafe { several(p, &counts, &now.map()) } {
            path.figure(&figure, true);
        }
    });
    if to_path.is_some() {
        return 1;
    }
    drawing(dc, |g, t, now| {
        let p = unsafe { several(p, &counts, &now.map()) };
        shape(g, dc, t, &now, p, false);
    }).is_some() as i32
}

// ---- the calls: regions ----------------------------------------------------------------

/// A region a program made, where it falls on a context.
fn laid(g: &Gdi, h: Handle, now: &State) -> Option<Region> {
    let r = g.region(h)?;
    let m = now.map();
    if m.plain() {
        return Some(r.clone().moved(round(m.e), round(m.f)));
    }
    Some(r.rects.iter().fold(Region::default(), |all, r| all.combined(&m.region(r), RGN_OR)))
}

fn on_region(dc: Handle, region: Handle, f: impl FnOnce(&Gdi, &Target, &State, Region) -> bool) -> i32 {
    drawing(dc, |g, t, now| match laid(g, region, &now) {
        Some(r) => f(g, t, &now, r) as i32,
        None => {
            fail(ERROR_INVALID_HANDLE);
            0
        }
    }).unwrap_or(0)
}

/// Nothing to paint with is a failure for these calls, and for no other
/// shape's.
fn with_brush(g: &Gdi, dc: Handle, t: &Target, now: &State, brush: Handle, area: &Region) -> bool {
    match g.object(brush) {
        Some(Object::Brush(b)) if !matches!(**b, paint::Brush::None) => {}
        _ => return false,
    }
    let mut now = now.clone();
    now.brush = crate::object::number(brush);
    filled(g, dc, t, &now, area);
    true
}

#[unsafe(no_mangle)]
pub extern "win64" fn FillRgn(dc: Handle, region: Handle, brush: Handle) -> i32 {
    on_region(dc, region, |g, t, now, r| with_brush(g, dc, t, now, brush, &r))
}

#[unsafe(no_mangle)]
pub extern "win64" fn PaintRgn(dc: Handle, region: Handle) -> i32 {
    on_region(dc, region, |g, t, now, r| with_brush(g, dc, t, now, crate::object::handle(now.brush), &r))
}

#[unsafe(no_mangle)]
pub extern "win64" fn InvertRgn(dc: Handle, region: Handle) -> i32 {
    on_region(dc, region, |_, t, _, r| {
        compose(t, &r, 0x55, None, None);
        true
    })
}

/// A border inside a region, `w` wide at its sides and `h` high above and
/// below.
#[unsafe(no_mangle)]
pub extern "win64" fn FrameRgn(dc: Handle, region: Handle, brush: Handle, w: i32, h: i32) -> i32 {
    if w == 0 || h == 0 {
        return 0;
    }
    let (w, h) = (w.saturating_abs(), h.saturating_abs());
    on_region(dc, region, |g, t, now, r| {
        // What stays inside when it is moved every way, across and then
        // down: its corners too.
        let within = |r: Region, x: i32, y: i32| {
            r.combined(&r.clone().moved(x, y), RGN_AND).combined(&r.clone().moved(-x, -y), RGN_AND)
        };
        let inside = within(within(r.clone(), w, 0), 0, h);
        with_brush(g, dc, t, now, brush, &r.combined(&inside, RGN_DIFF))
    })
}

// ---- the calls: single pixels ------------------------------------------------------------

/// Sets one, and says what colour it came to be; none for one that is
/// clipped away.
fn dot(dc: Handle, x: i32, y: i32, c: u32) -> Option<u32> {
    drawing(dc, |g, t, now| {
        let (x, y) = now.map().point(x, y);
        if !t.clip.has(x, y) {
            return None;
        }
        let v = t.canvas.format.pixel(colour(g, dc, c));
        unsafe { t.canvas.store(x, y, &[v]) };
        Some(swapped(t.canvas.format.rgb(v)))
    })?
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetPixel(dc: Handle, x: i32, y: i32, c: u32) -> u32 {
    dot(dc, x, y, c).unwrap_or(u32::MAX)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetPixelV(dc: Handle, x: i32, y: i32, c: u32) -> i32 {
    dot(dc, x, y, c).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPixel(dc: Handle, x: i32, y: i32) -> u32 {
    crate::blit::pixel_at(dc, x, y).unwrap_or(u32::MAX)
}
