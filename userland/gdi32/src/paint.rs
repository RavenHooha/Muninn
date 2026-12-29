//! Brushes and pens, and what they put on a bitmap: `Ink`, the pixels of
//! a pattern as the bitmap being drawn on writes them.

use crate::bitmap::{nearest, swapped, Colours, Format};
use crate::dc::State;
use crate::object::{fail, handle, number, with, Gdi, Handle, Object, ERROR_INVALID_PARAMETER};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::null_mut;

/// A brush's own picture: a pattern copied from a bitmap when the brush
/// was made.
pub struct Tile {
    w: i32,
    h: i32,
    format: Format,
    pixels: Vec<u32>,
    /// The bitmap it was, for `GetObject`.
    from: u64,
}

pub enum Brush {
    None,
    /// A `COLORREF`.
    Solid(u32),
    /// Whatever colour the context has for its own brush.
    OfDc,
    Hatch(u32, u32),
    Pattern(Tile),
}

impl Brush {
    pub fn solid(c: u32) -> Brush {
        Brush::Solid(c)
    }
    pub fn none() -> Brush {
        Brush::None
    }
    pub fn of_dc() -> Brush {
        Brush::OfDc
    }

    /// `LOGBRUSH`: a style, a colour, and a hatch or a bitmap.
    pub fn described(&self) -> [u8; 16] {
        let (style, colour, more) = match self {
            Brush::None => (1, 0, 0),
            Brush::Solid(c) => (0, *c, 0),
            Brush::OfDc => (0, 0xFF_FFFF, 0),
            Brush::Hatch(h, c) => (2, *c, *h as u64),
            Brush::Pattern(t) => (3u32, 0, t.from),
        };
        let mut o = [0; 16];
        o[..4].copy_from_slice(&style.to_le_bytes());
        o[4..8].copy_from_slice(&colour.to_le_bytes());
        o[8..].copy_from_slice(&more.to_le_bytes());
        o
    }
}

/// A style of no other pen: the colour is the context's own.
pub const PEN_OF_DC: u32 = 0x100;
pub const PS_NULL: u32 = 5;
pub const PS_INSIDEFRAME: u32 = 6;

#[derive(Clone, Copy)]
pub struct Pen {
    pub style: u32,
    pub width: i32,
    pub colour: u32,
}

impl Pen {
    /// `LOGPEN`.
    pub fn described(&self) -> [u8; 16] {
        let mut o = [0; 16];
        o[..4].copy_from_slice(&(self.style & 0xFF).to_le_bytes());
        o[4..8].copy_from_slice(&self.width.to_le_bytes());
        o[12..].copy_from_slice(&self.colour.to_le_bytes());
        o
    }

    pub fn none(&self) -> bool {
        self.style == PS_NULL
    }
}

pub enum Ink {
    /// One value everywhere.
    Solid(u32),
    /// Pixels over and over, from an origin. `through` marks the ones
    /// that leave what is there alone.
    Tiled { w: i32, h: i32, at: (i32, i32), pixels: Vec<u32>, through: Option<Vec<bool>> },
}

/// How bright a grey must be to light each pixel of an 8x8 square: what
/// Windows shows of a colour on a bitmap of one bit.
const DITHER: [[u8; 8]; 8] = [
    [3, 131, 35, 163, 11, 139, 43, 171],
    [195, 67, 227, 99, 203, 75, 235, 107],
    [51, 179, 19, 147, 59, 187, 27, 155],
    [243, 115, 211, 83, 251, 123, 219, 91],
    [15, 143, 47, 175, 7, 135, 39, 167],
    [207, 79, 239, 111, 199, 71, 231, 103],
    [63, 191, 31, 159, 55, 183, 23, 151],
    [255, 127, 223, 95, 247, 119, 215, 87],
];

/// One colour (0x00RRGGBB) on a bitmap. `back` is the context's
/// background, which decides between a one-bit bitmap's two.
pub fn flat(format: &Format, rgb: u32, back: u32) -> Ink {
    match &format.colours {
        Colours::Mono if rgb != 0 && rgb != 0xFF_FFFF => {
            let grey = (30 * (rgb >> 16 & 0xFF) + 59 * (rgb >> 8 & 0xFF) + 11 * (rgb & 0xFF)) / 100;
            let pixels = DITHER.iter().flatten().map(|&t| (grey >= t as u32) as u32).collect();
            Ink::Tiled { w: 8, h: 8, at: (0, 0), pixels, through: None }
        }
        Colours::Table(t) if format.bits == 1 => Ink::Solid(match t.iter().position(|&c| c == rgb) {
            Some(i) => i as u32,
            None => {
                let paper = nearest(t, back);
                if rgb == back { paper } else { 1 - paper.min(1) }
            }
        }),
        _ => Ink::Solid(format.pixel(rgb)),
    }
}

fn hatched(style: u32, x: i32, y: i32) -> bool {
    match style {
        0 => y == 3,                      // HS_HORIZONTAL
        1 => x == 4,                      // HS_VERTICAL
        2 => x == y,                      // HS_FDIAGONAL
        3 => x == 7 - y,                  // HS_BDIAGONAL
        4 => y == 3 || x == 4,            // HS_CROSS
        _ => x == y || x == 7 - y,        // HS_DIAGCROSS
    }
}

/// A brush's ink on a bitmap; none for the one that draws nothing.
pub fn brush(g: &Gdi, h: u32, now: &State, rgb: impl Fn(u32) -> u32, format: &Format) -> Option<Ink> {
    let Some(Object::Brush(b)) = g.get(h) else { return None };
    let back = rgb(now.back);
    Some(match &**b {
        Brush::None => return None,
        Brush::Solid(c) => flat(format, rgb(*c), back),
        Brush::OfDc => flat(format, rgb(now.dc_brush), back),
        Brush::Hatch(style, c) => {
            let (ink, paper) = (format.pixel(rgb(*c)), format.pixel(back));
            let on: Vec<bool> = (0..64).map(|i| hatched(*style, i % 8, i / 8)).collect();
            Ink::Tiled {
                w: 8, h: 8, at: now.brush_org,
                pixels: on.iter().map(|&o| if o { ink } else { paper }).collect(),
                through: (now.back_mode == 1).then(|| on.iter().map(|o| !o).collect()),
            }
        }
        Brush::Pattern(t) => {
            // A pattern of one bit takes the context's two colours.
            let mix = crate::blit::Mix::between(&t.format, format, swapped(rgb(now.text)), swapped(back));
            let mut pixels = t.pixels.clone();
            mix.apply(&mut pixels);
            Ink::Tiled { w: t.w, h: t.h, at: now.brush_org, pixels, through: None }
        }
    })
}

impl Ink {
    /// The pixels of row `y` from `x` on.
    pub fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        match self {
            Ink::Solid(v) => out.fill(*v),
            Ink::Tiled { w, h, at, pixels, .. } => {
                let y = (y - at.1).rem_euclid(*h);
                let row = &pixels[(y * w) as usize..][..*w as usize];
                let mut k = (x - at.0).rem_euclid(*w) as usize;
                for o in out {
                    *o = row[k];
                    k += 1;
                    if k == row.len() {
                        k = 0;
                    }
                }
            }
        }
    }

    /// Whether the pixel at (x, y) is to stay as it is.
    pub fn leaves(&self, x: i32, y: i32) -> bool {
        match self {
            Ink::Tiled { w, h, at, through: Some(t), .. } =>
                t[((y - at.1).rem_euclid(*h) * w + (x - at.0).rem_euclid(*w)) as usize],
            _ => false,
        }
    }

    pub fn leaves_some(&self) -> bool {
        matches!(self, Ink::Tiled { through: Some(_), .. })
    }
}

// ---- making them ------------------------------------------------------------

fn made(b: Brush) -> Handle {
    with(|g| g.add(Object::Brush(Box::new(b))))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSolidBrush(colour: u32) -> Handle {
    made(Brush::Solid(colour))
}

/// For user32: a system colour's brush, which no program can delete.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_lasting_brush(colour: u32) -> Handle {
    with(|g| g.add_lasting(Object::Brush(Box::new(Brush::Solid(colour)))))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateHatchBrush(style: i32, colour: u32) -> Handle {
    // Windows has more hatches than it says in public, up to eleven; the
    // six it names are here.
    if !(0..=5).contains(&style) {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    made(Brush::Hatch(style as u32, colour))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreatePatternBrush(bitmap: Handle) -> Handle {
    with(|g| {
        let b = g.bitmap(number(bitmap))?;
        let c = b.canvas();
        let mut pixels = alloc::vec![0; (c.w * c.h) as usize];
        for (y, row) in pixels.chunks_exact_mut(c.w as usize).enumerate() {
            unsafe { c.load(0, y as i32, row) };
        }
        let t = Tile { w: c.w, h: c.h, format: c.format, pixels, from: bitmap as u64 };
        Some(g.add(Object::Brush(Box::new(Brush::Pattern(t)))))
    }).unwrap_or(null_mut())
}

/// A pattern from a packed bitmap: a header, its colours, its pixels.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDIBPatternBrushPt(packed: *const u8, usage: u32) -> Handle {
    let t = with(|g| unsafe {
        let i = crate::bitmap::info_for(g, null_mut(), packed, usage)?;
        let c = i.canvas(packed.add(i.before), i.h);
        let mut pixels = alloc::vec![0; c.w as usize * c.h as usize];
        for (y, row) in pixels.chunks_exact_mut(c.w as usize).enumerate() {
            c.load(0, y as i32, row);
        }
        Some(Tile { w: c.w, h: c.h, format: c.format, pixels, from: packed as u64 })
    });
    match t {
        Some(t) => made(Brush::Pattern(t)),
        None => {
            fail(ERROR_INVALID_PARAMETER);
            null_mut()
        }
    }
}

/// `LOGBRUSH`: BS_SOLID 0, BS_NULL 1, BS_HATCHED 2, BS_PATTERN 3,
/// BS_DIBPATTERNPT 6.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateBrushIndirect(b: *const u8) -> Handle {
    unsafe {
        if b.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let style = (b as *const u32).read_unaligned();
        let colour = (b.add(4) as *const u32).read_unaligned();
        let more = (b.add(8) as *const usize).read_unaligned();
        match style {
            0 => CreateSolidBrush(colour),
            1 => with(|g| handle(g.stock(5))),
            2 => CreateHatchBrush(more as i32, colour),
            3 => CreatePatternBrush(more as Handle),
            6 => CreateDIBPatternBrushPt(more as *const u8, colour & 0xFFFF),
            _ => null_mut(),
        }
    }
}

/// A style there is not is a solid line, and one that draws nothing is
/// the stock pen that does.
#[unsafe(no_mangle)]
pub extern "win64" fn CreatePen(style: i32, width: i32, colour: u32) -> Handle {
    with(|g| {
        let style = if (0..=PS_INSIDEFRAME as i32).contains(&style) { style as u32 } else { 0 };
        if style == PS_NULL {
            return handle(g.stock(8));
        }
        g.add(Object::Pen(Pen { style, width: width.saturating_abs(), colour }))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePenIndirect(p: *const [i32; 4]) -> Handle {
    if p.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let v = unsafe { p.read_unaligned() };
    CreatePen(v[0], v[1], v[3] as u32)
}
