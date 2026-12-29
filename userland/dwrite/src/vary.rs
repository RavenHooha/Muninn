//! Variable fonts: one file that is a range of designs, along axes such
//! as weight and width.
//!
//! `avar` bends an axis, `gvar` moves a glyph's points, `HVAR` moves its
//! advance and `MVAR` the font-wide measurements. A place on the axes is
//! "normalised": 0 at the design in the file, 1 and -1 at the ends.

use crate::num::round;
use crate::outline::Point;
use crate::sfnt::{f2dot14, from, i16at, u16at, u32at, u8at, Axis, Font, Metrics, MOST_AXES};
use alloc::vec;
use alloc::vec::Vec;

/// User coordinates to normalised ones. Empty when that is the design in
/// the file, which then needs none of this.
pub fn normalise(font: &Font, data: &[u8], axes: &[Axis], at: &[f32]) -> Vec<f32> {
    let mut out: Vec<f32> = axes
        .iter()
        .zip(at)
        .map(|(a, &v)| {
            let v = v.clamp(a.min, a.max);
            if v < a.default {
                -(a.default - v) / (a.default - a.min)
            } else if v > a.default {
                (v - a.default) / (a.max - a.default)
            } else {
                0.0
            }
        })
        .collect();
    if let Some(avar) = font.table(data, b"avar") {
        bend(avar, &mut out);
    }
    // The format works in 1/16384ths, and rounding here is what makes
    // two askers of one design get one design.
    for v in &mut out {
        *v = round(*v * 16384.0) / 16384.0;
    }
    if out.iter().all(|&v| v == 0.0) { Vec::new() } else { out }
}

fn bend(avar: &[u8], at: &mut [f32]) -> Option<()> {
    let mut pos = 8;
    for v in at.iter_mut().take(u16at(avar, 6)? as usize) {
        let n = u16at(avar, pos)? as usize;
        pos += 2;
        let (mut before, mut done) = (None::<(f32, f32)>, false);
        for i in 0..n {
            let (from, to) = (f2dot14(avar, pos + i * 4)?, f2dot14(avar, pos + i * 4 + 2)?);
            if !done && *v <= from {
                *v = match before {
                    Some(b) if from > b.0 => b.1 + (to - b.1) * (*v - b.0) / (from - b.0),
                    _ => to,
                };
                done = true;
            }
            before = Some((from, to));
        }
        pos += n * 4;
    }
    Some(())
}

/// How much a region of the design space counts at `at`: 1 at its peak,
/// falling to 0 at its ends.
fn weight(at: f32, start: f32, peak: f32, end: f32) -> f32 {
    if peak == 0.0 || start > peak || peak > end || (start < 0.0 && end > 0.0) {
        1.0
    } else if at <= start || at >= end {
        if at == peak { 1.0 } else { 0.0 }
    } else if at < peak {
        (at - start) / (peak - start)
    } else if at > peak {
        (end - at) / (end - peak)
    } else {
        1.0
    }
}

/// How far each point of a glyph moves, and how far its origin does.
/// `ends` are the contours' ends, for a glyph of points: those the font
/// does not mention then follow their neighbours. Without them the points
/// are a composite's pieces.
pub fn glyph(
    font: &Font, data: &[u8], glyph: u16, at: &[f32], points: &[Point], ends: Option<&[usize]>,
) -> Option<(Vec<Point>, f32)> {
    let gvar = font.table(data, b"gvar")?;
    let axes = u16at(gvar, 4)? as usize;
    if axes != at.len() {
        return None;
    }
    let shared = from(gvar, u32at(gvar, 8)? as usize);
    let shared_n = u16at(gvar, 6)? as usize;
    let g = glyph as usize;
    if glyph >= u16at(gvar, 12)? {
        return None;
    }
    let (start, end) = if u16at(gvar, 14)? & 1 != 0 {
        (u32at(gvar, 20 + g * 4)? as usize, u32at(gvar, 24 + g * 4)? as usize)
    } else {
        (u16at(gvar, 20 + g * 2)? as usize * 2, u16at(gvar, 22 + g * 2)? as usize * 2)
    };
    let d = from(gvar, u32at(gvar, 16)? as usize).get(start..end)?;
    // Four more points stand for the glyph's origin and advances.
    let total = points.len() + 4;
    // Its data can be shared and packed, so a small file can ask for a
    // great deal of adding up. No real glyph comes near this.
    if total * (u16at(d, 0).unwrap_or(0) & 0xFFF) as usize > 1 << 23 {
        return None;
    }
    let mut sum = vec![(0.0f32, 0.0f32); total];
    if d.is_empty() {
        return Some((sum, 0.0));
    }
    let count = u16at(d, 0)?;
    let mut body = u16at(d, 2)? as usize;
    let common = if count & 0x8000 != 0 { Some(numbers(d, &mut body, total)?) } else { None };
    let mut head = 4;
    for _ in 0..count & 0xFFF {
        let (size, index) = (u16at(d, head)? as usize, u16at(d, head + 2)?);
        head += 4;
        let peak = if index & 0x8000 != 0 {
            let p = from(d, head);
            head += axes * 2;
            p
        } else {
            let i = (index & 0xFFF) as usize;
            if i >= shared_n {
                return None;
            }
            from(shared, i * axes * 2)
        };
        let span = if index & 0x4000 != 0 {
            let s = from(d, head);
            head += axes * 4;
            Some(s)
        } else {
            None
        };
        let mut scale = 1.0;
        for (a, &v) in at.iter().enumerate() {
            let p = f2dot14(peak, a * 2)?;
            let (s, e) = match span {
                Some(s) => (f2dot14(s, a * 2)?, f2dot14(s, (axes + a) * 2)?),
                None => (p.min(0.0), p.max(0.0)),
            };
            scale *= weight(v, s, p, e);
        }
        let mut pos = body;
        body += size;
        if scale == 0.0 {
            continue;
        }
        let own = if index & 0x2000 != 0 { Some(numbers(d, &mut pos, total)?) } else { None };
        let which = own.as_ref().or(common.as_ref())?;
        let n = if which.is_empty() { total } else { which.len() };
        let (xs, ys) = (deltas(d, &mut pos, n)?, deltas(d, &mut pos, n)?);
        if which.is_empty() {
            for (s, (x, y)) in sum.iter_mut().zip(xs.iter().zip(&ys)) {
                s.0 += *x as f32 * scale;
                s.1 += *y as f32 * scale;
            }
            continue;
        }
        let mut moved: Vec<Option<Point>> = vec![None; total];
        for (&i, (&x, &y)) in which.iter().zip(xs.iter().zip(&ys)) {
            if let Some(m) = moved.get_mut(i as usize) {
                *m = Some((x as f32, y as f32));
            }
        }
        if let Some(ends) = ends {
            follow(points, ends, &mut moved);
        }
        for (s, m) in sum.iter_mut().zip(&moved) {
            if let Some(m) = m {
                s.0 += m.0 * scale;
                s.1 += m.1 * scale;
            }
        }
    }
    let shift = sum[points.len()].0;
    sum.truncate(points.len());
    Some((sum, shift))
}

/// Packed point numbers; none at all means every point.
fn numbers(d: &[u8], pos: &mut usize, most: usize) -> Option<Vec<u16>> {
    let mut n = u8at(d, *pos)? as usize;
    *pos += 1;
    if n & 0x80 != 0 {
        n = (n & 0x7F) << 8 | u8at(d, *pos)? as usize;
        *pos += 1;
    }
    if n > most {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    let mut last = 0u16;
    while out.len() < n {
        let control = u8at(d, *pos)?;
        *pos += 1;
        for _ in 0..=(control & 0x7F) {
            let by = if control & 0x80 != 0 {
                *pos += 2;
                u16at(d, *pos - 2)?
            } else {
                *pos += 1;
                u8at(d, *pos - 1)? as u16
            };
            last = last.checked_add(by)?;
            if out.len() < n {
                out.push(last);
            }
        }
    }
    Some(out)
}

/// Packed deltas: runs of zeros, bytes or words.
fn deltas(d: &[u8], pos: &mut usize, n: usize) -> Option<Vec<i16>> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let control = u8at(d, *pos)?;
        *pos += 1;
        for _ in 0..=(control & 0x3F) {
            let v = if control & 0x80 != 0 {
                0
            } else if control & 0x40 != 0 {
                *pos += 2;
                i16at(d, *pos - 2)?
            } else {
                *pos += 1;
                u8at(d, *pos - 1)? as i8 as i16
            };
            if out.len() < n {
                out.push(v);
            }
        }
    }
    Some(out)
}

/// Points of a contour the font gave no movement take one from the
/// nearest on either side that it did.
fn follow(points: &[Point], ends: &[usize], moved: &mut [Option<Point>]) {
    let mut first = 0;
    for &end in ends {
        let known: Vec<usize> = (first..end).filter(|&i| moved[i].is_some()).collect();
        if !known.is_empty() {
            for (k, &a) in known.iter().enumerate() {
                let b = known[(k + 1) % known.len()];
                let (da, db) = (moved[a].unwrap_or_default(), moved[b].unwrap_or_default());
                let mut i = a;
                loop {
                    i = if i + 1 == end { first } else { i + 1 };
                    if i == b || i == a {
                        break;
                    }
                    let x = between(points[i].0, points[a].0, points[b].0, da.0, db.0);
                    let y = between(points[i].1, points[a].1, points[b].1, da.1, db.1);
                    moved[i] = Some((x, y));
                }
            }
        }
        first = end;
    }
}

fn between(v: f32, a: f32, b: f32, da: f32, db: f32) -> f32 {
    let (a, b, da, db) = if a <= b { (a, b, da, db) } else { (b, a, db, da) };
    if a == b {
        if da == db { da } else { 0.0 }
    } else if v <= a {
        da
    } else if v >= b {
        db
    } else {
        da + (db - da) * (v - a) / (b - a)
    }
}

// ---- measurements -----------------------------------------------------------

/// How much wider a glyph is at `at`, from `HVAR`, or from the point in
/// `gvar` that stands for its advance.
pub fn advance(font: &Font, data: &[u8], glyph: u16, at: &[f32]) -> f32 {
    let Some(hvar) = font.table(data, b"HVAR") else { return 0.0 };
    let read = || {
        let store = from(hvar, u32at(hvar, 4)? as usize);
        let map = u32at(hvar, 8)? as usize;
        let (outer, inner) = if map == 0 { (0, glyph as u32) } else { mapped(from(hvar, map), glyph)? };
        store_delta(store, outer, inner, at)
    };
    round(read().unwrap_or(0.0))
}

/// How a font-wide number changes, from `MVAR`: `hasc`, `xhgt` and so on.
pub fn metric(font: &Font, data: &[u8], tag: &[u8; 4], at: &[f32]) -> f32 {
    let Some(mvar) = font.table(data, b"MVAR") else { return 0.0 };
    let read = || {
        let (size, n) = (u16at(mvar, 6)? as usize, u16at(mvar, 8)? as usize);
        let store = from(mvar, u16at(mvar, 10)? as usize);
        for i in 0..n {
            let e = 12 + i * size;
            if mvar.get(e..e + 4)? == tag {
                return store_delta(store, u16at(mvar, e + 4)? as u32, u16at(mvar, e + 6)? as u32, at);
            }
        }
        None
    };
    round(read().unwrap_or(0.0))
}

/// A glyph's entry in a delta-set index map.
fn mapped(d: &[u8], glyph: u16) -> Option<(u32, u32)> {
    let (n, first) = if u8at(d, 0)? == 0 { (u16at(d, 2)? as u32, 4) } else { (u32at(d, 2)?, 6) };
    let format = u8at(d, 1)?;
    let size = (format >> 4 & 3) as usize + 1;
    let i = (glyph as u32).min(n.checked_sub(1)?) as usize;
    let mut v = 0u32;
    for &b in d.get(first + i * size..first + (i + 1) * size)? {
        v = v << 8 | b as u32;
    }
    let bits = (format & 15) as u32 + 1;
    Some((v >> bits, v & ((1 << bits) - 1)))
}

/// One number of an item variation store.
fn store_delta(store: &[u8], outer: u32, inner: u32, at: &[f32]) -> Option<f32> {
    if outer >= u16at(store, 6)? as u32 {
        return None;
    }
    let d = from(store, u32at(store, 8 + outer as usize * 4)? as usize);
    if inner >= u16at(d, 0)? as u32 {
        return None;
    }
    let words = u16at(d, 2)?;
    let (long, words) = (words & 0x8000 != 0, (words & 0x7FFF) as usize);
    let n = u16at(d, 4)? as usize;
    let (wide, narrow) = if long { (4, 2) } else { (2, 1) };
    let row = 6 + n * 2 + inner as usize * (words * wide + n.checked_sub(words)? * narrow);
    let regions = from(store, u32at(store, 2)? as usize);
    let axes = u16at(regions, 0)? as usize;
    if axes > MOST_AXES {
        return None;
    }
    let mut sum = 0.0;
    let mut pos = row;
    for i in 0..n {
        let (size, region) = (if i < words { wide } else { narrow }, u16at(d, 6 + i * 2)? as usize);
        let delta = match size {
            4 => u32at(d, pos)? as i32 as f32,
            2 => i16at(d, pos)? as f32,
            _ => u8at(d, pos)? as i8 as f32,
        };
        pos += size;
        if delta == 0.0 {
            continue;
        }
        let mut scale = 1.0;
        for a in 0..axes {
            let e = 4 + (region * axes + a) * 6;
            let (s, p, end) = (f2dot14(regions, e)?, f2dot14(regions, e + 2)?, f2dot14(regions, e + 4)?);
            scale *= weight(at.get(a).copied().unwrap_or(0.0), s, p, end);
        }
        sum += delta * scale;
    }
    Some(sum)
}

/// The font-wide metrics at a place on the axes.
pub fn metrics(font: &Font, data: &[u8], at: &[f32]) -> Metrics {
    let mut m = font.metrics;
    if at.is_empty() || font.table(data, b"MVAR").is_none() {
        return m;
    }
    let by = |tag: &[u8; 4]| metric(font, data, tag, at) as i32;
    let up = |v: &mut u16, d: i32| *v = (*v as i32 + d).clamp(0, u16::MAX as i32) as u16;
    let move_ = |v: &mut i16, d: i32| *v = (*v as i32 + d).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    if m.typographic {
        up(&mut m.ascent, by(b"hasc"));
        up(&mut m.descent, -by(b"hdsc"));
        move_(&mut m.line_gap, by(b"hlgp"));
    } else {
        up(&mut m.ascent, by(b"hcla"));
        up(&mut m.descent, by(b"hcld"));
    }
    up(&mut m.cap_height, by(b"cpht"));
    up(&mut m.x_height, by(b"xhgt"));
    move_(&mut m.underline_position, by(b"undo"));
    up(&mut m.underline_thickness, by(b"unds"));
    move_(&mut m.strike_position, by(b"stro"));
    up(&mut m.strike_thickness, by(b"strs"));
    m
}
