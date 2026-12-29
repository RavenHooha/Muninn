//! Font faces: what draws and measures text in one font.

use super::file::{self, Bytes};
use super::render::{matrix, mode_for};
use super::strings::Strings;
use super::{list, list_mut, refuse, set, E_INVALIDARG, E_NOTIMPL, FILE_FORMAT, TOO_SMALL};
use crate::family::{self, BOLD, SLANT};
use crate::names::Names;
use crate::num::{round, sqrt};
use crate::one::{Core, Glyph, LEAN};
use crate::outline::{Path, Segment};
use crate::raster::{apply, Matrix};
use crate::sfnt::{self, i16at, Outlines, Tag};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, ComObject, Interface, OutRef, Ref, Result, BOOL, PCWSTR};
use windows_numerics::Vector2;

pub type Shared = Arc<Core<Bytes>>;

#[implement(IDWriteFontFace5, Agile = false)]
pub struct Face {
    pub core: Shared,
    pub file: IDWriteFontFile,
}

/// The interfaces' tags are four letters, first letter lowest.
fn tag(t: u32) -> Tag {
    t.to_le_bytes()
}

fn untag(t: &Tag) -> DWRITE_FONT_AXIS_TAG {
    DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*t))
}

/// Reads a font from a file.
pub fn load(
    from: &IDWriteFontFile, index: u32, simulations: u8, user: &[(Tag, f32)], info: Option<&family::Face>,
) -> Result<Shared> {
    let bytes = Bytes(file::open(from)?);
    Core::new(bytes, index, simulations, user, info).map(Arc::new).ok_or(FILE_FORMAT.into())
}

/// This library's own face behind an interface. Text is drawn only from
/// faces this library made, as with Microsoft's.
pub fn own<'a>(f: &'a IDWriteFontFace) -> Result<&'a Face> {
    f.cast_object_ref::<Face>().map(|f| &**f).map_err(|_| E_INVALIDARG.into())
}

/// DWRITE_FONT_SIMULATIONS that exist.
pub fn simulations(flags: DWRITE_FONT_SIMULATIONS) -> Result<u8> {
    if flags.0 & !3 != 0 { refuse(E_INVALIDARG) } else { Ok(flags.0 as u8) }
}

pub fn font_metrics(m: &sfnt::Metrics) -> DWRITE_FONT_METRICS {
    DWRITE_FONT_METRICS {
        designUnitsPerEm: m.units,
        ascent: m.ascent,
        descent: m.descent,
        lineGap: m.line_gap,
        capHeight: m.cap_height,
        xHeight: m.x_height,
        underlinePosition: m.underline_position,
        underlineThickness: m.underline_thickness,
        strikethroughPosition: m.strike_position,
        strikethroughThickness: m.strike_thickness,
    }
}

pub fn font_metrics1(m: &sfnt::Metrics) -> DWRITE_FONT_METRICS1 {
    DWRITE_FONT_METRICS1 {
        Base: font_metrics(m),
        glyphBoxLeft: m.bounds[0],
        glyphBoxTop: m.bounds[1],
        glyphBoxRight: m.bounds[2],
        glyphBoxBottom: m.bounds[3],
        subscriptPositionX: m.subscript[0],
        subscriptPositionY: m.subscript[1],
        subscriptSizeX: m.subscript[2],
        subscriptSizeY: m.subscript[3],
        superscriptPositionX: m.superscript[0],
        superscriptPositionY: m.superscript[1],
        superscriptSizeX: m.superscript[2],
        superscriptSizeY: m.superscript[3],
        hasTypographicMetrics: m.typographic.into(),
    }
}

fn glyph_metrics(g: Glyph) -> DWRITE_GLYPH_METRICS {
    DWRITE_GLYPH_METRICS {
        leftSideBearing: g.left,
        advanceWidth: g.width as u32,
        rightSideBearing: g.right,
        topSideBearing: g.top,
        advanceHeight: g.height.max(0) as u32,
        bottomSideBearing: g.bottom,
        verticalOriginY: g.origin,
    }
}

/// GDI measures text in whole pixels. This takes a design measurement to
/// the nearest pixel at a size and back.
struct Pixels {
    to: f32,
    /// Pixels to the em, when that is a whole number.
    size: Option<u8>,
}

impl Pixels {
    fn new(core: &Core<Bytes>, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX) -> Result<Pixels> {
        let m = matrix(transform);
        // GDI knows only the size a transform makes the text's height.
        let to = em * per_dip * sqrt(m[2] * m[2] + m[3] * m[3]) / core.font.units as f32;
        let em = to * core.font.units as f32;
        let whole = round(em);
        let size = ((em - whole).abs() < 0.01 && (1.0..=255.0).contains(&whole)).then_some(whole as u8);
        if to > 0.0 && to.is_finite() { Ok(Pixels { to, size }) } else { refuse(E_INVALIDARG) }
    }

    fn fit(&self, v: i32) -> i32 {
        self.back(round(v as f32 * self.to))
    }

    fn back(&self, pixels: f32) -> i32 {
        round(pixels / self.to) as i32
    }

    /// A glyph's advance as GDI has it: in whole pixels, those the font's
    /// `hdmx` table gives for the size if it does, and one more for a
    /// made-up bold.
    fn width(&self, core: &Core<Bytes>, glyph: u16) -> i32 {
        // GDI never drew CFF, and DirectWrite leaves its widths alone.
        if core.font.outlines == Outlines::Cff {
            return core.width(glyph);
        }
        let pixels = match self.size.and_then(|s| core.device_width(glyph, s)) {
            Some(p) => p as f32,
            None => round(core.plain_width(glyph) as f32 * self.to),
        };
        self.back(if core.simulations & BOLD != 0 && pixels != 0.0 { pixels + 1.0 } else { pixels })
    }
}

pub fn fits(core: &Core<Bytes>, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX) -> Result<sfnt::Metrics> {
    let p = Pixels::new(core, em, per_dip, transform)?;
    let mut m = core.metrics;
    for v in [&mut m.ascent, &mut m.descent, &mut m.cap_height, &mut m.x_height,
        &mut m.underline_thickness, &mut m.strike_thickness]
    {
        *v = p.fit(*v as i32).clamp(0, u16::MAX as i32) as u16;
    }
    for v in [&mut m.line_gap, &mut m.underline_position, &mut m.strike_position] {
        *v = p.fit(*v as i32) as i16;
    }
    Ok(m)
}

/// Copies the ranges of characters a font has, or says how many there
/// are.
pub fn ranges(core: &Core<Bytes>, room: u32, into: *mut DWRITE_UNICODE_RANGE, n: *mut u32) -> Result<()> {
    let all = core.font.ranges(&core.data);
    set(n, all.len() as u32);
    if (room as usize) < all.len() {
        return refuse(TOO_SMALL);
    }
    for (to, r) in list_mut(into, room)?.iter_mut().zip(&all) {
        *to = DWRITE_UNICODE_RANGE { first: r.0, last: r.1 };
    }
    Ok(())
}

pub fn panose(p: &[u8; 10], to: *mut DWRITE_PANOSE) {
    set(to, DWRITE_PANOSE { values: *p });
}

/// The strings DirectWrite calls "informational", which are most of the
/// `name` table by other numbers.
pub fn informational(core: &Core<Bytes>, id: DWRITE_INFORMATIONAL_STRING_ID) -> Option<Names> {
    let info = &core.info;
    let kept = |n: &Names| if n.is_empty() { None } else { Some(n.clone()) };
    let varies = !info.at.is_empty();
    let id = match id.0 {
        1 => 0,
        2 => 5,
        3 => 7,
        4 => 8,
        5 => 9,
        6 => 12,
        7 => 10,
        8 => 11,
        9 => 13,
        10 => 14,
        11 => return kept(&info.gdi.0),
        12 => return kept(&info.gdi.1),
        13 => 16,
        // A design of a variable font is named in parts, and these are
        // put together from them.
        14 if varies => return kept(&info.own.1),
        14 => 17,
        15 => 19,
        16 => return kept(&info.full),
        17 => return kept(&info.postscript),
        18 => 20,
        19 if varies => return kept(&info.family),
        19 => 21,
        20 => return scripts(core, b"dlng"),
        21 => return scripts(core, b"slng"),
        _ => return None,
    };
    core.names(id)
}

/// The languages a font says it is designed for or supports, from `meta`.
fn scripts(core: &Core<Bytes>, which: &Tag) -> Option<Names> {
    let d = core.font.table(&core.data, b"meta")?;
    let n = sfnt::u32at(d, 12)?.min(64) as usize;
    let e = (0..n).map(|i| 16 + i * 12).find(|&e| d.get(e..e + 4) == Some(&which[..]))?;
    let (at, len) = (sfnt::u32at(d, e + 4)? as usize, sfnt::u32at(d, e + 8)? as usize);
    let text = d.get(at..at.checked_add(len)?)?;
    // A list with commas; each is a string of its own, in no language.
    let text = String::from_utf8_lossy(text);
    let all: Names = text
        .split(',')
        .map(|s| (String::new(), String::from(s.trim())))
        .filter(|s| !s.1.is_empty())
        .collect();
    if all.is_empty() { None } else { Some(all) }
}

pub fn give_strings(names: Option<Names>, to: OutRef<IDWriteLocalizedStrings>, exists: *mut BOOL) -> Result<()> {
    set(exists, names.is_some().into());
    to.write(names.map(Strings::interface))
}

/// Where each glyph of a run goes, and its shape's way there: design
/// units with y up to dips with y down.
pub fn place(
    core: &Core<Bytes>, run: &Run, mut with: impl FnMut(u16, &Matrix),
) {
    let scale = run.em / core.font.units as f32;
    let mut x = 0.0;
    for (i, &g) in run.glyphs.iter().enumerate() {
        // Leftward text needs a glyph's own width as well as its advance.
        let ask = run.sideways || run.leftward || run.advances.is_empty();
        let measured = if ask { Some(core.measure(g)) } else { None };
        let advance = match (run.advances.get(i), &measured) {
            (Some(a), _) => *a,
            (None, Some(m)) => (if run.sideways { m.height } else { m.width }) as f32 * scale,
            _ => 0.0,
        };
        let offset = run.offsets.get(i).copied().unwrap_or_default();
        // Written leftward, a glyph's right side is at the pen: the pen
        // then moves by the advance, but it is the glyph's own width that
        // says where its left side is.
        let dx = match &measured {
            Some(m) if run.leftward => {
                x - (if run.sideways { m.height } else { m.width }) as f32 * scale - offset.advanceOffset
            }
            _ => x + offset.advanceOffset,
        };
        let dy = -offset.ascenderOffset;
        let m = match (&measured, run.sideways) {
            // Turned a quarter to the left, hung from the glyph's
            // vertical origin.
            (Some(m), true) => {
                let (x, half) = (dx + m.origin as f32 * scale, m.width as f32 * scale / 2.0);
                if core.simulations & SLANT != 0 {
                    // It leans on the page, and not along itself as its
                    // shape already does: that is undone here.
                    let (s, l) = (scale, LEAN);
                    [s * l, -s, -s * (1.0 + l * l), s * l, x - l * half, dy + half]
                } else {
                    [0.0, -scale, -scale, 0.0, x, dy + half]
                }
            }
            _ => [scale, 0.0, 0.0, -scale, dx, dy],
        };
        with(g, &m);
        x += if run.leftward { -advance } else { advance };
    }
}

/// A DWRITE_GLYPH_RUN with its pointers followed.
pub struct Run<'a> {
    pub em: f32,
    pub glyphs: &'a [u16],
    pub advances: &'a [f32],
    pub offsets: &'a [DWRITE_GLYPH_OFFSET],
    pub sideways: bool,
    pub leftward: bool,
}

impl<'a> Run<'a> {
    pub fn new(
        em: f32, n: u32, glyphs: *const u16, advances: *const f32, offsets: *const DWRITE_GLYPH_OFFSET,
        sideways: bool, leftward: bool,
    ) -> Result<Run<'a>> {
        if !(em >= 0.0 && em.is_finite()) {
            return refuse(E_INVALIDARG);
        }
        Ok(Run {
            em,
            glyphs: list(glyphs, n)?,
            advances: if advances.is_null() { &[] } else { list(advances, n)? },
            offsets: if offsets.is_null() { &[] } else { list(offsets, n)? },
            sideways,
            leftward,
        })
    }

    pub fn of(run: &'a DWRITE_GLYPH_RUN) -> Result<Run<'a>> {
        Run::new(
            run.fontEmSize, run.glyphCount, run.glyphIndices, run.glyphAdvances, run.glyphOffsets,
            run.isSideways.as_bool(), run.bidiLevel & 1 != 0,
        )
    }
}

/// Sends a shape to a sink one line and one curve at a time, as
/// DirectWrite does. The line that closes a figure is the sink's to draw.
fn send(path: &Path, m: &Matrix, to: &ID2D1SimplifiedGeometrySink) {
    let v = |p| {
        let (x, y) = apply(m, p);
        Vector2 { X: x, Y: y }
    };
    for c in &path.contours {
        unsafe {
            to.BeginFigure(v(c.start), D2D1_FIGURE_BEGIN_FILLED);
            for (i, s) in c.segments.iter().enumerate() {
                match *s {
                    Segment::Line(p) if i + 1 == c.segments.len() && p == c.start => {}
                    Segment::Line(p) => to.AddLines(&[v(p)]),
                    Segment::Curve(a, b, p) => {
                        to.AddBeziers(&[D2D1_BEZIER_SEGMENT { point1: v(a), point2: v(b), point3: v(p) }])
                    }
                }
            }
            to.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
    }
}

impl Face {
    pub fn new(core: Shared, file: IDWriteFontFile) -> ComObject<Face> {
        ComObject::new(Face { core, file })
    }

    /// Glyph measurements for a caller's list, each passed through `f`.
    fn measure(
        &self, glyphs: *const u16, n: u32, to: *mut DWRITE_GLYPH_METRICS, f: impl Fn(u16, Glyph) -> Glyph,
    ) -> Result<()> {
        for (&g, to) in list(glyphs, n)?.iter().zip(list_mut(to, n)?) {
            *to = glyph_metrics(f(g, self.core.measure(g)));
        }
        Ok(())
    }

    fn formats(&self) -> DWRITE_GLYPH_IMAGE_FORMATS {
        let outlines = match self.core.font.outlines {
            Outlines::TrueType => DWRITE_GLYPH_IMAGE_FORMATS_TRUETYPE,
            Outlines::Cff => DWRITE_GLYPH_IMAGE_FORMATS_CFF,
            Outlines::None => DWRITE_GLYPH_IMAGE_FORMATS_NONE,
        };
        if self.core.colours { outlines | DWRITE_GLYPH_IMAGE_FORMATS_COLR } else { outlines }
    }
}

/// One axis as a caller sees it.
struct Along {
    tag: DWRITE_FONT_AXIS_TAG,
    value: f32,
    low: f32,
    high: f32,
    /// The font's own, if it varies along this one.
    axis: Option<sfnt::Axis>,
}

/// The font's axes: those its `STAT` table lists, any others it varies
/// along, and what is left of the standard four, which every font is
/// somewhere on whether or not it varies.
fn spread(core: &Core<Bytes>) -> Vec<Along> {
    let i = &core.info;
    let standard = [
        (*b"wght", i.own.0 as f32),
        (*b"wdth", family::percent_of(i.stretch)),
        // What was made up of the font is not a place on its axes.
        (*b"ital", if i.style == family::ITALIC { 1.0 } else { 0.0 }),
        (*b"slnt", i.slope),
    ];
    let mut out: Vec<Along> = Vec::new();
    let stat = core.font.table(&core.data, b"STAT").unwrap_or(&[]);
    let tags = family::listed(stat).into_iter().chain(core.axes.iter().map(|a| a.tag)).chain(standard.map(|s| s.0));
    for t in tags {
        let tag = untag(&t);
        if out.iter().any(|a| a.tag == tag) {
            continue;
        }
        let varied = core.axes.iter().zip(&core.user).find(|(a, _)| a.tag == t);
        if let Some((a, &value)) = varied {
            out.push(Along { tag, value, low: a.min, high: a.max, axis: Some(*a) });
        } else if let Some(&(_, value)) = standard.iter().find(|s| s.0 == t) {
            out.push(Along { tag, value, low: value, high: value, axis: None });
        }
    }
    out
}

fn values(core: &Core<Bytes>) -> Vec<DWRITE_FONT_AXIS_VALUE> {
    spread(core).iter().map(|a| DWRITE_FONT_AXIS_VALUE { axisTag: a.tag, value: a.value }).collect()
}

impl IDWriteFontFace_Impl for Face_Impl {
    fn GetType(&self) -> DWRITE_FONT_FACE_TYPE {
        match self.core.font.outlines {
            _ if self.core.data.starts_with(b"ttcf") => DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION,
            Outlines::Cff => DWRITE_FONT_FACE_TYPE_CFF,
            _ => DWRITE_FONT_FACE_TYPE_TRUETYPE,
        }
    }

    fn GetFiles(&self, numberoffiles: *mut u32, fontfiles: OutRef<IDWriteFontFile>) -> Result<()> {
        if numberoffiles.is_null() {
            return refuse(E_INVALIDARG);
        }
        let room = unsafe { *numberoffiles };
        if fontfiles.is_null() {
            set(numberoffiles, 1);
            return Ok(());
        }
        if room == 0 {
            return refuse(E_INVALIDARG);
        }
        set(numberoffiles, 1);
        fontfiles.write(Some(self.file.clone()))
    }

    fn GetIndex(&self) -> u32 {
        self.core.index
    }

    fn GetSimulations(&self) -> DWRITE_FONT_SIMULATIONS {
        DWRITE_FONT_SIMULATIONS(self.core.simulations as i32)
    }

    fn IsSymbolFont(&self) -> BOOL {
        self.core.font.symbol.into()
    }

    fn GetMetrics(&self, to: *mut DWRITE_FONT_METRICS) {
        set(to, font_metrics(&self.core.metrics));
    }

    fn GetGlyphCount(&self) -> u16 {
        self.core.font.glyphs
    }

    fn GetDesignGlyphMetrics(
        &self, glyphs: *const u16, n: u32, to: *mut DWRITE_GLYPH_METRICS, _sideways: BOOL,
    ) -> Result<()> {
        self.measure(glyphs, n, to, |_, g| g)
    }

    fn GetGlyphIndices(&self, codepoints: *const u32, n: u32, to: *mut u16) -> Result<()> {
        for (&c, to) in list(codepoints, n)?.iter().zip(list_mut(to, n)?) {
            *to = self.core.glyph(c);
        }
        Ok(())
    }

    /// The table is given where it lies: the file stays in memory as long
    /// as the face does, so there is nothing to release.
    fn TryGetFontTable(
        &self, which: u32, data: *mut *mut c_void, size: *mut u32, context: *mut *mut c_void, exists: *mut BOOL,
    ) -> Result<()> {
        let table = self.core.font.table(&self.core.data, &tag(which));
        set(data, table.map_or(core::ptr::null_mut(), |t| t.as_ptr() as *mut c_void));
        set(size, table.map_or(0, |t| t.len() as u32));
        set(context, core::ptr::null_mut());
        set(exists, table.is_some().into());
        Ok(())
    }

    fn ReleaseFontTable(&self, _context: *const c_void) {}

    fn GetGlyphRunOutline(
        &self, em: f32, glyphs: *const u16, advances: *const f32, offsets: *const DWRITE_GLYPH_OFFSET, n: u32,
        sideways: BOOL, leftward: BOOL, sink: Ref<ID2D1SimplifiedGeometrySink>,
    ) -> Result<()> {
        let Some(sink) = sink.as_ref() else { return refuse(E_INVALIDARG) };
        let run = Run::new(em, n, glyphs, advances, offsets, sideways.as_bool(), leftward.as_bool())?;
        unsafe { sink.SetFillMode(D2D1_FILL_MODE_WINDING) };
        place(&self.core, &run, |g, m| send(&self.core.path(g), m, sink));
        Ok(())
    }

    fn GetRecommendedRenderingMode(
        &self, em: f32, per_dip: f32, measuring: DWRITE_MEASURING_MODE, params: Ref<IDWriteRenderingParams>,
    ) -> Result<DWRITE_RENDERING_MODE> {
        let dpi = per_dip * 96.0;
        let (mode, _) = mode_for(&self.core, em, dpi, core::ptr::null(), 0, measuring, params.as_ref())?;
        Ok(DWRITE_RENDERING_MODE(mode))
    }

    fn GetGdiCompatibleMetrics(
        &self, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX, to: *mut DWRITE_FONT_METRICS,
    ) -> Result<()> {
        set(to, font_metrics(&fits(&self.core, em, per_dip, transform)?));
        Ok(())
    }

    fn GetGdiCompatibleGlyphMetrics(
        &self, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX, _natural: BOOL, glyphs: *const u16, n: u32,
        to: *mut DWRITE_GLYPH_METRICS, _sideways: BOOL,
    ) -> Result<()> {
        let p = Pixels::new(&self.core, em, per_dip, transform)?;
        self.measure(glyphs, n, to, |glyph, g| {
            // The ink stays where it is and the advance moves, so the
            // difference goes to the far side.
            let (width, height) = (p.width(&self.core, glyph), p.fit(g.height));
            Glyph {
                width,
                right: g.right + width - g.width,
                height,
                bottom: g.bottom + height - g.height,
                ..g
            }
        })
    }
}

impl IDWriteFontFace1_Impl for Face_Impl {
    fn GetMetrics(&self, to: *mut DWRITE_FONT_METRICS1) {
        set(to, font_metrics1(&self.core.metrics));
    }

    fn GetGdiCompatibleMetrics(
        &self, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX, to: *mut DWRITE_FONT_METRICS1,
    ) -> Result<()> {
        set(to, font_metrics1(&fits(&self.core, em, per_dip, transform)?));
        Ok(())
    }

    fn GetCaretMetrics(&self, to: *mut DWRITE_CARET_METRICS) {
        let d = self.core.font.table(&self.core.data, b"hhea").unwrap_or(&[]);
        let at = |n| i16at(d, n).unwrap_or(0);
        set(to, DWRITE_CARET_METRICS { slopeRise: at(18), slopeRun: at(20), offset: at(22) });
    }

    fn GetUnicodeRanges(&self, room: u32, to: *mut DWRITE_UNICODE_RANGE, n: *mut u32) -> Result<()> {
        ranges(&self.core, room, to, n)
    }

    fn IsMonospacedFont(&self) -> BOOL {
        self.core.font.fixed_pitch.into()
    }

    fn GetDesignGlyphAdvances(&self, n: u32, glyphs: *const u16, to: *mut i32, sideways: BOOL) -> Result<()> {
        for (&g, to) in list(glyphs, n)?.iter().zip(list_mut(to, n)?) {
            *to = if sideways.as_bool() { self.core.measure(g).height } else { self.core.width(g) };
        }
        Ok(())
    }

    fn GetGdiCompatibleGlyphAdvances(
        &self, em: f32, per_dip: f32, transform: *const DWRITE_MATRIX, _natural: BOOL, sideways: BOOL, n: u32,
        glyphs: *const u16, to: *mut i32,
    ) -> Result<()> {
        let p = Pixels::new(&self.core, em, per_dip, transform)?;
        for (&g, to) in list(glyphs, n)?.iter().zip(list_mut(to, n)?) {
            *to = if sideways.as_bool() { p.fit(self.core.measure(g).height) } else { p.width(&self.core, g) };
        }
        Ok(())
    }

    fn GetKerningPairAdjustments(&self, n: u32, glyphs: *const u16, to: *mut i32) -> Result<()> {
        let glyphs = list(glyphs, n)?;
        for (i, to) in list_mut(to, n)?.iter_mut().enumerate() {
            *to = glyphs.get(i + 1).map_or(0, |&next| self.core.kern(glyphs[i], next));
        }
        Ok(())
    }

    fn HasKerningPairs(&self) -> BOOL {
        self.core.pairs().is_some().into()
    }

    fn GetRecommendedRenderingMode(
        &self, em: f32, _dpi_x: f32, dpi_y: f32, transform: *const DWRITE_MATRIX, _sideways: BOOL,
        threshold: DWRITE_OUTLINE_THRESHOLD, measuring: DWRITE_MEASURING_MODE,
    ) -> Result<DWRITE_RENDERING_MODE> {
        let (mode, _) = mode_for(&self.core, em, dpi_y, transform, threshold.0, measuring, None)?;
        Ok(DWRITE_RENDERING_MODE(mode))
    }

    /// The shapes for text down the page are in `GSUB`, which this
    /// library leaves to the program's own shaper.
    fn GetVerticalGlyphVariants(&self, _n: u32, _nominal: *const u16, _vertical: *mut u16) -> Result<()> {
        refuse(E_NOTIMPL)
    }

    fn HasVerticalGlyphVariants(&self) -> BOOL {
        false.into()
    }
}

impl IDWriteFontFace2_Impl for Face_Impl {
    fn IsColorFont(&self) -> BOOL {
        self.core.colours.into()
    }

    fn GetColorPaletteCount(&self) -> u32 {
        if !self.core.colours {
            return 0;
        }
        sfnt::palettes(self.core.font.table(&self.core.data, b"CPAL").unwrap_or(&[])).0
    }

    fn GetPaletteEntryCount(&self) -> u32 {
        if !self.core.colours {
            return 0;
        }
        sfnt::palettes(self.core.font.table(&self.core.data, b"CPAL").unwrap_or(&[])).1
    }

    fn GetPaletteEntries(&self, palette: u32, first: u32, n: u32, to: *mut DWRITE_COLOR_F) -> Result<()> {
        if !self.core.colours {
            return refuse(super::NO_COLOUR);
        }
        let cpal = self.core.font.table(&self.core.data, b"CPAL").unwrap_or(&[]);
        for (i, to) in list_mut(to, n)?.iter_mut().enumerate() {
            let entry = first.checked_add(i as u32).ok_or(E_INVALIDARG)?;
            let [r, g, b, a] = sfnt::palette_colour(cpal, palette, entry).ok_or(E_INVALIDARG)?;
            *to = DWRITE_COLOR_F { r, g, b, a };
        }
        Ok(())
    }

    fn GetRecommendedRenderingMode(
        &self, em: f32, _dpi_x: f32, dpi_y: f32, transform: *const DWRITE_MATRIX, _sideways: BOOL,
        threshold: DWRITE_OUTLINE_THRESHOLD, measuring: DWRITE_MEASURING_MODE, params: Ref<IDWriteRenderingParams>,
        mode: *mut DWRITE_RENDERING_MODE, grid: *mut DWRITE_GRID_FIT_MODE,
    ) -> Result<()> {
        let (m, g) = mode_for(&self.core, em, dpi_y, transform, threshold.0, measuring, params.as_ref())?;
        set(mode, DWRITE_RENDERING_MODE(m));
        set(grid, DWRITE_GRID_FIT_MODE(g));
        Ok(())
    }
}

impl IDWriteFontFace3_Impl for Face_Impl {
    fn GetFontFaceReference(&self) -> Result<IDWriteFontFaceReference> {
        Ok(Reference {
            file: self.file.clone(),
            index: self.core.index,
            simulations: self.core.simulations,
            info: Some(self.core.info.clone()),
        }
        .into())
    }

    fn GetPanose(&self, to: *mut DWRITE_PANOSE) {
        panose(&self.core.info.panose, to);
    }

    fn GetWeight(&self) -> DWRITE_FONT_WEIGHT {
        DWRITE_FONT_WEIGHT(self.core.info.weight as i32)
    }

    fn GetStretch(&self) -> DWRITE_FONT_STRETCH {
        DWRITE_FONT_STRETCH(self.core.info.stretch as i32)
    }

    fn GetStyle(&self) -> DWRITE_FONT_STYLE {
        DWRITE_FONT_STYLE(self.core.info.style as i32)
    }

    fn GetFamilyNames(&self) -> Result<IDWriteLocalizedStrings> {
        Ok(Strings::interface(self.core.info.family.clone()))
    }

    fn GetFaceNames(&self) -> Result<IDWriteLocalizedStrings> {
        Ok(Strings::interface(self.core.info.face.clone()))
    }

    fn GetInformationalStrings(
        &self, id: DWRITE_INFORMATIONAL_STRING_ID, to: OutRef<IDWriteLocalizedStrings>, exists: *mut BOOL,
    ) -> Result<()> {
        give_strings(informational(&self.core, id), to, exists)
    }

    fn HasCharacter(&self, c: u32) -> BOOL {
        (self.core.glyph(c) != 0).into()
    }

    fn GetRecommendedRenderingMode(
        &self, em: f32, _dpi_x: f32, dpi_y: f32, transform: *const DWRITE_MATRIX, _sideways: BOOL,
        threshold: DWRITE_OUTLINE_THRESHOLD, measuring: DWRITE_MEASURING_MODE, params: Ref<IDWriteRenderingParams>,
        mode: *mut DWRITE_RENDERING_MODE1, grid: *mut DWRITE_GRID_FIT_MODE,
    ) -> Result<()> {
        let (m, g) = mode_for(&self.core, em, dpi_y, transform, threshold.0, measuring, params.as_ref())?;
        set(mode, DWRITE_RENDERING_MODE1(m));
        set(grid, DWRITE_GRID_FIT_MODE(g));
        Ok(())
    }

    // Every font is on this machine whole; none is fetched as needed.
    fn IsCharacterLocal(&self, _c: u32) -> BOOL {
        true.into()
    }

    fn IsGlyphLocal(&self, _glyph: u16) -> BOOL {
        true.into()
    }

    fn AreCharactersLocal(&self, _text: &PCWSTR, _n: u32, _enqueue: BOOL) -> Result<BOOL> {
        Ok(true.into())
    }

    fn AreGlyphsLocal(&self, _glyphs: *const u16, _n: u32, _enqueue: BOOL) -> Result<BOOL> {
        Ok(true.into())
    }
}

impl IDWriteFontFace4_Impl for Face_Impl {
    fn GetGlyphImageFormats(&self, glyph: u16, _first: u32, _last: u32) -> Result<DWRITE_GLYPH_IMAGE_FORMATS> {
        let mut f = self.formats();
        let colr = self.core.font.table(&self.core.data, b"COLR").unwrap_or(&[]);
        if self.core.colours && sfnt::layers(colr, glyph).is_empty() {
            f.0 &= !DWRITE_GLYPH_IMAGE_FORMATS_COLR.0;
        }
        Ok(f)
    }

    fn GetGlyphImageFormats2(&self) -> DWRITE_GLYPH_IMAGE_FORMATS {
        self.formats()
    }

    /// Glyphs kept as pictures or SVG are not read, and `formats` above
    /// never offers them.
    fn GetGlyphImageData(
        &self, _glyph: u16, _size: u32, _format: DWRITE_GLYPH_IMAGE_FORMATS, _to: *mut DWRITE_GLYPH_IMAGE_DATA,
        context: *mut *mut c_void,
    ) -> Result<()> {
        set(context, core::ptr::null_mut());
        refuse(E_NOTIMPL)
    }

    fn ReleaseGlyphImageData(&self, _context: *mut c_void) {}
}

impl IDWriteFontFace5_Impl for Face_Impl {
    fn GetFontAxisValueCount(&self) -> u32 {
        spread(&self.core).len() as u32
    }

    fn GetFontAxisValues(&self, to: *mut DWRITE_FONT_AXIS_VALUE, n: u32) -> Result<()> {
        copy(&values(&self.core), to, n)
    }

    fn HasVariations(&self) -> BOOL {
        (!self.core.axes.is_empty()).into()
    }

    fn GetFontResource(&self) -> Result<IDWriteFontResource> {
        // The resource is the file's face with nothing chosen.
        let core = if self.core.simulations == 0 && self.core.at.is_empty() {
            self.core.clone()
        } else {
            load(&self.file, self.core.index, 0, &[], None)?
        };
        Ok(Resource { core, file: self.file.clone() }.into())
    }

    fn Equals(&self, other: Ref<IDWriteFontFace>) -> BOOL {
        let Some(other) = other.as_ref().and_then(|f| own(f).ok()) else { return false.into() };
        let (a, b) = (&self.core, &other.core);
        (a.index == b.index
            && a.simulations == b.simulations
            && a.user == b.user
            && file::same_file(&self.file, &other.file))
        .into()
    }
}

fn copy<T: Clone>(from: &[T], to: *mut T, n: u32) -> Result<()> {
    if (n as usize) < from.len() {
        return refuse(TOO_SMALL);
    }
    list_mut(to, n)?[..from.len()].clone_from_slice(from);
    Ok(())
}

// ---- a file's face before a design is chosen --------------------------------

#[implement(IDWriteFontResource, Agile = false)]
pub struct Resource {
    core: Shared,
    file: IDWriteFontFile,
}

impl IDWriteFontResource_Impl for Resource_Impl {
    fn GetFontFile(&self) -> Result<IDWriteFontFile> {
        Ok(self.file.clone())
    }

    fn GetFontFaceIndex(&self) -> u32 {
        self.core.index
    }

    fn GetFontAxisCount(&self) -> u32 {
        spread(&self.core).len() as u32
    }

    fn GetDefaultFontAxisValues(&self, to: *mut DWRITE_FONT_AXIS_VALUE, n: u32) -> Result<()> {
        copy(&values(&self.core), to, n)
    }

    fn GetFontAxisRanges(&self, to: *mut DWRITE_FONT_AXIS_RANGE, n: u32) -> Result<()> {
        let all: Vec<_> = spread(&self.core)
            .into_iter()
            .map(|a| DWRITE_FONT_AXIS_RANGE { axisTag: a.tag, minValue: a.low, maxValue: a.high })
            .collect();
        copy(&all, to, n)
    }

    fn GetFontAxisAttributes(&self, axis: u32) -> DWRITE_FONT_AXIS_ATTRIBUTES {
        match spread(&self.core).get(axis as usize).and_then(|a| a.axis) {
            Some(a) if a.hidden => DWRITE_FONT_AXIS_ATTRIBUTES_VARIABLE | DWRITE_FONT_AXIS_ATTRIBUTES_HIDDEN,
            Some(_) => DWRITE_FONT_AXIS_ATTRIBUTES_VARIABLE,
            None => DWRITE_FONT_AXIS_ATTRIBUTES_NONE,
        }
    }

    fn GetAxisNames(&self, axis: u32) -> Result<IDWriteLocalizedStrings> {
        let own = spread(&self.core).get(axis as usize).and_then(|a| a.axis);
        let names = own.and_then(|a| self.core.names(a.name));
        Ok(Strings::interface(names.unwrap_or_default()))
    }

    /// Names for places along one axis are in `STAT`, which is not read.
    fn GetAxisValueNameCount(&self, _axis: u32) -> u32 {
        0
    }

    fn GetAxisValueNames(
        &self, _axis: u32, _value: u32, _range: *mut DWRITE_FONT_AXIS_RANGE, _to: OutRef<IDWriteLocalizedStrings>,
    ) -> Result<()> {
        refuse(E_INVALIDARG)
    }

    fn HasVariations(&self) -> BOOL {
        (!self.core.axes.is_empty()).into()
    }

    fn CreateFontFace(
        &self, flags: DWRITE_FONT_SIMULATIONS, values: *const DWRITE_FONT_AXIS_VALUE, n: u32,
    ) -> Result<IDWriteFontFace5> {
        let user: Vec<(Tag, f32)> = list(values, n)?.iter().map(|v| (tag(v.axisTag.0), v.value)).collect();
        if user.iter().any(|u| !u.1.is_finite()) {
            return refuse(E_INVALIDARG);
        }
        let core = load(&self.file, self.core.index, simulations(flags)?, &user, None)?;
        Ok(Face::new(core, self.file.clone()).to_interface())
    }

    /// The reference this returns is of a later kind, with a place on the
    /// axes in it, which this library does not have.
    fn CreateFontFaceReference(
        &self, _flags: DWRITE_FONT_SIMULATIONS, _values: *const DWRITE_FONT_AXIS_VALUE, _n: u32,
    ) -> Result<IDWriteFontFaceReference1> {
        refuse(E_NOTIMPL)
    }
}

// ---- a font not opened yet --------------------------------------------------

#[implement(IDWriteFontFaceReference, Agile = false)]
pub struct Reference {
    pub file: IDWriteFontFile,
    pub index: u32,
    pub simulations: u8,
    /// What the collection it came from knows, which for a variable font
    /// includes which design it is.
    pub info: Option<family::Face>,
}

impl Reference {
    fn face(&self, simulations: u8) -> Result<IDWriteFontFace3> {
        let mut info = self.info.clone();
        if let Some(i) = &mut info {
            // The names are of the font as it was; without what was made
            // up of it, only the file can say.
            if i.simulations != simulations && i.simulations != 0 {
                info = None;
            }
        }
        let core = load(&self.file, self.index, simulations, &[], info.as_ref())?;
        Ok(Face::new(core, self.file.clone()).to_interface::<IDWriteFontFace5>().into())
    }
}

impl IDWriteFontFaceReference_Impl for Reference_Impl {
    fn CreateFontFace(&self) -> Result<IDWriteFontFace3> {
        self.face(self.simulations)
    }

    fn CreateFontFaceWithSimulations(&self, flags: DWRITE_FONT_SIMULATIONS) -> Result<IDWriteFontFace3> {
        self.face(simulations(flags)?)
    }

    fn Equals(&self, other: Ref<IDWriteFontFaceReference>) -> BOOL {
        let Some(other) = other.as_ref() else { return false.into() };
        let place = |i: &Option<family::Face>| i.as_ref().map(|i| i.at.clone()).unwrap_or_default();
        let alike = unsafe {
            other.GetFontFaceIndex() == self.index
                && other.GetSimulations().0 == self.simulations as i32
                && other.GetFontFile().is_ok_and(|f| file::same_file(&f, &self.file))
        };
        // Two designs of a variable font differ in nothing the interface
        // shows.
        let same_place = other.cast_object_ref::<Reference>().is_ok_and(|o| place(&o.info) == place(&self.info));
        (alike && same_place).into()
    }

    fn GetFontFaceIndex(&self) -> u32 {
        self.index
    }

    fn GetSimulations(&self) -> DWRITE_FONT_SIMULATIONS {
        DWRITE_FONT_SIMULATIONS(self.simulations as i32)
    }

    fn GetFontFile(&self) -> Result<IDWriteFontFile> {
        Ok(self.file.clone())
    }

    fn GetLocalFileSize(&self) -> u64 {
        self.GetFileSize()
    }

    fn GetFileSize(&self) -> u64 {
        file::facts(&self.file).map_or(0, |f| f.1)
    }

    fn GetFileTime(&self) -> Result<FILETIME> {
        Ok(file::filetime(file::facts(&self.file)?.0))
    }

    fn GetLocality(&self) -> DWRITE_LOCALITY {
        DWRITE_LOCALITY_LOCAL
    }

    // Asked to fetch what is here already, there is nothing to do.
    fn EnqueueFontDownloadRequest(&self) -> Result<()> {
        Ok(())
    }

    fn EnqueueCharacterDownloadRequest(&self, _text: &PCWSTR, _n: u32) -> Result<()> {
        Ok(())
    }

    fn EnqueueGlyphDownloadRequest(&self, _glyphs: *const u16, _n: u32) -> Result<()> {
        Ok(())
    }

    fn EnqueueFileFragmentDownloadRequest(&self, _at: u64, _size: u64) -> Result<()> {
        Ok(())
    }
}
