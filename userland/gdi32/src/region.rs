//! Regions: sets of pixels, kept as Windows keeps them - rectangles in
//! bands from the top down, each band's from left to right, no two that
//! touch where one would do. The same set is always the same list, so
//! comparing two is comparing lists.

use crate::heap::{ceil, floor, sqrt};
use crate::object::{fail, with, Handle, Object, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use alloc::vec::Vec;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }
    pub fn sorted(self) -> Rect {
        Rect::new(self.left.min(self.right), self.top.min(self.bottom),
                  self.left.max(self.right), self.top.max(self.bottom))
    }
    pub fn empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }
    pub fn and(&self, o: &Rect) -> Rect {
        Rect::new(self.left.max(o.left), self.top.max(o.top), self.right.min(o.right), self.bottom.min(o.bottom))
    }
    pub fn moved(&self, x: i32, y: i32) -> Rect {
        Rect::new(self.left.saturating_add(x), self.top.saturating_add(y),
                  self.right.saturating_add(x), self.bottom.saturating_add(y))
    }
}

pub const ERROR: i32 = 0;
pub const NULLREGION: i32 = 1;
pub const COMPLEXREGION: i32 = 3;

pub const RGN_AND: i32 = 1;
pub const RGN_OR: i32 = 2;
pub const RGN_XOR: i32 = 3;
pub const RGN_DIFF: i32 = 4;
pub const RGN_COPY: i32 = 5;

#[derive(Clone, Default, PartialEq)]
pub struct Region {
    pub rects: Vec<Rect>,
}

impl Region {
    pub fn rect(r: Rect) -> Region {
        let r = r.sorted();
        Region { rects: if r.empty() { Vec::new() } else { alloc::vec![r] } }
    }

    /// The same, for one whose sides crossing means there is nothing.
    pub fn rect_or_none(r: Rect) -> Region {
        if r.empty() { Region::default() } else { Region::rect(r) }
    }

    /// NULLREGION, SIMPLEREGION or COMPLEXREGION.
    pub fn kind(&self) -> i32 {
        match self.rects.len() {
            0 => NULLREGION,
            1 => 2,
            _ => COMPLEXREGION,
        }
    }

    pub fn bounds(&self) -> Rect {
        let (Some(first), Some(last)) = (self.rects.first(), self.rects.last()) else { return Rect::default() };
        let mut b = Rect::new(first.left, first.top, first.right, last.bottom);
        for r in &self.rects {
            b.left = b.left.min(r.left);
            b.right = b.right.max(r.right);
        }
        b
    }

    pub fn moved(mut self, x: i32, y: i32) -> Region {
        for r in &mut self.rects {
            *r = r.moved(x, y);
        }
        self
    }

    pub fn has(&self, x: i32, y: i32) -> bool {
        self.rects.iter().any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
    }

    /// Adds a band below what is there: joined to the last band if it is
    /// the same and touches it. `at` is where the last band starts.
    fn band(&mut self, at: &mut usize, top: i32, bottom: i32, spans: &[(i32, i32)]) {
        if spans.is_empty() {
            return;
        }
        let last = &mut self.rects[*at..];
        if last.len() == spans.len() && last[0].bottom == top
            && last.iter().zip(spans).all(|(r, s)| r.left == s.0 && r.right == s.1)
        {
            last.iter_mut().for_each(|r| r.bottom = bottom);
            return;
        }
        *at = self.rects.len();
        self.rects.extend(spans.iter().map(|s| Rect::new(s.0, top, s.1, bottom)));
    }

    /// The pixels `keep` says yes to, told whether each is in the one and
    /// in the other.
    pub fn combined(&self, other: &Region, mode: i32) -> Region {
        let keep = |a: bool, b: bool| match mode {
            RGN_AND => a && b,
            RGN_OR => a || b,
            RGN_XOR => a != b,
            RGN_DIFF => a && !b,
            _ => a,
        };
        // The common question - two rectangles, or one and a set it
        // covers - answered without walking anything.
        if mode == RGN_AND {
            for (a, b) in [(self, other), (other, self)] {
                if let [r] = a.rects[..] {
                    let bounds = b.bounds();
                    if r.and(&bounds) == bounds {
                        return b.clone();
                    }
                }
            }
            if let ([a], [b]) = (&self.rects[..], &other.rects[..]) {
                let r = a.and(b);
                return Region { rects: if r.empty() { Vec::new() } else { alloc::vec![r] } };
            }
        }
        let mut edges: Vec<i32> = Vec::with_capacity(2 * (self.rects.len() + other.rects.len()));
        for r in self.rects.iter().chain(&other.rects) {
            edges.push(r.top);
            edges.push(r.bottom);
        }
        edges.sort_unstable();
        edges.dedup();
        let mut out = Region::default();
        let mut at = 0;
        let mut spans: Vec<(i32, i32)> = Vec::new();
        let mut from = [0usize; 2];
        for pair in edges.windows(2) {
            let (top, bottom) = (pair[0], pair[1]);
            // Each one's rectangles across this band: a run of the list.
            let mut runs: [&[Rect]; 2] = [&[], &[]];
            for (k, r) in [self, other].into_iter().enumerate() {
                while from[k] < r.rects.len() && r.rects[from[k]].bottom <= top {
                    from[k] += 1;
                }
                let start = from[k];
                let mut end = start;
                while end < r.rects.len() && r.rects[end].top <= top {
                    end += 1;
                }
                runs[k] = &r.rects[start..end];
            }
            // Their edges in order, going in and out of each.
            spans.clear();
            let mut next = [0usize; 2];
            let edge = |k: usize, n: usize| runs[k].get(n / 2).map(|r| if n % 2 == 0 { r.left } else { r.right });
            let mut open = None;
            loop {
                let x = match (edge(0, next[0]), edge(1, next[1])) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => break,
                };
                for k in 0..2 {
                    while edge(k, next[k]) == Some(x) {
                        next[k] += 1;
                    }
                }
                match (keep(next[0] % 2 == 1, next[1] % 2 == 1), open) {
                    (true, None) => open = Some(x),
                    (false, Some(l)) => {
                        spans.push((l, x));
                        open = None;
                    }
                    _ => {}
                }
            }
            out.band(&mut at, top, bottom, &spans);
        }
        out
    }

    /// From rows of pixels in any order, overlapping or not: (y, left,
    /// right).
    pub fn of_spans(mut spans: Vec<(i32, i32, i32)>) -> Region {
        spans.retain(|s| s.1 < s.2);
        spans.sort_unstable();
        let mut out = Region::default();
        let mut at = 0;
        let mut row: Vec<(i32, i32)> = Vec::new();
        let mut i = 0;
        while i < spans.len() {
            let y = spans[i].0;
            row.clear();
            while i < spans.len() && spans[i].0 == y {
                let (_, l, r) = spans[i];
                match row.last_mut() {
                    Some(last) if l <= last.1 => last.1 = last.1.max(r),
                    _ => row.push((l, r)),
                }
                i += 1;
            }
            out.band(&mut at, y, y + 1, &row);
        }
        out
    }

    /// Any rectangles, overlapping or not.
    pub fn of_rects(rects: &[Rect]) -> Region {
        // Halves put together, so that a long list costs its length and
        // not its square.
        match rects {
            [] => Region::default(),
            [r] => if r.empty() { Region::default() } else { Region::rect(*r) },
            _ => {
                let (a, b) = rects.split_at(rects.len() / 2);
                Region::of_rects(a).combined(&Region::of_rects(b), RGN_OR)
            }
        }
    }

    /// The pixels inside outlines, each closed. A pixel is inside when its
    /// place is - on a left or top edge included, on a right or bottom one
    /// not. ALTERNATE counts edges crossed; WINDING counts turns.
    pub fn of_outlines(outlines: &[Vec<(f64, f64)>], winding: bool) -> Region {
        Region::of_outlines_between(outlines, winding, i32::MIN, i32::MAX)
    }

    /// The same, for the rows from `least` to `most` alone.
    pub fn of_outlines_between(outlines: &[Vec<(f64, f64)>], winding: bool, least: i32, most: i32) -> Region {
        let mut crossings: Vec<(i32, f64, i32)> = Vec::new();
        for points in outlines {
            for (i, &(x0, y0)) in points.iter().enumerate() {
                let (x1, y1) = points[(i + 1) % points.len()];
                if y0 == y1 {
                    continue;
                }
                let (top, bottom, turn) = if y0 < y1 { (y0, y1, 1) } else { (y1, y0, -1) };
                let slope = (x1 - x0) / (y1 - y0);
                for y in ceil(top).max(least)..ceil(bottom).min(most) {
                    crossings.push((y, x0 + (y as f64 - y0) * slope, turn));
                }
            }
        }
        crossings.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut spans = Vec::with_capacity(crossings.len() / 2);
        let mut i = 0;
        while i < crossings.len() {
            let y = crossings[i].0;
            let mut turns = 0;
            while i < crossings.len() && crossings[i].0 == y {
                turns += if winding { crossings[i].2 } else { 1 };
                let inside = if winding { turns != 0 } else { turns % 2 != 0 };
                if inside && i + 1 < crossings.len() && crossings[i + 1].0 == y {
                    spans.push((y, ceil(crossings[i].1), ceil(crossings[i + 1].1)));
                }
                i += 1;
            }
        }
        Region::of_spans(spans)
    }

    /// The path of a round pen along a line, for a pen wider than one
    /// pixel: added to `spans`.
    pub fn stroke(spans: &mut Vec<(i32, i32, i32)>, a: (i32, i32), b: (i32, i32), width: i32, seen: (i32, i32)) {
        let r = width as f64 / 2.0;
        // A pen three wide is a cross and not a square: its corners are
        // the nearest to its edge of any width's.
        let rr = if width == 3 { 1.9 } else { r * r };
        let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
        let long = dx * dx + dy * dy;
        // Two wide and other even widths lean up and left.
        let top = a.1.min(b.1) - ceil(r);
        let bottom = a.1.max(b.1) + ceil(r);
        for y in top.max(seen.0)..(bottom + 1).min(seen.1) {
            let (mut l, mut h) = (f64::MAX, f64::MIN);
            let mut take = |x0: f64, x1: f64| {
                l = l.min(x0);
                h = h.max(x1);
            };
            for p in [a, b] {
                let d = rr - (y - p.1) as f64 * (y - p.1) as f64;
                // On the pen's very edge it is there above and not below.
                if d > 0.0 || (d == 0.0 && y < p.1) {
                    take(p.0 as f64 - sqrt(d), p.0 as f64 + sqrt(d));
                }
            }
            if long > 0.0 {
                // The band between the two edges beside the line, cut to
                // its length.
                let n = r / sqrt(long);
                let corners = [
                    (a.0 as f64 + dy * n, a.1 as f64 - dx * n), (b.0 as f64 + dy * n, b.1 as f64 - dx * n),
                    (b.0 as f64 - dy * n, b.1 as f64 + dx * n), (a.0 as f64 - dy * n, a.1 as f64 + dx * n),
                ];
                for i in 0..4 {
                    let ((x0, y0), (x1, y1)) = (corners[i], corners[(i + 1) % 4]);
                    let v = y as f64;
                    if (y0 <= v) != (y1 <= v) {
                        let x = x0 + (v - y0) * (x1 - x0) / (y1 - y0);
                        take(x, x);
                    }
                }
            }
            if l <= h {
                // Strictly inside on the right; the left edge itself is in.
                let right = if h == floor(h) as f64 && h > a.0.max(b.0) as f64 { floor(h) } else { floor(h) + 1 };
                spans.push((y, ceil(l), right));
            }
        }
    }
}

// ---- the calls ----------------------------------------------------------

pub(crate) fn made(r: Region) -> Handle {
    with(|g| g.add(Object::Region(r)))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> Handle {
    made(Region::rect(Rect::new(l, t, r, b)))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateRectRgnIndirect(r: *const Rect) -> Handle {
    if r.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    made(Region::rect(unsafe { r.read_unaligned() }))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateEllipticRgn(l: i32, t: i32, r: i32, b: i32) -> Handle {
    let r = Rect::new(l, t, r, b).sorted();
    made(crate::shape::ellipse_inside(r))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateEllipticRgnIndirect(r: *const Rect) -> Handle {
    if r.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let r = unsafe { r.read_unaligned() };
    CreateEllipticRgn(r.left, r.top, r.right, r.bottom)
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> Handle {
    made(crate::shape::round_inside(Rect::new(l, t, r, b).sorted(), w, h))
}

unsafe fn outlines(points: *const (i32, i32), counts: &[i32]) -> Vec<Vec<(f64, f64)>> {
    let mut at = 0;
    counts.iter().map(|&n| {
        let n = n.max(0) as usize;
        let v = (0..n).map(|i| {
            let p = unsafe { points.add(at + i).read_unaligned() };
            (p.0 as f64, p.1 as f64)
        }).collect();
        at += n;
        v
    }).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePolygonRgn(points: *const (i32, i32), n: i32, mode: i32) -> Handle {
    if points.is_null() || n < 2 || !(1..=2).contains(&mode) {
        fail(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    made(Region::of_outlines(&unsafe { outlines(points, &[n]) }, mode == 2))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePolyPolygonRgn(points: *const (i32, i32), counts: *const i32, n: i32, mode: i32) -> Handle {
    if points.is_null() || counts.is_null() || n < 1 || !(1..=2).contains(&mode) {
        fail(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    let counts: Vec<i32> = (0..n as usize).map(|i| unsafe { counts.add(i).read_unaligned() }).collect();
    made(Region::of_outlines(&unsafe { outlines(points, &counts) }, mode == 2))
}

/// `into` becomes the one and the other put together. RGN_COPY takes the
/// first and does not look for a second.
#[unsafe(no_mangle)]
pub extern "win64" fn CombineRgn(into: Handle, a: Handle, b: Handle, mode: i32) -> i32 {
    if !(RGN_AND..=RGN_COPY).contains(&mode) {
        fail(ERROR_INVALID_PARAMETER);
        return ERROR;
    }
    let r = with(|g| {
        let first = g.region(a)?;
        let r = if mode == RGN_COPY { first.clone() } else { first.combined(g.region(b)?, mode) };
        let kind = r.kind();
        *g.region_mut(into)? = r;
        Some(kind)
    });
    r.unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        ERROR
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn OffsetRgn(h: Handle, x: i32, y: i32) -> i32 {
    with(|g| {
        let r = g.region_mut(h)?;
        *r = core::mem::take(r).moved(x, y);
        Some(r.kind())
    }).unwrap_or(ERROR)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetRectRgn(h: Handle, l: i32, t: i32, r: i32, b: i32) -> i32 {
    let set = with(|g| g.region_mut(h).map(|it| *it = Region::rect(Rect::new(l, t, r, b))));
    if set.is_none() {
        fail(ERROR_INVALID_HANDLE);
    }
    set.is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn EqualRgn(a: Handle, b: Handle) -> i32 {
    with(|g| Some(g.region(a)? == g.region(b)?)).unwrap_or(false) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRgnBox(h: Handle, into: *mut Rect) -> i32 {
    let Some((kind, b)) = with(|g| g.region(h).map(|r| (r.kind(), r.bounds()))) else {
        fail(ERROR_INVALID_HANDLE);
        return ERROR;
    };
    if into.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return ERROR;
    }
    unsafe { into.write_unaligned(b) };
    kind
}

#[unsafe(no_mangle)]
pub extern "win64" fn PtInRegion(h: Handle, x: i32, y: i32) -> i32 {
    match with(|g| g.region(h).map(|r| r.has(x, y))) {
        Some(v) => v as i32,
        None => {
            fail(ERROR_INVALID_HANDLE);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RectInRegion(h: Handle, r: *const Rect) -> i32 {
    if r.is_null() {
        return 0;
    }
    let r = unsafe { r.read_unaligned() }.sorted();
    match with(|g| g.region(h).map(|it| it.rects.iter().any(|x| !x.and(&r).empty()))) {
        Some(v) => v as i32,
        None => {
            fail(ERROR_INVALID_HANDLE);
            0
        }
    }
}

/// `RGNDATA`: a header of its size, RDH_RECTANGLES, how many, their
/// bytes and their bounds, and then the rectangles.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetRegionData(h: Handle, room: u32, into: *mut u8) -> u32 {
    with(|g| {
        let Some(r) = g.region(h) else {
            fail(ERROR_INVALID_HANDLE);
            return 0;
        };
        let bytes = r.rects.len() * 16;
        let need = 32 + bytes as u32;
        if into.is_null() {
            return need;
        }
        if room < need {
            return 0;
        }
        let b = r.bounds();
        let head = [32, 1, r.rects.len() as i32, bytes as i32, b.left, b.top, b.right, b.bottom];
        unsafe {
            (into as *mut [i32; 8]).write_unaligned(head);
            core::ptr::copy_nonoverlapping(r.rects.as_ptr() as *const u8, into.add(32), bytes);
        }
        need
    })
}

/// A region from the same, through a transform if one is given.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtCreateRegion(x: *const crate::dc::Xform, room: u32, data: *const u8) -> Handle {
    unsafe {
        if data.is_null() || room < 32 {
            fail(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        let head = (data as *const [i32; 8]).read_unaligned();
        let n = head[2].max(0) as usize;
        if head[0] != 32 || head[1] != 1 || (room as usize) < 32 + n * 16 {
            fail(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        let rects: Vec<Rect> = (0..n).map(|i| (data.add(32 + 16 * i) as *const Rect).read_unaligned()).collect();
        if x.is_null() {
            return made(Region::of_rects(&rects));
        }
        let m = crate::dc::Map::from(x.read_unaligned());
        let parts: Vec<Region> = rects.iter().map(|r| m.region(r)).collect();
        made(parts.iter().fold(Region::default(), |all, r| all.combined(r, RGN_OR)))
    }
}
