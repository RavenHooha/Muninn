//! One font as it is used: a face of a file, at a place on its axes,
//! perhaps made bold or slanted. The COM objects ask this.

use crate::family::{self, BOLD, SLANT};
use crate::names;
use crate::num::{ceil, floor, round};
use crate::outline::{self, Path};
use crate::sfnt::{self, u16at, Axis, Font, Metrics, Outlines};
use crate::{glyf, vary};
use alloc::vec::Vec;

/// How far a made-up slanted font leans, by measurement of DirectWrite's:
/// a little under nineteen degrees.
pub const LEAN: f32 = 87.0 / 256.0;

pub struct Core<B> {
    pub data: B,
    pub index: u32,
    pub font: Font,
    pub axes: Vec<Axis>,
    /// Where on the axes this is, in the font's units and normalised. The
    /// second is empty for the design in the file.
    pub user: Vec<f32>,
    pub at: Vec<f32>,
    pub metrics: Metrics,
    pub info: family::Face,
    pub colours: bool,
    pub simulations: u8,
}

/// A glyph's measurements, as DWRITE_GLYPH_METRICS has them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Glyph {
    pub left: i32,
    pub width: i32,
    pub right: i32,
    pub top: i32,
    pub height: i32,
    pub bottom: i32,
    pub origin: i32,
}

impl<B: core::ops::Deref<Target = [u8]>> Core<B> {
    /// `None` for a file that is not a font, or has no such face.
    /// `user` is a place on the axes, by tag; what it leaves out is where
    /// the font has it. `info` is what is known of the font already.
    pub fn new(
        data: B, index: u32, simulations: u8, user: &[(sfnt::Tag, f32)], info: Option<&family::Face>,
    ) -> Option<Core<B>> {
        let font = Font::parse(&data, index)?;
        let axes = sfnt::axes(font.table(&data, b"fvar").unwrap_or(&[]));
        let mut place: Vec<f32> = match info {
            Some(i) if i.at.len() == axes.len() => i.at.clone(),
            _ => axes.iter().map(|a| a.default).collect(),
        };
        for (a, v) in axes.iter().zip(&mut place) {
            if let Some(u) = user.iter().find(|u| u.0 == a.tag) {
                *v = u.1.clamp(a.min, a.max);
            }
        }
        let at = vary::normalise(&font, &data, &axes, &place);
        let info = match info {
            Some(i) if user.is_empty() => i.clone(),
            _ => describe(&data, index, &font, &axes, &place),
        };
        let colr = font.table(&data, b"COLR").unwrap_or(&[]);
        let cpal = font.table(&data, b"CPAL").unwrap_or(&[]);
        let colours = u16at(colr, 2).unwrap_or(0) > 0 && sfnt::palettes(cpal).0 > 0;
        let mut core = Core {
            metrics: vary::metrics(&font, &data, &at),
            data, index, font, axes, user: place, at, info, colours, simulations,
        };
        if simulations & SLANT != 0 {
            // The box every glyph is in leans with them.
            let lean = |x: i16, y: i16| floor(x as f32 + y as f32 * LEAN) as i16;
            let m = &mut core.metrics;
            m.subscript[0] = lean(m.subscript[0], m.subscript[1]);
            m.superscript[0] = lean(m.superscript[0], m.superscript[1]);
            let b = &mut m.bounds;
            (b[0], b[2]) = (lean(b[0], b[3]).min(lean(b[0], b[1])), lean(b[2], b[1]).max(lean(b[2], b[3])));
        }
        if core.info.simulations != simulations {
            family::simulate(&mut core.info, simulations);
        }
        Some(core)
    }

    fn thicker(&self) -> f32 {
        if self.simulations & BOLD != 0 { self.font.units as f32 / 50.0 } else { 0.0 }
    }

    /// The glyph's shape in design units, y up. A glyph the font does not
    /// have is drawn as glyph 0, the font's own mark for that.
    pub fn path(&self, glyph: u16) -> Path {
        let mut path = self.stem(self.known(glyph));
        if self.simulations & SLANT != 0 {
            path.map(|p| (p.0 + p.1 * LEAN, p.1));
        }
        path
    }

    /// The shape before it leans.
    fn stem(&self, glyph: u16) -> Path {
        let mut path = outline::glyph(&self.font, &self.data, glyph, &self.at);
        if self.simulations & BOLD != 0 {
            path.embolden(self.thicker());
        }
        path
    }

    fn known(&self, glyph: u16) -> u16 {
        if glyph < self.font.glyphs { glyph } else { 0 }
    }

    /// The box around a glyph's ink: left, bottom, right, top.
    fn ink(&self, glyph: u16) -> Option<[i32; 4]> {
        if self.simulations & SLANT != 0 {
            // The box leans, not what is in it: DirectWrite's bearings of
            // a slanted glyph are wider than its ink.
            let b = self.upright(glyph)?;
            let lean = |x: i32, y: i32| floor(x as f32 + y as f32 * LEAN) as i32;
            return Some([lean(b[0], b[1]), b[1], lean(b[2], b[3]), b[3]]);
        }
        self.upright(glyph)
    }

    fn upright(&self, glyph: u16) -> Option<[i32; 4]> {
        if self.simulations & BOLD == 0 && self.at.is_empty() && self.font.outlines == Outlines::TrueType {
            let b = glyf::extents(&self.font, &self.data, glyph)?;
            // Placed by the bearing in `hmtx`, as the outline is.
            let left = self.font.advance(&self.data, glyph).left as i32;
            return Some([left, b[1] as i32, left + b[2] as i32 - b[0] as i32, b[3] as i32]);
        }
        // Held where a hostile font cannot make the sums overflow.
        let b = self.stem(glyph).bounds()?.map(|v| v.clamp(-1e8, 1e8));
        if !self.at.is_empty() {
            return Some(b.map(|v| round(v) as i32));
        }
        // A curve's turning point is worked out and a hair off.
        const HAIR: f32 = 0.01;
        Some([floor(b[0] + HAIR) as i32, floor(b[1] + HAIR) as i32, ceil(b[2] - HAIR) as i32, ceil(b[3] - HAIR) as i32])
    }

    /// The glyph's advance width alone, for the callers that want nothing
    /// else and want it for every letter.
    pub fn width(&self, glyph: u16) -> i32 {
        self.bolder(glyph, self.plain_width(glyph))
    }

    /// The width with nothing added for a made-up bold.
    pub fn plain_width(&self, glyph: u16) -> i32 {
        let glyph = self.known(glyph);
        let w = self.font.advance(&self.data, glyph).width as i32;
        if self.at.is_empty() { w } else { (w + vary::advance(&self.font, &self.data, glyph, &self.at) as i32).max(0) }
    }

    /// A mark that sits on the letter before it goes on taking no room.
    fn bolder(&self, glyph: u16, width: i32) -> i32 {
        if self.simulations & BOLD != 0 && width != 0 && self.has_ink(self.known(glyph)) {
            width + round(self.thicker()) as i32
        } else {
            width
        }
    }

    /// The advance in pixels the font's maker found best at a size, from
    /// `hdmx`: what the font's instructions would come to.
    pub fn device_width(&self, glyph: u16, size: u8) -> Option<u8> {
        if !self.at.is_empty() {
            return None;
        }
        let d = self.font.table(&self.data, b"hdmx")?;
        let (n, long) = (u16at(d, 2)? as usize, sfnt::u32at(d, 4)? as usize);
        let glyph = self.known(glyph) as usize;
        if glyph + 2 >= long {
            return None;
        }
        let mut lines = d.get(8..)?.chunks_exact(long).take(n);
        lines.find(|l| l[0] == size).map(|l| l[2 + glyph])
    }

    fn has_ink(&self, glyph: u16) -> bool {
        match self.font.outlines {
            Outlines::TrueType => glyf::extents(&self.font, &self.data, glyph).is_some(),
            _ => !outline::glyph(&self.font, &self.data, glyph, &self.at).is_empty(),
        }
    }

    pub fn measure(&self, glyph: u16) -> Glyph {
        let glyph = self.known(glyph);
        let advance = self.font.advance(&self.data, glyph);
        let ink = self.ink(glyph);
        // In a variable font this is not always `width`: the advance is
        // here the piece's that the glyph takes its measurements from.
        let by = if self.at.is_empty() { glyph } else { glyf::measured_by(&self.font, &self.data, glyph) };
        let width = self.bolder(glyph, self.plain_width(by));
        let mut height = advance.height as i32;
        let mut origin = self.font.vertical_origin as i32;
        let b = ink.unwrap_or_default();
        let up = if ink.is_some() { round(self.thicker()) as i32 } else { 0 };
        if let Some(top) = self.font.top_bearing(&self.data, glyph) {
            origin = b[3] - up + top as i32;
        }
        (height, origin) = (height + up, origin + up);
        match ink {
            Some(b) => Glyph {
                left: b[0],
                width,
                right: width - b[2],
                top: origin - b[3],
                height,
                bottom: height - (origin - b[3]) - (b[3] - b[1]),
                origin,
            },
            // No ink: the bearings are the whole of the advance.
            None => Glyph {
                left: advance.left as i32,
                width,
                right: width - advance.left as i32,
                top: origin,
                height,
                bottom: height - origin,
                origin,
            },
        }
    }

    pub fn glyph(&self, c: u32) -> u16 {
        self.font.glyph(&self.data, c)
    }

    /// The names of one kind (a `name` table number) the font has.
    pub fn names(&self, id: u16) -> Option<names::Names> {
        names::names(self.font.table(&self.data, b"name")?, id)
    }

    /// What the `gasp` table asks for at a size: 1 fit to the grid, 2
    /// smooth, 4 and 8 the same two up and down as well as across.
    pub fn gasp(&self, ppem: f32) -> Option<u16> {
        let d = self.font.table(&self.data, b"gasp")?;
        for i in 0..u16at(d, 2)? as usize {
            if ppem <= u16at(d, 4 + i * 4)? as f32 {
                return u16at(d, 6 + i * 4);
            }
        }
        None
    }

    /// The advance adjustments of a pair, from the old `kern` table.
    pub fn kern(&self, left: u16, right: u16) -> i32 {
        self.pairs()
            .and_then(|d| {
                let wanted = (left as u32) << 16 | right as u32;
                let (mut low, mut high) = (0, (u16at(d, 6)? as usize).min(d.len() / 6));
                while low < high {
                    let mid = (low + high) / 2;
                    let e = 14 + mid * 6;
                    match sfnt::u32at(d, e)?.cmp(&wanted) {
                        core::cmp::Ordering::Less => low = mid + 1,
                        core::cmp::Ordering::Greater => high = mid,
                        core::cmp::Ordering::Equal => return sfnt::i16at(d, e + 4).map(i32::from),
                    }
                }
                None
            })
            .unwrap_or(0)
    }

    /// The `kern` table's first list of pairs for text across the page.
    pub fn pairs(&self) -> Option<&[u8]> {
        let d = self.font.table(&self.data, b"kern")?;
        if u16at(d, 0)? != 0 {
            return None; // the Macintosh's layout
        }
        let mut at = 4;
        for _ in 0..u16at(d, 2)?.min(64) {
            let t = d.get(at..)?;
            if u16at(t, 4)? & 0xFF07 == 1 {
                return Some(t);
            }
            at += (u16at(t, 2)? as usize).max(6);
        }
        None
    }
}

/// Names and design for a font no collection told of. A font off a web
/// page may have no names at all, and is a font all the same.
fn describe(data: &[u8], index: u32, font: &Font, axes: &[Axis], user: &[f32]) -> family::Face {
    let known = family::describe(&sfnt::reader(data), data.len(), index).unwrap_or_default();
    if let Some(f) = known.iter().find(|f| f.at == user) {
        return f.clone();
    }
    let table = |t: &sfnt::Tag| font.table(data, t).unwrap_or(&[]);
    let base = family::design(table(b"OS/2"), table(b"head"));
    let mut out = known.into_iter().next().unwrap_or_else(|| family::Face {
        index,
        ..family::Face::default()
    });
    (out.weight, out.stretch, out.style) = family::design_at(base, axes, user);
    out.face = family::english(family::plain_name(out.weight, out.stretch, out.style));
    out.at = user.to_vec();
    out.own = (out.weight, out.face.clone());
    out
}
