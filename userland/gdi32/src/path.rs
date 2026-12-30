//! Paths: what the drawing calls between `BeginPath` and `EndPath` would
//! have drawn, kept as figures, and then filled, drawn round, made the
//! clipping or a region.
//!
//! A path is points in pixels, each the start of a figure, the end of a
//! line or one of a curve's three, as `GetPath` gives them back in the
//! program's units. What goes into one for each call, and when a figure
//! begins, was asked of Windows 11. Two things differ from it. Arcs go in
//! as the straight pieces they are drawn with, where Windows keeps
//! curves. And `WidenPath` leaves the pen's pixels as rectangles, which
//! fill to what the pen would have drawn, where Windows leaves an outline
//! round them. Text puts nothing in a path here; with the font this
//! system draws with, it puts nothing in one on Windows either.

use crate::dc::{clipped, drawing, joined, Map, State, Target};
use crate::heap::round;
use crate::object::{fail, with, Gdi, Handle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::region::{Rect, Region, RGN_AND, RGN_COPY};
use crate::shape;
use alloc::vec::Vec;

pub const ERROR_CAN_NOT_COMPLETE: u32 = 1003;

pub const CLOSE: u8 = 1;
pub const LINE: u8 = 2;
pub const BEZIER: u8 = 4;
pub const MOVE: u8 = 6;

type Point = (f64, f64);

#[derive(Clone, Default)]
pub struct Path {
    /// Between `BeginPath` and `EndPath`: drawing calls add to it.
    pub open: bool,
    /// Ended, and there to be used - once.
    ready: bool,
    points: Vec<(Point, u8)>,
    /// The next line starts a figure, where the context's position is.
    fresh: bool,
}

impl Path {
    fn begun() -> Path {
        Path { open: true, ready: false, points: Vec::new(), fresh: true }
    }

    /// A line from the position, which is `from`, to `to`.
    pub fn line(&mut self, from: Point, to: Point) {
        self.start(from);
        self.points.push((to, LINE));
    }

    /// A curve from the position by two points to a third.
    pub fn curve(&mut self, from: Point, by: [Point; 3]) {
        self.start(from);
        self.points.extend(by.map(|p| (p, BEZIER)));
    }

    fn start(&mut self, from: Point) {
        if core::mem::take(&mut self.fresh) {
            self.points.push((from, MOVE));
        }
    }

    /// A figure of its own, of straight lines, that leaves the position
    /// alone: the next line starts another.
    pub fn figure(&mut self, points: &[Point], closed: bool) {
        self.pieces(points.iter().enumerate().map(|(i, &p)| (p, if i == 0 { MOVE } else { LINE })), closed);
    }

    /// The same of whatever pieces, the first a start.
    pub fn pieces(&mut self, pieces: impl IntoIterator<Item = (Point, u8)>, closed: bool) {
        let before = self.points.len();
        self.points.extend(pieces);
        if closed && self.points.len() > before {
            self.close();
        }
        self.fresh = true;
    }

    fn close(&mut self) {
        if let Some(last) = self.points.last_mut() {
            last.1 |= CLOSE;
        }
        self.fresh = true;
    }

    /// The figures as straight lines, and whether each was closed.
    fn figures(&self) -> Vec<(Vec<Point>, bool)> {
        let mut out: Vec<(Vec<Point>, bool)> = Vec::new();
        let mut i = 0;
        while i < self.points.len() {
            let (p, kind) = self.points[i];
            match kind & !CLOSE {
                MOVE => out.push((alloc::vec![p], false)),
                BEZIER if i + 2 < self.points.len() => {
                    if let Some((figure, _)) = out.last_mut() {
                        let from = *figure.last().unwrap_or(&p);
                        shape::curve([from, p, self.points[i + 1].0, self.points[i + 2].0], figure);
                    }
                    i += 2;
                }
                _ => {
                    if let Some((figure, _)) = out.last_mut() {
                        figure.push(p);
                    }
                }
            }
            if self.points[i].1 & CLOSE != 0 {
                if let Some(last) = out.last_mut() {
                    last.1 = true;
                }
            }
            i += 1;
        }
        out
    }

    fn curved(&self) -> bool {
        self.points.iter().any(|p| p.1 & !CLOSE == BEZIER)
    }

    /// What is inside it, every figure taken as closed.
    fn inside(&self, winding: bool, least: i32, most: i32) -> Region {
        let outlines: Vec<Vec<Point>> = self.figures().into_iter().map(|f| f.0).collect();
        Region::of_outlines_between(&outlines, winding, least, most)
    }

    /// Its figures as a pen follows them: a closed one back to its start.
    fn outlines(&self) -> Vec<Vec<Point>> {
        self.figures().into_iter().map(|(mut points, closed)| {
            if closed && points.len() > 1 {
                points.push(points[0]);
            }
            points
        }).collect()
    }
}

/// With a path open on a context, gives it to `f` with the context's
/// state; none when there is no such context or no path open on it.
pub fn recording<R>(dc: Handle, f: impl FnOnce(&mut Path, &State) -> R) -> Option<R> {
    with(|g| {
        let d = g.dc_mut(dc).filter(|d| d.now.path.open)?;
        let mut path = core::mem::take(&mut d.now.path);
        let r = f(&mut path, &d.now);
        d.now.path = path;
        Some(r)
    })
}

/// Changes a context's path, if `f` finds it as it should be.
fn changed(dc: Handle, f: impl FnOnce(&mut Path) -> Result<(), u32>) -> i32 {
    let done = with(|g| match g.dc_mut(dc) {
        Some(d) => f(&mut d.now.path),
        None => Err(ERROR_INVALID_HANDLE),
    });
    match done {
        Ok(()) => 1,
        Err(code) => {
            fail(code);
            0
        }
    }
}

/// A context's finished path, taken from it; the error when it has none.
fn taken(dc: Handle) -> Result<Path, u32> {
    with(|g| {
        let d = g.dc_mut(dc).ok_or(ERROR_INVALID_HANDLE)?;
        if !d.now.path.ready {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        Ok(core::mem::take(&mut d.now.path))
    })
}

/// Draws with a context's finished path, which is then gone.
fn used(dc: Handle, f: impl FnOnce(&mut Gdi, &Target, &State, &Path)) -> i32 {
    match taken(dc) {
        Ok(path) => {
            // A context nothing can draw on has still had its path used.
            let had = with(|g| g.dc(dc).is_some_and(|d| d.target(g).is_some()));
            if had {
                drawing(dc, |g, t, now| f(g, t, &now, &path));
            }
            1
        }
        Err(code) => {
            fail(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn BeginPath(dc: Handle) -> i32 {
    changed(dc, |p| {
        *p = Path::begun();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn EndPath(dc: Handle) -> i32 {
    changed(dc, |p| {
        if !p.open {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        (p.open, p.ready) = (false, true);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn AbortPath(dc: Handle) -> i32 {
    changed(dc, |p| {
        *p = Path::default();
        Ok(())
    })
}

/// Joins the figure being drawn to where it began. The position stays,
/// and the next line starts another figure there.
#[unsafe(no_mangle)]
pub extern "win64" fn CloseFigure(dc: Handle) -> i32 {
    changed(dc, |p| {
        if !p.open {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        if !p.fresh {
            p.close();
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn FillPath(dc: Handle) -> i32 {
    used(dc, |g, t, now, path| {
        let b = t.clip.bounds();
        shape::filled(g, dc, t, now, &path.inside(now.fill_mode == 2, b.top, b.bottom));
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn StrokePath(dc: Handle) -> i32 {
    used(dc, |g, t, now, path| shape::lines(g, dc, t, now, &path.outlines(), path.curved()))
}

#[unsafe(no_mangle)]
pub extern "win64" fn StrokeAndFillPath(dc: Handle) -> i32 {
    used(dc, |g, t, now, path| {
        let b = t.clip.bounds();
        shape::filled(g, dc, t, now, &path.inside(now.fill_mode == 2, b.top, b.bottom));
        shape::lines(g, dc, t, now, &path.outlines(), path.curved());
    })
}

/// The curves as the straight pieces they are drawn with.
#[unsafe(no_mangle)]
pub extern "win64" fn FlattenPath(dc: Handle) -> i32 {
    changed(dc, |p| {
        if !p.ready {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        let mut flat = Vec::new();
        for (points, closed) in p.figures() {
            let n = points.len();
            flat.extend(points.into_iter().enumerate().map(|(i, at)| {
                (at, if i == 0 { MOVE } else if closed && i == n - 1 { LINE | CLOSE } else { LINE })
            }));
        }
        p.points = flat;
        Ok(())
    })
}

/// The path becomes what the pen would draw along it: the pen's pixels,
/// in rectangles, each a closed figure.
#[unsafe(no_mangle)]
pub extern "win64" fn WidenPath(dc: Handle) -> i32 {
    let done = with(|g| {
        let d = g.dc(dc).ok_or(ERROR_INVALID_HANDLE)?;
        if !d.now.path.ready {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        let path = &d.now.path;
        let mut wide = Path { open: false, ready: true, points: Vec::new(), fresh: true };
        if let Some((pen, width)) = shape::pen_of(g, &d.now) {
            let everywhere = Rect::new(-(1 << 27), -(1 << 27), 1 << 27, 1 << 27);
            let (ink, _) = shape::stroked(&path.outlines(), &pen, width, &everywhere, path.curved());
            for r in &ink.rects {
                let (l, t, r, b) = (r.left as f64, r.top as f64, r.right as f64, r.bottom as f64);
                wide.figure(&[(l, t), (r, t), (r, b), (l, b)], true);
            }
        }
        Ok(wide)
    });
    match done {
        Ok(wide) => changed(dc, |p| {
            *p = wide;
            Ok(())
        }),
        Err(code) => {
            fail(code);
            0
        }
    }
}

/// The path's inside put together with the clipping, as `mode` says, and
/// the path gone. A mode there is not leaves both as they were.
#[unsafe(no_mangle)]
pub extern "win64" fn SelectClipPath(dc: Handle, mode: i32) -> i32 {
    let winding = match with(|g| g.dc(dc).map(|d| (d.now.path.ready, d.now.fill_mode == 2))) {
        None => {
            fail(ERROR_INVALID_HANDLE);
            return 0;
        }
        Some((false, _)) => {
            fail(ERROR_CAN_NOT_COMPLETE);
            return 0;
        }
        Some((true, winding)) => winding,
    };
    if !(RGN_AND..=RGN_COPY).contains(&mode) {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Ok(path) = taken(dc) else { return 0 };
    let inside = path.inside(winding, i32::MIN / 4, i32::MAX / 4);
    clipped(dc, |g, d, c| Some(Some(if mode == RGN_COPY { inside.clone() } else { joined(g, d, c, &inside, mode) })));
    1
}

/// A region of the path's inside, in pixels, and the path gone.
#[unsafe(no_mangle)]
pub extern "win64" fn PathToRegion(dc: Handle) -> Handle {
    let winding = with(|g| g.dc(dc).is_some_and(|d| d.now.fill_mode == 2));
    match taken(dc) {
        Ok(path) => crate::region::made(path.inside(winding, i32::MIN / 4, i32::MAX / 4)),
        Err(code) => {
            fail(code);
            core::ptr::null_mut()
        }
    }
}

/// The path's points in the program's units and what each is: how many,
/// which is all that is said when no room is given.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPath(dc: Handle, points: *mut (i32, i32), kinds: *mut u8, room: i32) -> i32 {
    let found = with(|g| {
        let d = g.dc(dc).ok_or(ERROR_INVALID_HANDLE)?;
        if !d.now.path.ready {
            return Err(ERROR_CAN_NOT_COMPLETE);
        }
        let back: Map = d.now.map().inverse().ok_or(ERROR_CAN_NOT_COMPLETE)?;
        Ok(d.now.path.points.iter().map(|&((x, y), kind)| {
            let p = back.at(x, y);
            ((round(p.0), round(p.1)), kind)
        }).collect::<Vec<_>>())
    });
    let all = match found {
        Ok(all) => all,
        Err(code) => {
            fail(code);
            return -1;
        }
    };
    if room == 0 {
        return all.len() as i32;
    }
    if (room as usize) < all.len() || room < 0 || points.is_null() || kinds.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return -1;
    }
    for (i, (at, kind)) in all.iter().enumerate() {
        unsafe {
            points.add(i).write_unaligned(*at);
            kinds.add(i).write(*kind);
        }
    }
    all.len() as i32
}

/// How far a mitred corner may reach past its lines' meeting, in widths
/// of the pen, before it is cut off. Kept, and given back; corners here
/// are the pen's own pixels.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetMiterLimit(dc: Handle, limit: f32, was: *mut f32) -> i32 {
    if limit < 1.0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    match with(|g| g.dc_mut(dc).map(|d| core::mem::replace(&mut d.now.miter, limit))) {
        Some(old) => {
            if !was.is_null() {
                unsafe { was.write_unaligned(old) };
            }
            1
        }
        None => {
            fail(ERROR_INVALID_HANDLE);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetMiterLimit(dc: Handle, limit: *mut f32) -> i32 {
    match with(|g| g.dc(dc).map(|d| d.now.miter)) {
        Some(now) if !limit.is_null() => {
            unsafe { limit.write_unaligned(now) };
            1
        }
        Some(_) => {
            fail(ERROR_INVALID_PARAMETER);
            0
        }
        None => {
            fail(ERROR_INVALID_HANDLE);
            0
        }
    }
}
