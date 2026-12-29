//! Drawing: how text should be drawn, glyphs as pixels, and coloured
//! glyphs as layers.

use super::face::{own, place, Run, Shared};
use super::file::Bytes;
use super::{list_mut, refuse, set, E_INVALIDARG, NO_COLOUR, NO_CURRENT, TOO_SMALL, WRONG_TEXTURE};
use crate::num::{round, sqrt};
use crate::one::Core;
use crate::raster::{soften, then, trim, Ink, Matrix};
use crate::sfnt::{layers, palette_colour};
use crate::sys::Lock;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, Interface, Ref, Result, BOOL};

// ---- parameters -------------------------------------------------------------

/// How to draw text. The defaults are those of a Windows machine whose
/// settings have not been changed; Muninn has no settings for them.
#[implement(IDWriteRenderingParams3, Agile = false)]
#[derive(Clone)]
pub struct Params {
    pub gamma: f32,
    pub contrast: f32,
    pub grey_contrast: f32,
    pub level: f32,
    pub geometry: DWRITE_PIXEL_GEOMETRY,
    pub mode: DWRITE_RENDERING_MODE1,
    pub grid: DWRITE_GRID_FIT_MODE,
}

pub const DEFAULTS: Params = Params {
    gamma: 1.8,
    contrast: 0.5,
    grey_contrast: 1.0,
    level: 1.0,
    geometry: DWRITE_PIXEL_GEOMETRY_RGB,
    mode: DWRITE_RENDERING_MODE1_DEFAULT,
    grid: DWRITE_GRID_FIT_MODE_DEFAULT,
};

impl Params {
    /// Held to the ranges the documentation gives.
    pub fn checked(self) -> Result<IDWriteRenderingParams3> {
        let ok = self.gamma > 0.0
            && self.gamma <= 256.0
            && self.contrast >= 0.0
            && self.grey_contrast >= 0.0
            && self.level >= 0.0
            && (0..=2).contains(&self.geometry.0)
            && (0..=7).contains(&self.mode.0)
            && (0..=2).contains(&self.grid.0);
        if ok { Ok(self.into()) } else { refuse(E_INVALIDARG) }
    }
}

impl IDWriteRenderingParams_Impl for Params_Impl {
    fn GetGamma(&self) -> f32 {
        self.gamma
    }

    fn GetEnhancedContrast(&self) -> f32 {
        self.contrast
    }

    fn GetClearTypeLevel(&self) -> f32 {
        self.level
    }

    fn GetPixelGeometry(&self) -> DWRITE_PIXEL_GEOMETRY {
        self.geometry
    }

    fn GetRenderingMode(&self) -> DWRITE_RENDERING_MODE {
        // The eighth mode came later; this older question is answered
        // with the one nearest to it.
        DWRITE_RENDERING_MODE(self.mode.0.min(DWRITE_RENDERING_MODE_OUTLINE.0))
    }
}

impl IDWriteRenderingParams1_Impl for Params_Impl {
    fn GetGrayscaleEnhancedContrast(&self) -> f32 {
        self.grey_contrast
    }
}

impl IDWriteRenderingParams2_Impl for Params_Impl {
    fn GetGridFitMode(&self) -> DWRITE_GRID_FIT_MODE {
        self.grid
    }
}

impl IDWriteRenderingParams3_Impl for Params_Impl {
    fn GetRenderingMode1(&self) -> DWRITE_RENDERING_MODE1 {
        self.mode
    }
}

pub fn matrix(m: *const DWRITE_MATRIX) -> Matrix {
    match unsafe { m.as_ref() } {
        Some(m) => [m.m11, m.m12, m.m21, m.m22, m.dx, m.dy],
        None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// The size, in pixels to the em, from which text is better filled as
/// shapes than kept as pictures.
const OUTLINE_FROM: f32 = 100.0;

/// The rendering mode and grid fitting that suit a font at a size.
///
/// What the caller's parameters settle stands. Otherwise the measuring
/// mode chooses, and for natural text the font's own `gasp` table says
/// from what size its curves want smoothing up and down too.
pub fn mode_for(
    core: &Core<Bytes>, em: f32, dpi: f32, transform: *const DWRITE_MATRIX, threshold: i32,
    measuring: DWRITE_MEASURING_MODE, params: Option<&IDWriteRenderingParams>,
) -> Result<(i32, i32)> {
    let m = matrix(transform);
    let ppem = em * dpi / 96.0 * sqrt(m[2] * m[2] + m[3] * m[3]);
    if !(ppem >= 0.0 && ppem.is_finite()) || !(0..=2).contains(&measuring.0) || !(0..=1).contains(&threshold) {
        return refuse(E_INVALIDARG);
    }
    let (mut mode, mut grid) = (0, 0);
    if let Some(p) = params {
        mode = match p.cast::<IDWriteRenderingParams3>() {
            Ok(p) => unsafe { p.GetRenderingMode1() }.0,
            Err(_) => unsafe { p.GetRenderingMode() }.0,
        };
        if let Ok(p) = p.cast::<IDWriteRenderingParams2>() {
            grid = unsafe { p.GetGridFitMode() }.0;
        }
    }
    let gasp = core.gasp(ppem);
    if mode == 0 {
        mode = if ppem >= OUTLINE_FROM {
            DWRITE_RENDERING_MODE_OUTLINE.0
        } else {
            match measuring {
                DWRITE_MEASURING_MODE_GDI_CLASSIC => DWRITE_RENDERING_MODE_GDI_CLASSIC.0,
                DWRITE_MEASURING_MODE_GDI_NATURAL => DWRITE_RENDERING_MODE_GDI_NATURAL.0,
                _ if gasp.is_none_or(|g| g & 8 != 0) => DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC.0,
                _ => DWRITE_RENDERING_MODE_NATURAL.0,
            }
        };
    }
    if grid == 0 {
        let fitted = gasp.is_none_or(|g| g & 5 != 0) && mode != DWRITE_RENDERING_MODE_OUTLINE.0;
        grid = if fitted { DWRITE_GRID_FIT_MODE_ENABLED.0 } else { DWRITE_GRID_FIT_MODE_DISABLED.0 };
    }
    Ok((mode, grid))
}

// ---- glyphs as pixels -------------------------------------------------------

/// What the pixels of a run are.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// On or off.
    Aliased,
    /// One level to a pixel.
    Grey,
    /// Three, for its red, green and blue.
    ClearType,
}

#[implement(IDWriteGlyphRunAnalysis, Agile = false)]
pub struct Analysis {
    ink: Ink,
    kind: Kind,
    /// The pixels touched: left, top, right, bottom.
    area: [i32; 4],
}

/// Lays a run out in pixels, ready to be drawn. Fitting to the grid is
/// not done in any mode: the shapes are the designer's, smoothed evenly.
#[allow(clippy::too_many_arguments)]
pub fn analyse(
    run: *const DWRITE_GLYPH_RUN, per_dip: f32, transform: *const DWRITE_MATRIX, mode: i32,
    measuring: DWRITE_MEASURING_MODE, grid: i32, antialias: DWRITE_TEXT_ANTIALIAS_MODE, x: f32, y: f32,
) -> Result<IDWriteGlyphRunAnalysis> {
    let Some(run) = (unsafe { run.as_ref() }) else { return refuse(E_INVALIDARG) };
    let Some(face) = run.fontFace.as_ref() else { return refuse(E_INVALIDARG) };
    let face = own(face)?;
    let good = matches!(mode, 1..=5)
        && (0..=2).contains(&measuring.0)
        && (0..=2).contains(&grid)
        && (0..=1).contains(&antialias.0)
        && per_dip > 0.0
        && x.is_finite()
        && y.is_finite();
    if !good {
        return refuse(E_INVALIDARG);
    }
    let run = Run::of(run)?;
    let dips = [per_dip, 0.0, 0.0, per_dip, 0.0, 0.0];
    let device = then(&then(&[1.0, 0.0, 0.0, 1.0, x, y], &matrix(transform)), &dips);
    let mut ink = Ink::default();
    place(&face.core, &run, |g, m| {
        let mut m = then(m, &device);
        if mode == DWRITE_RENDERING_MODE_ALIASED.0 {
            // Without smoothing a letter would change shape with where in
            // a pixel it began, so each begins at a whole one.
            (m[4], m[5]) = (round(m[4]), round(m[5]));
        }
        ink.add(&face.core.path(g), &m)
    });
    let kind = match (mode, antialias) {
        (1, _) => Kind::Aliased,
        (_, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE) => Kind::Grey,
        _ => Kind::ClearType,
    };
    // ClearType's softening reaches a third of a pixel past the ink.
    let mut area = ink.pixels(if kind == Kind::ClearType { 1.0 / 3.0 } else { 0.0 });
    if kind == Kind::Aliased {
        area = trim(&ink.on_or_off(area), area);
    }
    Ok(Analysis { ink, kind, area }.into())
}

impl Analysis {
    fn draw(&self, r: [i32; 4]) -> Vec<u8> {
        match self.kind {
            Kind::Aliased => {
                let mut on = self.ink.on_or_off(r);
                on.iter_mut().for_each(|v| *v *= 255);
                on
            }
            Kind::Grey => self.ink.cover(r, 1),
            Kind::ClearType => {
                // Drawn a pixel wider each side, for the softening to
                // take from.
                let width = (r[2] - r[0]) as usize * 3;
                let mut wide = self.ink.cover([r[0] - 1, r[1], r[2] + 1, r[3]], 3);
                soften(&mut wide, width + 6);
                wide.chunks_exact(width + 6).flat_map(|row| &row[3..width + 3]).copied().collect()
            }
        }
    }
}

/// Whether a texture type has a level for each colour of a pixel.
fn three_to_a_pixel(t: DWRITE_TEXTURE_TYPE) -> Result<bool> {
    if t == DWRITE_TEXTURE_ALIASED_1x1 {
        Ok(false)
    } else if t == DWRITE_TEXTURE_CLEARTYPE_3x1 {
        Ok(true)
    } else {
        refuse(E_INVALIDARG)
    }
}

impl IDWriteGlyphRunAnalysis_Impl for Analysis_Impl {
    /// The bounds in the kind of picture asked for; a run made for the
    /// other kind has none.
    fn GetAlphaTextureBounds(&self, texture: DWRITE_TEXTURE_TYPE) -> Result<RECT> {
        let three = three_to_a_pixel(texture)?;
        if three != (self.kind == Kind::ClearType) {
            return Ok(RECT::default());
        }
        let [left, top, right, bottom] = self.area;
        Ok(RECT { left, top, right, bottom })
    }

    fn CreateAlphaTexture(
        &self, texture: DWRITE_TEXTURE_TYPE, bounds: *const RECT, to: *mut u8, size: u32,
    ) -> Result<()> {
        let three = three_to_a_pixel(texture)?;
        let Some(b) = (unsafe { bounds.as_ref() }) else { return refuse(E_INVALIDARG) };
        let (w, h) = (b.right as i64 - b.left as i64, b.bottom as i64 - b.top as i64);
        if w < 0 || h < 0 {
            return refuse(E_INVALIDARG);
        }
        if three && self.kind != Kind::ClearType {
            return refuse(WRONG_TEXTURE);
        }
        let need = w as i128 * h as i128 * if three { 3 } else { 1 };
        if need > size as i128 {
            return refuse(TOO_SMALL);
        }
        let to = &mut list_mut(to, size)?[..need as usize];
        to.fill(0);
        // Asked for one level to a pixel of a run drawn in three,
        // DirectWrite gives nothing, and says it went well.
        if to.is_empty() || three != (self.kind == Kind::ClearType) {
            return Ok(());
        }
        // Only where there is ink is there anything to work out, however
        // large a picture was asked for.
        let a = self.area;
        let r = [a[0].max(b.left), a[1].max(b.top), a[2].min(b.right), a[3].min(b.bottom)];
        if r[0] >= r[2] || r[1] >= r[3] {
            return Ok(());
        }
        let each = if three { 3 } else { 1 };
        let drawn = self.draw(r);
        let n = (r[2] - r[0]) as usize * each;
        for (i, row) in drawn.chunks_exact(n).enumerate() {
            let at = ((r[1] - b.top) as usize + i) * w as usize * each + (r[0] - b.left) as usize * each;
            to[at..at + n].copy_from_slice(row);
        }
        Ok(())
    }

    fn GetAlphaBlendParams(
        &self, params: Ref<IDWriteRenderingParams>, gamma: *mut f32, contrast: *mut f32, level: *mut f32,
    ) -> Result<()> {
        let Some(p) = params.as_ref() else { return refuse(E_INVALIDARG) };
        unsafe {
            set(gamma, p.GetGamma());
            // Grey text has a contrast of its own since Windows 8.
            set(contrast, match p.cast::<IDWriteRenderingParams1>() {
                Ok(p) if self.kind == Kind::Grey => p.GetGrayscaleEnhancedContrast(),
                _ => p.GetEnhancedContrast(),
            });
            set(level, if self.kind == Kind::ClearType { p.GetClearTypeLevel() } else { 0.0 });
        }
        Ok(())
    }
}

// ---- colour -----------------------------------------------------------------

/// One glyph in one colour, with what its run points to.
struct Layer {
    glyph: u16,
    advance: f32,
    offset: DWRITE_GLYPH_OFFSET,
    x: f32,
    colour: DWRITE_COLOR_F,
    entry: u16,
}

/// The coloured layers of a run, bottom first.
#[implement(IDWriteColorGlyphRunEnumerator, Agile = false)]
struct Layers {
    face: IDWriteFontFace,
    em: f32,
    sideways: BOOL,
    level: u32,
    y: f32,
    layers: Vec<Layer>,
    /// The number of layers begun, and the run the caller has a pointer
    /// to, which stays put until it moves on.
    now: Lock<(usize, DWRITE_COLOR_GLYPH_RUN)>,
}

pub fn colours(
    x: f32, y: f32, run: *const DWRITE_GLYPH_RUN, palette: u32,
) -> Result<IDWriteColorGlyphRunEnumerator> {
    let Some(raw) = (unsafe { run.as_ref() }) else { return refuse(E_INVALIDARG) };
    let Some(face) = raw.fontFace.as_ref() else { return refuse(E_INVALIDARG) };
    let core: &Shared = &own(face)?.core;
    let run = Run::of(raw)?;
    if !core.colours {
        return refuse(NO_COLOUR);
    }
    let colr = core.font.table(&core.data, b"COLR").unwrap_or(&[]);
    let cpal = core.font.table(&core.data, b"CPAL").unwrap_or(&[]);
    let scale = run.em / core.font.units as f32;
    let mut out = Vec::new();
    let mut any = false;
    let mut here = x;
    for (i, &g) in run.glyphs.iter().enumerate() {
        let advance = run.advances.get(i).copied().unwrap_or_else(|| {
            (if run.sideways { core.measure(g).height } else { core.width(g) }) as f32 * scale
        });
        let offset = run.offsets.get(i).copied().unwrap_or_default();
        let mut parts = layers(colr, g);
        any |= !parts.is_empty();
        if parts.is_empty() {
            // A plain letter among them, in the text's own colour.
            parts.push((g, 0xFFFF));
        }
        for (glyph, entry) in parts {
            let [r, g, b, a] = match entry {
                0xFFFF => [0.0; 4],
                _ => palette_colour(cpal, palette, entry as u32).ok_or(E_INVALIDARG)?,
            };
            out.push(Layer { glyph, advance, offset, x: here, colour: DWRITE_COLOR_F { r, g, b, a }, entry });
        }
        here += if run.leftward { -advance } else { advance };
    }
    if !any {
        return refuse(NO_COLOUR);
    }
    Ok(Layers {
        face: face.clone(),
        em: run.em,
        sideways: raw.isSideways,
        level: raw.bidiLevel,
        y,
        layers: out,
        now: Lock::new((0, DWRITE_COLOR_GLYPH_RUN::default())),
    }
    .into())
}

impl IDWriteColorGlyphRunEnumerator_Impl for Layers_Impl {
    fn MoveNext(&self) -> Result<BOOL> {
        let mut now = self.now.lock();
        let next = self.layers.get(now.0);
        now.0 = (now.0 + 1).min(self.layers.len() + 1);
        let Some(l) = next else { return Ok(false.into()) };
        now.1 = DWRITE_COLOR_GLYPH_RUN {
            glyphRun: DWRITE_GLYPH_RUN {
                // Lent, not given: a run does not count its reference.
                fontFace: unsafe { core::mem::transmute_copy(&self.face) },
                fontEmSize: self.em,
                glyphCount: 1,
                glyphIndices: &l.glyph,
                glyphAdvances: &l.advance,
                glyphOffsets: &l.offset,
                isSideways: self.sideways,
                bidiLevel: self.level,
            },
            glyphRunDescription: core::ptr::null_mut(),
            baselineOriginX: l.x,
            baselineOriginY: self.y,
            runColor: l.colour,
            paletteIndex: l.entry,
        };
        Ok(true.into())
    }

    fn GetCurrentRun(&self) -> Result<*mut DWRITE_COLOR_GLYPH_RUN> {
        let mut now = self.now.lock();
        if now.0 == 0 || now.0 > self.layers.len() {
            return refuse(NO_CURRENT);
        }
        Ok(&mut now.1)
    }
}

/// `fontFace` in a run is lent; this is here so that a change to that
/// type in the crate is noticed.
const _: fn(DWRITE_GLYPH_RUN) -> ManuallyDrop<Option<IDWriteFontFace>> = |r| r.fontFace;
