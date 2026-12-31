//! A font as GDI means one: a `LOGFONT` matched to a face of a file, and
//! that face at one size in whole pixels.
//!
//! Nothing here knows of handles, files or the kernel, so all of it is
//! built and run on the build machine too, against Windows' own GDI
//! (tools/gdicheck). The font files are read by DirectWrite's code
//! (userland/dwrite), which gdi32 takes in by path.
//!
//! The rules are Windows', learnt by asking it:
//!
//! - A height below zero is the size of the letters, the em, in pixels;
//!   one above zero is the whole cell, ascent and descent together; zero
//!   is twelve points.
//! - Ascent and descent are the font's Windows ones (OS/2's usWinAscent
//!   and usWinDescent) scaled and rounded each for itself - or, for a
//!   font that carries them worked out for each size (the VDMX table, as
//!   Arial and Segoe UI do), the ones it carries.
//! - A character's advance is a whole number of pixels: the one the font
//!   carries for the size (the hdmx table), else its width scaled and
//!   rounded. Windows gets its own by running the font's instructions for
//!   fitting letters to pixels. Those are not run here, so for a font
//!   without the table a letter can be a pixel wider or narrower than
//!   Windows makes it. What is measured is what is drawn all the same.
//! - A bold that the family has no file for is made by drawing each
//!   letter twice, a pixel apart, and is a pixel wider; an italic by
//!   leaning the shapes.
//!
//! Letters are drawn in grey, each pixel by how much of it the shape
//! covers. There is no ClearType here.

use crate::family::{self, describe, NORMAL, SLANT};
use crate::fontnames::STAND_INS;
use crate::names::pick;
use crate::one::Core;
use crate::raster::Ink;
use crate::sfnt::{analyze, directory, find, i16at, u16at, u32at, u8at, Read};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// To the nearest whole number, a half going up.
fn near(v: f64) -> i32 {
    let v = v + 0.5;
    let i = v as i64;
    (if (i as f64) > v { i - 1 } else { i }).clamp(-(1 << 30), 1 << 30) as i32
}

pub const ANSI_CHARSET: u8 = 0;
pub const DEFAULT_CHARSET: u8 = 1;
pub const SYMBOL_CHARSET: u8 = 2;
pub const OEM_CHARSET: u8 = 255;

/// The low two bits of a pitch-and-family byte.
const FIXED_PITCH: u8 = 1;
/// The family, in the high four.
pub const FF_ROMAN: u8 = 0x10;
pub const FF_SWISS: u8 = 0x20;
pub const FF_MODERN: u8 = 0x30;
pub const FF_SCRIPT: u8 = 0x40;
pub const FF_DECORATIVE: u8 = 0x50;

/// What a `LOGFONT` asks for, as far as it is answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Asked {
    pub height: i32,
    pub width: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
    pub struck: bool,
    pub charset: u8,
    pub pitch: u8,
    pub face: String,
}

// ---- the fonts there are ---------------------------------------------------

/// One font of the machine: a face of a file, or a named design of a
/// variable one, with what the mapper goes by.
#[derive(Clone, Debug)]
pub struct Listed {
    /// Which file, as the caller counts them.
    pub file: usize,
    pub info: family::Face,
    /// The family as programs with four fonts to a family know it, and
    /// its style there: "Segoe UI Semibold", "Italic".
    pub family: String,
    pub style: String,
    pub full: String,
    /// Every name the family and the font answer to, in lower case.
    families: Vec<String>,
    fulls: Vec<String>,
    pub weight: u16,
    pub italic: bool,
    pub fixed: bool,
    pub symbol: bool,
    /// The `head`, `hhea` and `OS/2` tables as they were read when the
    /// fonts were listed, for measuring the font without its file.
    pub small: (Vec<u8>, Vec<u8>, Vec<u8>),
}

impl Listed {
    /// `fixed` is the `post` table's word that every letter is one width,
    /// `symbol` that the font's characters are its own and not Unicode's.
    pub fn new(file: usize, info: family::Face, fixed: bool, symbol: bool) -> Option<Listed> {
        let lower = |n: &crate::names::Names| n.iter().map(|n| n.1.to_lowercase()).collect::<Vec<_>>();
        let family = String::from(pick(&info.gdi.0, "en-us")?);
        let style = String::from(pick(&info.gdi.1, "en-us").unwrap_or("Regular"));
        let full = String::from(pick(&info.full, "en-us").unwrap_or(&family));
        Some(Listed {
            file,
            families: lower(&info.gdi.0),
            fulls: lower(&info.full),
            family,
            style,
            full,
            // The design's own: a bold or a slant DirectWrite would make
            // up is not listed.
            weight: info.own.0,
            italic: info.style != NORMAL,
            fixed: fixed || info.panose[3] == 9,
            symbol: symbol || info.panose[0] == 5,
            small: Default::default(),
            info,
        })
    }

    /// The family byte of `TEXTMETRIC`, from the font's PANOSE numbers.
    pub fn kind(&self) -> u8 {
        let p = &self.info.panose;
        if self.symbol {
            0
        } else if self.fixed {
            FF_MODERN
        } else {
            match (p[0], p[1]) {
                (3, _) => FF_SCRIPT,
                (4, _) => FF_DECORATIVE,
                // Latin text: its serifs say which. Eleven to thirteen
                // are the kinds of none; fourteen and fifteen flare or
                // round and are taken with them.
                (2, 11..=15) => FF_SWISS,
                (2, 2..=10) => FF_ROMAN,
                _ => 0,
            }
        }
    }

    fn named(&self, name: &str) -> bool {
        self.families.iter().any(|f| f == name)
    }

    /// Whether a name, in lower case, is the family's or the font's own.
    pub fn answers(&self, name: &str) -> bool {
        self.named(name) || self.fulls.iter().any(|f| f == name)
    }
}

/// A collection file's faces share tables, but a broken one could list
/// the same face without end.
const FACES: u32 = 256;

/// The fonts of one file, from its small tables: `read` gives a stretch
/// of the file, and `file` is the caller's number for it. Nothing for a
/// file that is not a font.
pub fn faces(read: Read, size: usize, file: usize) -> Vec<Listed> {
    let mut out = Vec::new();
    let Some((_, n)) = analyze(read, size) else { return out };
    for index in 0..n.min(FACES) {
        let Some(tables) = directory(read, size, index) else { continue };
        let get = |tag: &[u8; 4], most: usize| {
            let t = find(&tables, tag)?;
            read(t.at, t.len.min(most))
        };
        let (Some(head), Some(hhea)) = (get(b"head", 54), get(b"hhea", 36)) else { continue };
        let os2 = get(b"OS/2", 96).unwrap_or_default();
        let fixed = get(b"post", 16).and_then(|p| u32at(&p, 12)).unwrap_or(0) != 0;
        let symbol = get(b"cmap", 4 + 8 * 32).is_some_and(|c| symbol_map(&c));
        for info in describe(read, size, index).unwrap_or_default() {
            if let Some(mut l) = Listed::new(file, info, fixed, symbol) {
                l.small = (head.clone(), hhea.clone(), os2.clone());
                out.push(l);
            }
        }
    }
    out
}

/// Whether a `cmap` table's only map for Windows is a symbol font's own.
fn symbol_map(cmap: &[u8]) -> bool {
    let mut found = (false, false);
    for i in 0..u16at(cmap, 2).unwrap_or(0) as usize {
        match (u16at(cmap, 4 + i * 8), u16at(cmap, 6 + i * 8)) {
            (Some(3), Some(0)) => found.0 = true,
            (Some(3), Some(1 | 10)) => found.1 = true,
            (None, _) => break,
            _ => {}
        }
    }
    found.0 && !found.1
}

/// Names Windows keeps in its registry to stand for others
/// (`FontSubstitutes`, as Windows 11 has them), and the names of the
/// fonts Windows draws from bitmaps of its own, which no file here holds.
const WINDOWS: &[(&str, &str)] = &[
    ("ms shell dlg", "Microsoft Sans Serif"),
    ("ms shell dlg 2", "Tahoma"),
    ("helv", "MS Sans Serif"),
    ("tms rmn", "MS Serif"),
    ("helvetica", "Arial"),
    ("times", "Times New Roman"),
    ("ms sans serif", "Arial"),
    ("ms serif", "Times New Roman"),
    ("courier", "Courier New"),
    ("system", "Segoe UI"),
    ("fixedsys", "Consolas"),
    ("terminal", "Consolas"),
];

/// The family that answers to a name: itself, or what stands for it,
/// or what stands for that. In lower case.
fn resolve(list: &[Listed], name: &str, depth: u32) -> Option<String> {
    if list.iter().any(|l| l.named(name)) {
        return Some(String::from(name));
    }
    if depth == 0 {
        return None;
    }
    let windows = WINDOWS.iter().filter(|s| s.0 == name).map(|s| s.1);
    let carried = STAND_INS.iter().filter(|s| s.0.eq_ignore_ascii_case(name)).map(|s| s.1);
    windows.chain(carried).find_map(|to| resolve(list, &to.to_lowercase(), depth - 1))
}

/// The font the mapper gives for a request, and what is made up on top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    pub font: usize,
    /// Drawn twice to stand for a bold there is no file of.
    pub bolder: bool,
    /// Leant to stand for an italic.
    pub slant: bool,
}

/// Windows' font mapper, in the cases that matter: the family by its
/// name; then by a name that stands for it; then by what kind of font
/// was asked for; then a default. Within the family, the nearest weight
/// and slope. `None` only when there are no fonts at all.
pub fn choose(list: &[Listed], a: &Asked) -> Option<Choice> {
    let name = a.face.trim().trim_start_matches('@').to_lowercase();
    let symbol = |key: &str| list.iter().any(|l| l.named(key) && l.symbol);
    let mut family = if name.is_empty() { None } else { resolve(list, &name, 4) };
    // One font by its whole name: "Arial Bold".
    let one = if family.is_none() && !name.is_empty() {
        list.iter().position(|l| l.fulls.iter().any(|f| *f == name))
    } else {
        None
    };
    // The character set comes before the name: Arial asked for with
    // symbols is Wingdings.
    if a.charset == SYMBOL_CHARSET && !family.as_deref().is_some_and(symbol) && one.is_none_or(|i| !list[i].symbol) {
        let found = ["wingdings", "symbol"].iter().find(|n| symbol(n)).map(|n| String::from(*n));
        let any = || list.iter().find(|l| l.symbol).and_then(|l| l.families.first().cloned());
        if let Some(f) = found.or_else(any) {
            return within(list, &f, a);
        }
    }
    if let Some(i) = one {
        return Some(made_up(list, i, a));
    }
    if family.is_none() {
        let fixed = a.pitch & 3 == FIXED_PITCH || a.pitch & 0xF0 == FF_MODERN;
        let like = if fixed {
            "courier new"
        } else if a.pitch & 0xF0 == FF_ROMAN {
            "times new roman"
        } else {
            "arial"
        };
        family = resolve(list, like, 4).or_else(|| {
            // None of the usual ones: any font of the kind, then any that
            // has letters, then any at all.
            let kind = |l: &&Listed| !l.symbol && l.fixed == fixed;
            let found = list.iter().find(kind).or(list.iter().find(|l| !l.symbol)).or(list.first());
            found.and_then(|l| l.families.first().cloned())
        });
    }
    within(list, &family?, a)
}

fn within(list: &[Listed], family: &str, a: &Asked) -> Option<Choice> {
    let wanted = if a.weight <= 0 { 400 } else { a.weight.min(1000) };
    let best = (0..list.len()).filter(|&i| list[i].named(family)).min_by_key(|&i| {
        let l = &list[i];
        // The design in the file before a design made of it; and of two
        // weights as far off, the lighter: 550 is regular.
        (l.italic != a.italic, (l.weight as i32 - wanted).abs(), l.weight, !l.info.at.is_empty())
    })?;
    Some(made_up(list, best, a))
}

/// What Windows makes up on top of the font it chose: a bold, where the
/// weight asked is two hundred or more above a font that is not bold
/// already, and a lean where an italic was asked of an upright font.
fn made_up(list: &[Listed], font: usize, a: &Asked) -> Choice {
    let l = &list[font];
    Choice { font, bolder: l.weight < 700 && a.weight - l.weight as i32 >= 200, slant: a.italic && !l.italic }
}

// ---- one font at one size ------------------------------------------------

/// `TEXTMETRIC`'s numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub height: i32,
    pub ascent: i32,
    pub descent: i32,
    pub internal: i32,
    pub external: i32,
    pub ave: i32,
    pub max: i32,
    pub weight: i32,
    pub italic: bool,
    pub underlined: bool,
    pub struck: bool,
    /// The family in the high four bits, and in the low ones that it is
    /// an outline, a TrueType one, and - the first bit - of letters that
    /// are not all one width.
    pub pitch: u8,
    pub charset: u8,
    pub first: u16,
    pub last: u16,
    pub default: u16,
    pub brk: u16,
}

/// A letter's pixels: how much of each is covered, row by row, and where
/// the rows lie from the letter's place on the baseline (`top` is above
/// it when below zero).
#[derive(Clone, Debug, Default)]
pub struct Picture {
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
    pub cover: Vec<u8>,
}

/// The font's numbers that are scaled, in its own units.
#[derive(Clone, Copy, Debug, Default)]
struct Design {
    units: f64,
    /// The Macintosh's ascent and descent, and its gap between lines.
    mac: (f64, f64, f64),
    average: f64,
    /// The box every glyph is in: left, bottom, right, top.
    bounds: [f64; 4],
}

/// The small tables a font's measurements at a size come from.
pub struct Tables<'a> {
    pub head: &'a [u8],
    pub hhea: &'a [u8],
    pub os2: &'a [u8],
    /// The heights the font carries for each size, where its design is
    /// the one in the file; empty otherwise.
    pub vdmx: &'a [u8],
}

/// A font measured at a size: what `TEXTMETRIC` says, and what the
/// letters are scaled by.
#[derive(Clone, Copy, Debug)]
pub struct Sized {
    /// The em in whole pixels, which letters are drawn at.
    pub ppem: i32,
    /// The em the heights were worked out at: not whole, for a height
    /// that was asked as a cell's.
    em: f64,
    /// How much wider than they are made the letters were asked to be.
    stretch: f64,
    pub tm: Metrics,
    design: Design,
}

pub struct Font<B> {
    pub core: Core<B>,
    pub family: String,
    pub style: String,
    pub full: String,
    pub bolder: bool,
    pub at: Sized,
    widths: BTreeMap<u16, i32>,
    pictures: BTreeMap<u16, Picture>,
}

/// The most pixels an em may be. Windows draws larger; a letter here
/// stops being drawn a little past this (raster.rs).
const LARGEST: i32 = 4000;
/// How many letters' pixels a font keeps before it starts again.
const KEPT: usize = 2048;

/// Measures the font the mapper chose at the size that was asked.
pub fn sized(t: &Tables, listed: &Listed, choice: Choice, a: &Asked) -> Sized {
    let (head, hhea, os2) = (t.head, t.hhea, t.os2);
    let n = |d: &[u8], at: usize| i16at(d, at).unwrap_or(0) as f64;
    let u = |d: &[u8], at: usize| u16at(d, at).unwrap_or(0) as f64;
    let units = u(head, 18).clamp(16.0, 16384.0);
    let mac = (n(hhea, 4), -n(hhea, 6), n(hhea, 8));
    // A font without Windows' heights is measured by the others.
    let win = if u(os2, 74) + u(os2, 76) > 0.0 { (u(os2, 74), u(os2, 76)) } else { (mac.0.max(1.0), mac.1.max(0.0)) };
    let design = Design {
        units,
        mac,
        average: if n(os2, 2) > 0.0 { n(os2, 2) } else { units / 2.0 },
        bounds: [n(head, 36), n(head, 38), n(head, 40), n(head, 42)],
    };
    let whole = win.0 + win.1;
    // A symbol font's heights are listed under another number.
    let set = if listed.symbol { 0 } else { 1 };
    let (ppem, em, ascent, descent) = if a.height > 0 {
        match cell_height(t.vdmx, set, a.height) {
            Some((ppem, up, down)) => (ppem, ppem as f64, up, down),
            None => {
                let em = (a.height as f64 * units / whole).min(LARGEST as f64);
                (near(em).max(1), em, near(win.0 * em / units), near(win.1 * em / units))
            }
        }
    } else {
        // Twelve points, on a screen of 96 to the inch.
        let ppem = if a.height == 0 { 16 } else { a.height.saturating_neg().min(LARGEST) };
        let s = ppem as f64 / units;
        let (up, down) = heights(t.vdmx, set, ppem).unwrap_or((near(win.0 * s), near(win.1 * s)));
        (ppem, ppem as f64, up, down)
    };
    let s = em / units;
    let natural = design.average * s;
    // A width asked for is the average letter's, and every letter is
    // stretched by as much as makes it so.
    let stretch = if a.width != 0 && natural > 0.0 {
        (a.width.unsigned_abs() as f64 / natural).clamp(1.0 / 64.0, 64.0)
    } else {
        1.0
    };
    let more = choice.bolder as i32;
    // The gap between lines is the Macintosh's line less what Windows'
    // heights already take of it.
    let gap = (mac.2 - (whole - (mac.0 + mac.1))).max(0.0);
    let (first, last) = (u16at(os2, 64).unwrap_or(0x20), u16at(os2, 66).unwrap_or(0xFFFF));
    // The character for one the font has not got sits two below the
    // first, and the one lines break at between them: so Windows answers
    // for every font asked.
    let low = if listed.symbol { 0x1E } else { first.saturating_sub(2).min(0xFD) };
    let covers = |bit: u32| u32at(os2, 78 + (bit as usize / 32) * 4).is_some_and(|v| v >> (bit % 32) & 1 != 0);
    let charset = if listed.symbol {
        SYMBOL_CHARSET
    } else if a.charset == OEM_CHARSET || script(a.charset).is_some_and(|s| covers(s.1)) {
        a.charset
    } else {
        ANSI_CHARSET
    };
    let tm = Metrics {
        height: ascent + descent,
        ascent,
        descent,
        internal: ascent + descent - ppem,
        external: near(gap * s),
        ave: (if stretch == 1.0 { near(natural) } else { a.width.abs() }).max(1) + more,
        max: near((design.bounds[2] - design.bounds[0]) * s * stretch).max(1) + more,
        weight: if choice.bolder { 700 } else { listed.weight as i32 },
        italic: listed.italic || choice.slant,
        underlined: a.underline,
        struck: a.struck,
        pitch: listed.kind() | 6 | !listed.fixed as u8,
        charset,
        first: if listed.symbol { 0 } else { first },
        last,
        default: low + 1,
        brk: low + 2,
    };
    Sized { ppem, em, stretch, tm, design }
}

impl<B: core::ops::Deref<Target = [u8]>> Font<B> {
    /// `core` is the face the mapper chose, leant already if the choice
    /// said so.
    pub fn new(core: Core<B>, listed: &Listed, choice: Choice, a: &Asked) -> Font<B> {
        let data: &[u8] = &core.data;
        let table = |t: &[u8; 4]| core.font.table(data, t).unwrap_or(&[]);
        let tables = Tables {
            head: table(b"head"),
            hhea: table(b"hhea"),
            os2: table(b"OS/2"),
            vdmx: if core.at.is_empty() { table(b"VDMX") } else { &[] },
        };
        let at = sized(&tables, listed, choice, a);
        Font {
            core,
            family: listed.family.clone(),
            style: listed.style.clone(),
            full: listed.full.clone(),
            bolder: choice.bolder,
            at,
            widths: BTreeMap::new(),
            pictures: BTreeMap::new(),
        }
    }

    /// Pixels to one of the font's units, up and down.
    pub fn scale(&self) -> f64 {
        self.at.em / self.at.design.units
    }

    /// Pixels to one of the font's units as its letters are drawn, across
    /// and up: the em in whole pixels, and the width that was asked.
    pub fn scales(&self) -> (f32, f32) {
        let s = self.at.ppem as f64 / self.at.design.units;
        ((s * self.at.stretch) as f32, s as f32)
    }

    /// A length of the font's, in pixels.
    pub fn pixels(&self, units: f64) -> i32 {
        near(units * self.scale())
    }

    pub fn across(&self, units: f64) -> i32 {
        near(units * self.scale() * self.at.stretch)
    }

    /// The glyph for a character; the font's mark for a character it has
    /// not got is glyph 0.
    pub fn glyph(&self, c: u32) -> u16 {
        self.core.glyph(c)
    }

    /// How far a glyph moves the pen on.
    pub fn advance(&mut self, glyph: u16) -> i32 {
        if let Some(&w) = self.widths.get(&glyph) {
            return w;
        }
        let carried = if self.at.stretch == 1.0 && self.at.ppem < 256 { self.core.device_width(glyph, self.at.ppem as u8) } else { None };
        let mut w = match carried {
            Some(w) => w as i32,
            None => near(self.core.width(glyph) as f64 * self.at.ppem as f64 / self.at.design.units * self.at.stretch),
        };
        // A mark that sits on the letter before it goes on taking no room.
        if self.bolder && w != 0 {
            w += 1;
        }
        self.widths.insert(glyph, w);
        w
    }

    /// The glyph's pixels as text is drawn with them: the rows that are
    /// within the font's ascent and descent. Nothing in them for a glyph
    /// with no shape.
    ///
    /// The heights are whole pixels and the shapes are not fitted to
    /// them, so the tail of a g can reach a part of a pixel under the
    /// descent it was rounded to. That row is the next line's, and is
    /// left to it: what is drawn stays in the cell that was measured.
    pub fn picture(&mut self, glyph: u16) -> &Picture {
        if !self.pictures.contains_key(&glyph) {
            if self.pictures.len() >= KEPT {
                self.pictures.clear();
            }
            let (across, up) = self.scales();
            let mut p = self.drawn(glyph, &[across, 0.0, 0.0, -up, 0.0, 0.0]);
            let (top, bottom) = (p.top.max(-self.at.tm.ascent), (p.top + p.h).min(self.at.tm.descent));
            if p.w > 0 && (top > p.top || bottom < p.top + p.h) {
                let rows = (top - p.top).max(0) as usize..(bottom - p.top).max(top - p.top).max(0) as usize;
                p.cover = p.cover[rows.start * p.w as usize..rows.end * p.w as usize].to_vec();
                (p.top, p.h) = (top, rows.len() as i32);
                if p.h == 0 {
                    p = Picture::default();
                }
            }
            self.pictures.insert(glyph, p);
        }
        &self.pictures[&glyph]
    }

    /// The glyph under a matrix that takes the font's units, y up, to
    /// pixels, y down.
    pub fn drawn(&self, glyph: u16, m: &[f32; 6]) -> Picture {
        let mut ink = Ink::default();
        ink.add(&self.core.path(glyph), m);
        let area = ink.pixels(0.0);
        let (w, h) = (area[2] - area[0], area[3] - area[1]);
        if w <= 0 || h <= 0 {
            return Picture::default();
        }
        let mut p = Picture { left: area[0], top: area[1], w, h, cover: ink.cover(area, 1) };
        if self.bolder {
            p = twice(&p);
        }
        p
    }

    /// Where an underline goes, and a line struck through: how far its
    /// top is below the baseline, and how thick it is.
    pub fn underline(&self) -> (i32, i32) {
        let m = &self.core.metrics;
        (-self.pixels(m.underline_position as f64), self.pixels(m.underline_thickness as f64).max(1))
    }

    pub fn strike(&self) -> (i32, i32) {
        let m = &self.core.metrics;
        (-self.pixels(m.strike_position as f64), self.pixels(m.strike_thickness as f64).max(1))
    }

    /// The box every glyph is in, in pixels: left, top, right, bottom,
    /// with up above zero as `OUTLINETEXTMETRIC` has it.
    pub fn bounds(&self) -> [i32; 4] {
        let b = &self.at.design.bounds;
        [self.across(b[0]), self.pixels(b[3]), self.across(b[2]), self.pixels(b[1])]
    }

    /// The Macintosh's ascent, descent (below zero) and line gap.
    pub fn mac(&self) -> [i32; 3] {
        let m = &self.at.design.mac;
        [self.pixels(m.0), -self.pixels(m.1), self.pixels(m.2)]
    }

    /// A table of the font's file, for `OUTLINETEXTMETRIC` and
    /// `GetFontData`.
    pub fn table(&self, tag: &[u8; 4]) -> &[u8] {
        self.core.font.table(&self.core.data, tag).unwrap_or(&[])
    }
}

/// A picture laid over itself one pixel to the right: the bold Windows
/// makes of a font that has none.
fn twice(p: &Picture) -> Picture {
    let (w, wide) = (p.w as usize, p.w as usize + 1);
    let mut cover = alloc::vec![0u8; wide * p.h as usize];
    for (from, to) in p.cover.chunks_exact(w).zip(cover.chunks_exact_mut(wide)) {
        for x in 0..wide {
            let a = if x < w { from[x] as u32 } else { 0 };
            let b = if x > 0 { from[x - 1] as u32 } else { 0 };
            // Either covering covers.
            to[x] = (255 - (255 - a) * (255 - b) / 255) as u8;
        }
    }
    Picture { w: p.w + 1, cover, ..p.clone() }
}

// ---- heights a font carries (VDMX) ---------------------------------------

/// The records of the group for square pixels and one character set:
/// each a size and the highest and lowest row its letters reach.
fn carried(vdmx: &[u8], set: u8) -> impl Iterator<Item = (i32, i32, i32)> + '_ {
    let ratios = u16at(vdmx, 4).unwrap_or(0) as usize;
    let group = (0..ratios).find_map(|i| {
        let e = 6 + i * 4;
        let (x, from, to) = (u8at(vdmx, e + 1)?, u8at(vdmx, e + 2)?, u8at(vdmx, e + 3)?);
        // One to one, or the group for every shape of pixel.
        let fits = (x == 1 && from <= 1 && to >= 1) || (x, from, to) == (0, 0, 0);
        (u8at(vdmx, e)? == set && fits).then(|| u16at(vdmx, 6 + ratios * 4 + i * 2)).flatten()
    });
    let at = group.map_or(vdmx.len(), |g| g as usize);
    let n = u16at(vdmx, at).unwrap_or(0) as usize;
    (0..n).map_while(move |i| {
        let e = at + 4 + i * 6;
        Some((u16at(vdmx, e)? as i32, i16at(vdmx, e + 2)? as i32, i16at(vdmx, e + 4)? as i32))
    })
}

/// Ascent and descent at a size, where the font says.
fn heights(vdmx: &[u8], set: u8, ppem: i32) -> Option<(i32, i32)> {
    carried(vdmx, set).find(|r| r.0 == ppem).map(|r| (r.1, -r.2)).filter(|r| r.0 + r.1 > 0)
}

/// The size whose cell is the tallest that fits in `height`, and of two
/// as tall the smaller.
fn cell_height(vdmx: &[u8], set: u8, height: i32) -> Option<(i32, i32, i32)> {
    let mut best: Option<(i32, i32, i32)> = None;
    for (ppem, up, down) in carried(vdmx, set) {
        let tall = up - down;
        if ppem > 0 && tall > 0 && tall <= height && best.is_none_or(|b| tall > b.1 + b.2 || (tall == b.1 + b.2 && ppem < b.0)) {
            best = Some((ppem, up, -down));
        }
    }
    best
}

// ---- character sets ---------------------------------------------------------

/// A character set Windows names in a `LOGFONT`: the bit for it among
/// OS/2's code pages, and what font dialogs call it.
pub fn script(charset: u8) -> Option<&'static (u8, u32, &'static str)> {
    SCRIPTS.iter().find(|s| s.0 == charset)
}

/// In the order Windows lists a font's scripts.
pub const SCRIPTS: &[(u8, u32, &str)] = &[
    (0, 0, "Western"),
    (177, 5, "Hebrew"),
    (178, 6, "Arabic"),
    (161, 3, "Greek"),
    (162, 4, "Turkish"),
    (186, 7, "Baltic"),
    (238, 1, "Central European"),
    (204, 2, "Cyrillic"),
    (163, 8, "Vietnamese"),
    (222, 16, "Thai"),
    (128, 17, "Japanese"),
    (134, 18, "CHINESE_GB2312"),
    (129, 19, "Hangul"),
    (136, 20, "CHINESE_BIG5"),
    (130, 21, "Hangul(Johab)"),
    (2, 31, "Symbol"),
];

/// The character sets a font says it covers, for listing it under each.
/// One that says nothing is listed as Western.
pub fn scripts(os2: &[u8], symbol: bool) -> Vec<&'static (u8, u32, &'static str)> {
    if symbol {
        return SCRIPTS.iter().filter(|s| s.0 == SYMBOL_CHARSET).collect();
    }
    let pages = [u32at(os2, 78).unwrap_or(0), u32at(os2, 82).unwrap_or(0)];
    let found: Vec<_> =
        SCRIPTS.iter().filter(|s| s.0 != SYMBOL_CHARSET && pages[(s.1 / 32) as usize] >> (s.1 % 32) & 1 != 0).collect();
    if found.is_empty() { SCRIPTS.iter().take(1).collect() } else { found }
}

/// Which simulations of DirectWrite's a choice needs of the font code:
/// the lean. The bold is made of the pixels, as Windows' GDI makes it.
pub fn simulations(c: Choice) -> u8 {
    if c.slant { SLANT } else { 0 }
}
