//! Text: fonts as they are asked for, measured, and drawn.
//!
//! A program asks for a font by a `LOGFONT`, and `GetObject` gives that
//! back as it was asked. What the font comes to is settled when it is
//! first measured or drawn with: a face of one of the machine's font
//! files at a size (face.rs has the rules, fonts.rs the files), or the
//! kernel's cell font, "Muninn Mono", on a machine with no font file.
//! Whatever it comes to is what `GetTextFace` and `GetTextMetrics` say
//! it is, and one thing holds throughout: what is measured is what is
//! drawn. The width `GetTextExtentPoint32` gives for a string is how far
//! `ExtTextOut` moves over it.
//!
//! Each character is its font's glyph for it, placed a whole number of
//! pixels after the one before. Nothing here orders or joins the
//! characters of a script that needs it, takes a glyph from a second
//! font for a character the first has not got, or kerns; a font asked
//! for at an angle is drawn level. Letters are grey at their edges and
//! never coloured: there is no ClearType, whatever `lfQuality` asks.

use crate::blit::{compose, each_row, lay, picture, Mix, Place, HALFTONE};
use crate::dc::{drawing, Map};
use crate::face::{self, Metrics, DEFAULT_CHARSET, SYMBOL_CHARSET};
use crate::fonts::{self, CELL_FACE};
use crate::object::{fail, with, Gdi, Handle, LogFont, Object, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::paint;
use crate::region::{Rect, RGN_AND};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_log(text: *const u8, len: u64) -> u64;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
}

const GDI_ERROR: u32 = u32::MAX;

// ---- strings -------------------------------------------------------------------

/// A program's wide string: `n` of it, or as far as its end.
pub unsafe fn wide_from(p: *const u16, n: Option<usize>) -> Vec<u16> {
    let mut v = Vec::new();
    if !p.is_null() {
        unsafe {
            let mut i = 0;
            while n.map_or_else(|| p.add(i).read_volatile() != 0, |n| i < n) {
                v.push(p.add(i).read_unaligned());
                i += 1;
            }
        }
    }
    v
}

/// The same from the ANSI code page.
pub unsafe fn wide_of(p: *const u8, n: Option<usize>) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    unsafe {
        let n = n.unwrap_or_else(|| {
            let mut i = 0;
            while p.add(i).read_volatile() != 0 {
                i += 1;
            }
            i
        });
        if n == 0 {
            return Vec::new();
        }
        let mut v = alloc::vec![0u16; n];
        let made = MultiByteToWideChar(0, 0, p, n as i32, v.as_mut_ptr(), n as i32);
        v.truncate(made.max(0) as usize);
        v
    }
}

/// One character of the ANSI code page as Unicode has it.
fn wide_char(c: u32) -> u32 {
    if !(0x80..=0xFF).contains(&c) {
        return c;
    }
    let b = c as u8;
    unsafe { wide_of(&b, Some(1)) }.first().map_or(c, |&w| w as u32)
}

fn narrow(c: u16) -> u8 {
    if c < 256 { c as u8 } else { b'?' }
}

/// A face's name in the A calls' structures.
pub fn narrow_face(face: &[u16; 32], out: &mut [u8]) {
    for (o, &c) in out.iter_mut().zip(face) {
        *o = narrow(c);
    }
}

// ---- fonts -----------------------------------------------------------------------

/// The cell font, described: what every stock font is on a machine with
/// no font file.
pub fn own_font() -> LogFont {
    let (w, h) = fonts::cell();
    named([h, w, 0, 0, 400], [0, 0, 0, 0, 0, 0, 0, 0x31], CELL_FACE)
}

fn named(n: [i32; 5], b: [u8; 8], face: &str) -> LogFont {
    let mut f = LogFont { n, b, face: [0; 32] };
    f.face[..31].iter_mut().zip(face.encode_utf16()).for_each(|(o, c)| *o = c);
    f
}

/// A stock font as Windows 11 describes it, by `GetStockObject`'s number.
/// Windows gives each a width too, its own bitmap font's; none is asked
/// here, where another font stands for that one and would be stretched
/// to it.
pub fn stock_font(which: usize) -> LogFont {
    let plain = |height: i32, weight: i32, b: [u8; 8], face: &str| named([height, 0, 0, 0, weight], b, face);
    match which {
        // OEM_FIXED_FONT, in the character set of the machine's maker.
        10 => plain(12, 400, [0, 0, 0, 255, 1, 2, 2, 0x31], "Terminal"),
        // ANSI_FIXED_FONT and ANSI_VAR_FONT.
        11 => plain(12, 400, [0, 0, 0, 0, 0, 2, 2, 0x01], "Courier"),
        12 => plain(12, 400, [0, 0, 0, 0, 0, 2, 2, 0x02], "MS Sans Serif"),
        // SYSTEM_FIXED_FONT.
        16 => plain(15, 400, [0, 0, 0, 0, 1, 2, 2, 0x31], "Fixedsys"),
        // DEFAULT_GUI_FONT: eight points.
        17 => plain(-11, 400, [0; 8], "MS Shell Dlg"),
        // SYSTEM_FONT, which every context begins with, and
        // DEVICE_DEFAULT_FONT, which on a screen is the same.
        _ => plain(16, 700, [0, 0, 0, 0, 1, 2, 2, 0x22], "System"),
    }
}

fn made(f: LogFont) -> Handle {
    with(|g| g.add(Object::Font(Box::new(f))))
}

unsafe fn asked(p: *const u8, wide: bool) -> Option<LogFont> {
    if p.is_null() {
        return None;
    }
    unsafe {
        if wide {
            return Some((p as *const LogFont).read_unaligned());
        }
        let mut f = LogFont { n: (p as *const [i32; 5]).read_unaligned(), b: (p.add(20) as *const [u8; 8]).read_unaligned(), face: [0; 32] };
        for i in 0..32 {
            let c = p.add(28 + i).read();
            if c == 0 {
                break;
            }
            f.face[i] = c as u16;
        }
        Some(f)
    }
}

unsafe fn font(p: *const u8, wide: bool) -> Handle {
    match unsafe { asked(p, wide) } {
        Some(f) => made(f),
        None => {
            fail(ERROR_INVALID_PARAMETER);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectA(p: *const u8) -> Handle {
    unsafe { font(p, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectW(p: *const u8) -> Handle {
    unsafe { font(p, true) }
}

/// The same from the longer structure font dialogs fill in, which begins
/// with a `LOGFONT`. What follows it - a full name, a style, a script,
/// and a place on a variable font's axes - is not gone by.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectExA(p: *const u8) -> Handle {
    unsafe { font(p, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFontIndirectExW(p: *const u8) -> Handle {
    unsafe { font(p, true) }
}

macro_rules! create_font {
    ($($name:ident $t:ty, $text:ident;)*) => {$(
        #[allow(clippy::too_many_arguments)]
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $name(
            height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32,
            struck: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const $t,
        ) -> Handle {
            let b = [(italic != 0) as u8, (underline != 0) as u8, (struck != 0) as u8, charset as u8, out as u8, clip as u8, quality as u8, pitch as u8];
            let mut f = LogFont { n: [height, width, escapement, orientation, weight], b, face: [0; 32] };
            let name = unsafe { $text(face, None) };
            f.face[..31].iter_mut().zip(name).for_each(|(o, c)| *o = c);
            made(f)
        }
    )*};
}
create_font! {
    CreateFontA u8, wide_of;
    CreateFontW u16, wide_from;
}

/// The font selected into a context, as it is drawn: its place among the
/// fonts kept (fonts.rs), good until another is asked for.
fn selected(g: &mut Gdi, dc: Handle) -> Option<usize> {
    let h = g.dc(dc)?.now.font;
    Some(real(g, h))
}

fn real(g: &mut Gdi, font: u32) -> usize {
    let f = match g.get(font) {
        Some(Object::Font(f)) => **f,
        _ => stock_font(crate::object::SYSTEM_FONT),
    };
    g.fonts.real(&f)
}

// ---- what the font is like ---------------------------------------------------------

/// `TEXTMETRIC`, narrow or wide: eleven numbers, four characters, and
/// five bytes. How long it is.
fn metrics(m: &Metrics, out: &mut [u8], wide: bool) -> usize {
    let n = [m.height, m.ascent, m.descent, m.internal, m.external, m.ave, m.max, m.weight, 0, 96, 96];
    for (o, v) in out.chunks_exact_mut(4).zip(n) {
        o.copy_from_slice(&v.to_le_bytes());
    }
    // First, last, the one for a character there is not, and the one
    // lines break at. To a program that counts in bytes an outline font
    // begins at the character for one it has not got.
    let outline = m.pitch & 4 != 0;
    let at = if wide {
        for (i, c) in [m.first, m.last, m.default, m.brk].iter().enumerate() {
            out[44 + 2 * i..46 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
        52
    } else {
        let first = if outline { m.default.saturating_sub(1) } else { m.first };
        out[44..48].copy_from_slice(&[first, m.last, m.default, m.brk].map(|c| c.min(255) as u8));
        48
    };
    let on = |b: bool| if b { 255 } else { 0 };
    out[at..at + 5].copy_from_slice(&[on(m.italic), on(m.underlined), on(m.struck), m.pitch, m.charset]);
    if wide { 60 } else { 56 }
}

fn there(dc: Handle) -> bool {
    let is = with(|g| g.dc(dc).is_some());
    if !is {
        fail(ERROR_INVALID_HANDLE);
    }
    is
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextMetricsA(dc: Handle, out: *mut u8) -> i32 {
    unsafe { metrics_to(dc, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextMetricsW(dc: Handle, out: *mut u8) -> i32 {
    unsafe { metrics_to(dc, out, true) }
}

unsafe fn metrics_to(dc: Handle, out: *mut u8, wide: bool) -> i32 {
    // No context is no error of its own here.
    let Some(m) = (if out.is_null() { None } else { with(|g| selected(g, dc).map(|i| g.fonts.metrics(i))) }) else {
        return 0;
    };
    let mut v = [0u8; 60];
    let n = metrics(&m, &mut v, wide);
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, n) };
    1
}

/// `OUTLINETEXTMETRIC`: the `TEXTMETRIC`, then more of the font's own
/// measurements in pixels, then four names, each told by how far into
/// the structure it begins. None for the cell font, which is no outline;
/// a program that is told so goes by `TEXTMETRIC`.
fn outline_metrics(g: &mut Gdi, i: usize, wide: bool) -> Option<Vec<u8>> {
    let tm = g.fonts.metrics(i);
    let f = g.fonts.font(i)?;
    let mut out = alloc::vec![0u8; 232];
    let at = metrics(&tm, &mut out[4..], wide) + 4;
    let (os2, post, head, hhea) = (f.table(b"OS/2"), f.table(b"post"), f.table(b"head"), f.table(b"hhea"));
    out[at + 1..at + 11].copy_from_slice(&f.core.info.panose);
    let m = f.core.metrics;
    let i16_ = |d: &[u8], n: usize| crate::sfnt::i16at(d, n).unwrap_or(0);
    let u16_ = |d: &[u8], n: usize| crate::sfnt::u16at(d, n).unwrap_or(0);
    let os = |n: usize| i16_(os2, n) as f64;
    let [left, top, right, bottom] = f.bounds();
    let [mac_up, mac_down, mac_gap] = f.mac();
    let (strike_at, strike) = f.strike();
    let (under_at, under) = f.underline();
    // An angle in tenths of a degree, from one in sixteen-bit fractions.
    let angle = crate::sfnt::u32at(post, 4).unwrap_or(0) as i32 as f64 * 10.0 / 65536.0;
    let numbers: [i32; 31] = [
        u16_(os2, 62) as i32,
        u16_(os2, 8) as i32,
        // How the letters lean: the caret's rise and run.
        i16_(hhea, 18) as i32,
        i16_(hhea, 20) as i32,
        crate::heap::round(angle),
        f.core.font.units as i32,
        // The typographic ascent, descent and gap.
        f.pixels(os(68)),
        f.pixels(os(70)),
        f.pixels(os(72)),
        // The heights of a capital and of an x, which Windows does not
        // work out: it gives half the em and a quarter.
        f.at.ppem / 2,
        f.at.ppem / 4,
        left,
        top,
        right,
        bottom,
        mac_up,
        mac_down,
        mac_gap,
        u16_(head, 46) as i32,
        f.across(m.subscript[2] as f64),
        f.pixels(m.subscript[3] as f64),
        f.across(m.subscript[0] as f64),
        f.pixels(-(m.subscript[1] as f64)),
        f.across(m.superscript[2] as f64),
        f.pixels(m.superscript[3] as f64),
        f.across(m.superscript[0] as f64),
        f.pixels(m.superscript[1] as f64),
        strike,
        -strike_at,
        under,
        -under_at,
    ];
    let start = (at + 11 + 3) & !3;
    for (k, v) in numbers.iter().enumerate() {
        out[start + 4 * k..start + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
    }
    // The family, the font's whole name, its style, and the name that
    // tells it from every other font.
    let unique = f.core.names(3).and_then(|n| crate::names::pick(&n, "en-us").map(String::from)).unwrap_or_else(|| f.full.clone());
    for (k, name) in [&f.family, &f.full, &f.style, &unique].iter().enumerate() {
        let here = out.len() as u64;
        out[200 + 8 * k..208 + 8 * k].copy_from_slice(&here.to_le_bytes());
        if wide {
            out.extend(name.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()));
        } else {
            out.extend(name.encode_utf16().map(narrow).chain([0]));
        }
    }
    let size = out.len() as u32;
    out[..4].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

/// How much was written, or needed when there is nowhere to write. Room
/// for the numbers alone gets them without the names; room between that
/// and the whole gets nothing.
unsafe fn outline_to(dc: Handle, room: u32, out: *mut u8, wide: bool) -> u32 {
    if !there(dc) {
        return 0;
    }
    let Some(all) = with(|g| selected(g, dc).and_then(|i| outline_metrics(g, i, wide))) else { return 0 };
    if out.is_null() {
        return all.len() as u32;
    }
    let n = if room as usize >= all.len() {
        all.len()
    } else if room <= 232 {
        room as usize
    } else {
        return 0;
    };
    unsafe { core::ptr::copy_nonoverlapping(all.as_ptr(), out, n) };
    n as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetOutlineTextMetricsA(dc: Handle, size: u32, out: *mut u8) -> u32 {
    unsafe { outline_to(dc, size, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetOutlineTextMetricsW(dc: Handle, size: u32, out: *mut u8) -> u32 {
    unsafe { outline_to(dc, size, out, true) }
}

/// A table of the font's file, or with no table named the whole file: a
/// program reads these to hand the font to a shaper of its own. How many
/// bytes were given, or with nowhere to put them how many there are from
/// `offset` on. GDI_ERROR for a table the font has not got, for an offset
/// past its end, and for the cell font, which has no file.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFontData(dc: Handle, table: u32, offset: u32, out: *mut u8, n: u32) -> u32 {
    if !there(dc) {
        return GDI_ERROR;
    }
    with(|g| {
        let f = selected(g, dc).and_then(|i| g.fonts.font(i))?;
        let data: &[u8] = &f.core.data;
        let all = match &table.to_le_bytes() {
            [0, 0, 0, 0] => data,
            // A collection file whole, for a font that is in one.
            b"ttcf" => Some(data).filter(|d| d.starts_with(b"ttcf"))?,
            tag => f.core.font.table(data, tag)?,
        };
        let rest = all.get(offset as usize..).filter(|r| !r.is_empty())?;
        if out.is_null() || n == 0 {
            return Some(rest.len() as u32);
        }
        let n = rest.len().min(n as usize);
        unsafe { core::ptr::copy_nonoverlapping(rest.as_ptr(), out, n) };
        Some(n as u32)
    })
    .unwrap_or(GDI_ERROR)
}

/// The face's name: the family really drawn with, which is not always
/// the one asked for. The A call counts its characters and the W call
/// the zero after them too, unless asked how much room is needed.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextFaceA(dc: Handle, room: i32, out: *mut u8) -> i32 {
    unsafe { face_to(dc, room, out.is_null(), |i, c| out.add(i).write(narrow(c))) - !out.is_null() as i32 }.max(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32 {
    unsafe { face_to(dc, room, out.is_null(), |i, c| out.add(i).write_unaligned(c)) }
}

fn face_to(dc: Handle, room: i32, ask: bool, put: impl Fn(usize, u16)) -> i32 {
    if !there(dc) {
        return 0;
    }
    // A `LOGFONT` has room for thirty-one characters of it.
    let name: Vec<u16> = with(|g| selected(g, dc).map(|i| g.fonts.family(i).encode_utf16().take(31).collect())).unwrap_or_default();
    let n = name.len() as i32;
    if ask {
        return n + 1;
    }
    if room <= 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let n = n.min(room - 1);
    name[..n as usize].iter().enumerate().for_each(|(i, &c)| put(i, c));
    put(n as usize, 0);
    n + 1
}

/// The character set of the context's font, and with somewhere to put it
/// what the font says it covers: four words of Unicode's blocks and two
/// of code pages, from its `OS/2` table.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextCharsetInfo(dc: Handle, out: *mut [u32; 6], _flags: u32) -> i32 {
    let found = with(|g| {
        let i = selected(g, dc)?;
        let mut covers = [0u32; 6];
        if let Some(f) = g.fonts.font(i) {
            let os2 = f.table(b"OS/2");
            let word = |at: usize| crate::sfnt::u32at(os2, at).unwrap_or(0);
            covers = [word(42), word(46), word(50), word(54), word(78), word(82)];
        }
        Some((g.fonts.metrics(i).charset, covers))
    });
    match found {
        Some((charset, covers)) => {
            if !out.is_null() {
                unsafe { out.write_unaligned(covers) };
            }
            charset as i32
        }
        None => DEFAULT_CHARSET as i32,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTextCharset(dc: Handle) -> i32 {
    unsafe { GetTextCharsetInfo(dc, null_mut(), 0) }
}

/// Windows' character sets, the code page of each, and its bit among a
/// font's code pages.
const CHARSETS: &[(u32, u32, u32)] = &[
    (0, 1252, 0), (238, 1250, 1), (204, 1251, 2), (161, 1253, 3), (162, 1254, 4), (177, 1255, 5), (178, 1256, 6),
    (186, 1257, 7), (163, 1258, 8), (222, 874, 16), (128, 932, 17), (134, 936, 18), (129, 949, 19), (136, 950, 20),
    (130, 1361, 21), (2, 42, 31),
];

/// A character set from its number, its code page, or its bit in a
/// font's signature - as `flags` says `from` is - with the other two.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TranslateCharsetInfo(from: *mut u32, info: *mut u32, flags: u32) -> i32 {
    const TCI_SRCCHARSET: u32 = 1;
    const TCI_SRCCODEPAGE: u32 = 2;
    const TCI_SRCFONTSIG: u32 = 3;
    let number = from as usize as u32;
    let found = match flags {
        TCI_SRCCHARSET => CHARSETS.iter().find(|c| c.0 == number),
        TCI_SRCCODEPAGE => CHARSETS.iter().find(|c| c.1 == number),
        TCI_SRCFONTSIG if !from.is_null() => {
            let pages = unsafe { from.read_unaligned() };
            CHARSETS.iter().find(|c| pages >> c.2 & 1 != 0)
        }
        _ => None,
    };
    let (Some(c), false) = (found, info.is_null()) else {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    };
    // CHARSETINFO: the set, its code page, and a signature with its bit.
    unsafe { (info as *mut [u32; 8]).write_unaligned([c.0, c.1, 0, 0, 0, 0, 1 << c.2, 0]) };
    1
}

/// Every character the font has, as runs of them: `GLYPHSET`. How many
/// bytes that is; nothing for the cell font.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFontUnicodeRanges(dc: Handle, out: *mut u8) -> u32 {
    if !there(dc) {
        return 0;
    }
    let ranges = with(|g| {
        let f = selected(g, dc).and_then(|i| g.fonts.font(i))?;
        Some(f.core.font.ranges(&f.core.data))
    });
    let Some(ranges) = ranges else { return 0 };
    // A run is a first character and a count, sixteen bits each.
    let runs: Vec<(u16, u16)> =
        ranges.iter().filter(|r| r.0 <= 0xFFFF).map(|r| (r.0 as u16, (r.1.min(0xFFFF) - r.0 + 1).min(0xFFFF) as u16)).collect();
    let size = 16 + 4 * runs.len() as u32;
    if !out.is_null() {
        let total: u32 = runs.iter().map(|r| r.1 as u32).sum();
        let mut bytes: Vec<u8> = [size, 0, total, runs.len() as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        bytes.extend(runs.iter().flat_map(|r| [r.0.to_le_bytes(), r.1.to_le_bytes()]).flatten());
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    }
    size
}

/// The pairs of letters a font would have moved together. Text is drawn
/// here without that, as GDI draws it, and none are given: a program
/// that kerns for itself by these then draws what was measured.
#[unsafe(no_mangle)]
pub extern "win64" fn GetKerningPairsA(dc: Handle, _room: u32, _out: *mut u8) -> u32 {
    there(dc);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetKerningPairsW(dc: Handle, _room: u32, _out: *mut u8) -> u32 {
    there(dc);
    0
}

// ---- listing the fonts ---------------------------------------------------------------

type EachFont = Option<unsafe extern "win64" fn(*const u8, *const u8, u32, isize) -> i32>;

const RASTER_FONTTYPE: u32 = 1;
const TRUETYPE_FONTTYPE: u32 = 4;

/// One font as it is told to a program listing them: `ENUMLOGFONTEX` -
/// the font, its whole name, its style and its script - and
/// `NEWTEXTMETRICEX`, and which kind it is.
struct Told {
    font: [u8; 348],
    like: [u8; 100],
    kind: u32,
}

#[allow(clippy::too_many_arguments)]
fn told_of(f: &LogFont, full: &str, style: &str, script: &str, m: &Metrics, more: [u32; 10], kind: u32, wide: bool) -> Told {
    let mut font = [0u8; 348];
    let whole = unsafe { core::slice::from_raw_parts(f as *const LogFont as *const u8, 92) };
    let text = |to: &mut [u8], s: &str, most: usize| {
        if wide {
            s.encode_utf16().take(most - 1).enumerate().for_each(|(i, c)| to[2 * i..2 * i + 2].copy_from_slice(&c.to_le_bytes()));
        } else {
            s.encode_utf16().take(most - 1).enumerate().for_each(|(i, c)| to[i] = narrow(c));
        }
    };
    if wide {
        font[..92].copy_from_slice(whole);
        text(&mut font[92..], full, 64);
        text(&mut font[220..], style, 32);
        text(&mut font[284..], script, 32);
    } else {
        font[..28].copy_from_slice(&whole[..28]);
        narrow_face(&f.face, &mut font[28..60]);
        text(&mut font[60..], full, 64);
        text(&mut font[124..], style, 32);
        text(&mut font[156..], script, 32);
    }
    // After the metrics: the style in bits, the em, the cell and the
    // average width in the font's own units, and what it covers.
    let mut like = [0u8; 100];
    let at = metrics(m, &mut like, wide);
    for (k, v) in more.iter().enumerate() {
        like[at + 4 * k..at + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
    }
    Told { font, like, kind }
}

/// The fonts of a name and a character set, each as it is told. With no
/// name, one font of each family; `scripts` is whether a font is told
/// once for each character set it covers or once in all.
fn listing(g: &mut Gdi, name: &[u16], charset: u8, scripts: bool, wide: bool) -> Vec<Told> {
    let name = String::from_utf16_lossy(name);
    if !g.fonts.any() {
        // The one there is, or not at all.
        if (!name.is_empty() && !name.eq_ignore_ascii_case(CELL_FACE)) || charset > DEFAULT_CHARSET {
            return Vec::new();
        }
        return alloc::vec![told_of(&own_font(), CELL_FACE, "", "Western", &fonts::cell_metrics(), [0; 10], RASTER_FONTTYPE, wide)];
    }
    let mut out = Vec::new();
    for (l, at, os2) in g.fonts.listing(&name) {
        let word = |n: usize| crate::sfnt::u32at(&os2, n).unwrap_or(0);
        let short = |n: usize| crate::sfnt::u16at(&os2, n).unwrap_or(0) as u32;
        // NTM_ITALIC, NTM_BOLD and NTM_REGULAR.
        let style = if l.italic || l.weight >= 600 { l.italic as u32 | (l.weight >= 600) as u32 * 0x20 } else { 0x40 };
        let units = crate::sfnt::u16at(&l.small.0, 18).unwrap_or(0) as u32;
        let more = [style, units, short(74) + short(76), short(2), word(42), word(46), word(50), word(54), word(78), word(82)];
        for s in face::scripts(&os2, l.symbol) {
            if charset != DEFAULT_CHARSET && charset != s.0 {
                continue;
            }
            let m = Metrics { charset: s.0, ..at.tm };
            // As Windows fills it in: the cell's height and the average
            // width, an outline, and the pitch as a request has it.
            let pitch = (if l.fixed { 1 } else { 2 }) | l.kind();
            let f = named([m.height, m.ave, 0, 0, m.weight], [if m.italic { 255 } else { 0 }, 0, 0, s.0, 3, 2, 1, pitch], &l.family);
            out.push(told_of(&f, &l.full, &l.style, s.2, &m, more, TRUETYPE_FONTTYPE, wide));
            if !scripts {
                break;
            }
        }
    }
    out
}

/// Calls back for each font of a name and a character set, until the
/// program's function says to stop; what it said last.
unsafe fn enumerated(dc: Handle, name: &[u16], charset: u8, scripts: bool, each: EachFont, with_: isize, wide: bool) -> i32 {
    if !there(dc) {
        return 0;
    }
    let Some(each) = each else { return 0 };
    if charset == SYMBOL_CHARSET && with(|g| !g.fonts.any()) {
        return 1;
    }
    // Gathered first: the program's function is not called with the lock
    // held, and may well ask about fonts itself.
    let all = with(|g| listing(g, name, charset, scripts, wide));
    let mut said = 1;
    for t in &all {
        said = unsafe { each(t.font.as_ptr(), t.like.as_ptr(), t.kind, with_) };
        if said == 0 {
            break;
        }
    }
    said
}

macro_rules! enumerations {
    ($($ex:ident $plain:ident $older:ident $t:ty, $text:ident, $wide:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $ex(dc: Handle, like: *const u8, each: EachFont, with: isize, _flags: u32) -> i32 {
            unsafe {
                let Some(f) = asked(like, $wide) else { return 0 };
                let n = f.face.iter().position(|&c| c == 0).unwrap_or(32);
                enumerated(dc, &f.face[..n], f.b[3], true, each, with, $wide)
            }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $plain(dc: Handle, face: *const $t, each: EachFont, with: isize) -> i32 {
            unsafe { enumerated(dc, &$text(face, None), DEFAULT_CHARSET, false, each, with, $wide) }
        }
        /// The oldest of the three, whose function is given a `LOGFONT`
        /// and a `TEXTMETRIC`: the beginnings of what the others give.
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $older(dc: Handle, face: *const $t, each: EachFont, with: isize) -> i32 {
            unsafe { enumerated(dc, &$text(face, None), DEFAULT_CHARSET, false, each, with, $wide) }
        }
    )*};
}
enumerations! {
    EnumFontFamiliesExA EnumFontFamiliesA EnumFontsA u8, wide_of, false;
    EnumFontFamiliesExW EnumFontFamiliesW EnumFontsW u16, wide_from, true;
}

// ---- measuring ------------------------------------------------------------------------

/// The glyph for each unit of a text and how far it moves the pen. A
/// character past the first sixty-four thousand comes as two units: the
/// first has its glyph and the second nothing. With `numbered` the units
/// are glyphs' numbers already.
fn laid(g: &mut Gdi, font: usize, text: &[u16], numbered: bool) -> Vec<(Option<u16>, i32)> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let mut c = text[i] as u32;
        let pair = !numbered && (0xD800..0xDC00).contains(&c) && text.get(i + 1).is_some_and(|l| (0xDC00..0xE000).contains(l));
        if pair {
            c = 0x10000 + ((c - 0xD800) << 10) + (text[i + 1] as u32 - 0xDC00);
        }
        let glyph = if numbered { text[i] } else { g.fonts.glyph(font, c) };
        out.push((Some(glyph), g.fonts.advance(font, glyph)));
        if pair {
            out.push((None, 0));
        }
        i += 1 + pair as usize;
    }
    out
}

/// The widths of the characters from `first` on, `n` of them.
unsafe fn widths(dc: Handle, first: u32, n: u64, narrow: bool, out: *mut i32) -> i32 {
    if !there(dc) || out.is_null() || n == 0 || n > 0x1_0000 {
        return 0;
    }
    with(|g| {
        let Some(font) = selected(g, dc) else { return 0 };
        for i in 0..n as usize {
            let c = first + i as u32;
            let glyph = g.fonts.glyph(font, if narrow { wide_char(c) } else { c });
            unsafe { out.add(i).write_unaligned(g.fonts.advance(font, glyph)) };
        }
        1
    })
}

fn span(first: u32, last: u32) -> u64 {
    if last < first || last > 0xFFFF { 0 } else { (last - first) as u64 + 1 }
}

macro_rules! widths {
    ($($name:ident $narrow:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $name(dc: Handle, first: u32, last: u32, out: *mut i32) -> i32 {
            unsafe { widths(dc, first, span(first, last), $narrow, out) }
        }
    )*};
}
widths! { GetCharWidth32A true; GetCharWidth32W false; GetCharWidthA true; GetCharWidthW false; }

/// The widths of glyphs by their numbers: `count` from `first` on, or
/// the ones listed.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharWidthI(dc: Handle, first: u32, count: u32, glyphs: *const u16, out: *mut i32) -> i32 {
    if !there(dc) || out.is_null() || count == 0 || count > 0x1_0000 {
        return 0;
    }
    with(|g| {
        let Some(font) = selected(g, dc) else { return 0 };
        for i in 0..count as usize {
            let glyph = if glyphs.is_null() { (first as usize + i) as u16 } else { unsafe { glyphs.add(i).read_unaligned() } };
            unsafe { out.add(i).write_unaligned(g.fonts.advance(font, glyph)) };
        }
        1
    })
}

/// A, B and C widths: how far the glyph's ink begins from the pen, how
/// wide the ink is, and how far past it the pen is left. For the cell
/// font nothing hangs over either side of a cell, and all of it is B.
fn abc(g: &mut Gdi, font: usize, glyph: u16) -> [i32; 3] {
    let advance = g.fonts.advance(font, glyph);
    if g.fonts.font(font).is_none() {
        return [0, advance, 0];
    }
    let p = g.fonts.picture(font, glyph);
    // A glyph with no ink is given one pixel of it, as Windows gives.
    let (a, b) = if p.w > 0 { (p.left, p.w) } else { (0, 1) };
    [a, b, advance - a - b]
}

#[allow(clippy::too_many_arguments)]
unsafe fn abcs<T: Copy>(
    dc: Handle, first: u32, n: u64, glyphs: *const u16, numbered: bool, narrow: bool, out: *mut [T; 3], as_: fn(i32) -> T,
) -> i32 {
    if !there(dc) || out.is_null() || n == 0 || n > 0x1_0000 {
        return 0;
    }
    with(|g| {
        let Some(font) = selected(g, dc) else { return 0 };
        for i in 0..n as usize {
            let glyph = if !glyphs.is_null() {
                unsafe { glyphs.add(i).read_unaligned() }
            } else if numbered {
                (first as usize + i) as u16
            } else {
                let c = first + i as u32;
                g.fonts.glyph(font, if narrow { wide_char(c) } else { c })
            };
            unsafe { out.add(i).write_unaligned(abc(g, font, glyph).map(as_)) };
        }
        1
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsA(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> i32 {
    unsafe { abcs(dc, first, span(first, last), core::ptr::null(), false, true, out, |v| v) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsW(dc: Handle, first: u32, last: u32, out: *mut [i32; 3]) -> i32 {
    unsafe { abcs(dc, first, span(first, last), core::ptr::null(), false, false, out, |v| v) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsFloatA(dc: Handle, first: u32, last: u32, out: *mut [f32; 3]) -> i32 {
    unsafe { abcs(dc, first, span(first, last), core::ptr::null(), false, true, out, |v| v as f32) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsFloatW(dc: Handle, first: u32, last: u32, out: *mut [f32; 3]) -> i32 {
    unsafe { abcs(dc, first, span(first, last), core::ptr::null(), false, false, out, |v| v as f32) }
}
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsI(dc: Handle, first: u32, count: u32, glyphs: *const u16, out: *mut [i32; 3]) -> i32 {
    unsafe { abcs(dc, first, count as u64, glyphs, true, false, out, |v| v) }
}

/// How big a string is; how much of it fits in `most`, if that is asked;
/// and how far each character of it reaches.
#[allow(clippy::too_many_arguments)]
unsafe fn extent(
    dc: Handle, count: i32, text: impl FnOnce(usize) -> Vec<u16>, numbered: bool, most: Option<i32>, fit: *mut i32, reach: *mut i32,
    size: *mut [i32; 2],
) -> i32 {
    if !there(dc) {
        return 0;
    }
    if count < 0 || size.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut text = if count == 0 { Vec::new() } else { text(count as usize) };
    // One answer for each byte asked about, and a character for each
    // here.
    text.resize(count as usize, b' ' as u16);
    let Some((steps, height)) = with(|g| {
        let font = selected(g, dc)?;
        Some((laid(g, font, &text, numbered), g.fonts.metrics(font).height))
    }) else {
        return 0;
    };
    let mut reached = Vec::with_capacity(steps.len());
    let mut pen = 0i32;
    for s in &steps {
        pen = pen.saturating_add(s.1);
        reached.push(pen);
    }
    unsafe {
        let fits = match most {
            Some(m) if !fit.is_null() => reached.iter().take_while(|&&r| r <= m).count() as i32,
            _ => count,
        };
        if !fit.is_null() {
            fit.write_unaligned(fits);
        }
        if !reach.is_null() {
            (0..fits as usize).for_each(|i| reach.add(i).write_unaligned(reached[i]));
        }
        size.write_unaligned(if count == 0 { [0, 0] } else { [pen, height] });
    }
    1
}

macro_rules! extents {
    ($($plain:ident $older:ident $ex:ident $t:ty, $text:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $plain(dc: Handle, text: *const $t, count: i32, size: *mut [i32; 2]) -> i32 {
            unsafe { extent(dc, count, |n| $text(text, Some(n)), false, None, null_mut(), null_mut(), size) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $older(dc: Handle, text: *const $t, count: i32, size: *mut [i32; 2]) -> i32 {
            unsafe { extent(dc, count, |n| $text(text, Some(n)), false, None, null_mut(), null_mut(), size) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $ex(
            dc: Handle, text: *const $t, count: i32, most: i32, fit: *mut i32, reach: *mut i32, size: *mut [i32; 2],
        ) -> i32 {
            unsafe { extent(dc, count, |n| $text(text, Some(n)), false, Some(most), fit, reach, size) }
        }
    )*};
}
extents! {
    GetTextExtentPoint32A GetTextExtentPointA GetTextExtentExPointA u8, wide_of;
    GetTextExtentPoint32W GetTextExtentPointW GetTextExtentExPointW u16, wide_from;
}

/// The same of glyphs by their numbers.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextExtentPointI(dc: Handle, glyphs: *const u16, count: i32, size: *mut [i32; 2]) -> i32 {
    unsafe { extent(dc, count, |n| wide_from(glyphs, Some(n)), true, None, null_mut(), null_mut(), size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextExtentExPointI(
    dc: Handle, glyphs: *const u16, count: i32, most: i32, fit: *mut i32, reach: *mut i32, size: *mut [i32; 2],
) -> i32 {
    unsafe { extent(dc, count, |n| wide_from(glyphs, Some(n)), true, Some(most), fit, reach, size) }
}

/// The number of the font's glyph for each character, which a program
/// may then draw and measure by (`ETO_GLYPH_INDEX`, `GetCharWidthI`).
/// With GGI_MARK_NONEXISTING_GLYPHS a character the font has not got is
/// 0xFFFF and not the font's own mark for one. GDI_ERROR for the cell
/// font, whose characters have no numbers.
unsafe fn glyph_indices(dc: Handle, text: Vec<u16>, out: *mut u16, flags: u32) -> u32 {
    if !there(dc) || out.is_null() {
        return GDI_ERROR;
    }
    with(|g| {
        let font = selected(g, dc).filter(|&i| g.fonts.font(i).is_some())?;
        for (i, &c) in text.iter().enumerate() {
            let glyph = g.fonts.glyph(font, c as u32);
            unsafe { out.add(i).write_unaligned(if glyph == 0 && flags & 1 != 0 { 0xFFFF } else { glyph }) };
        }
        Some(text.len() as u32)
    })
    .unwrap_or(GDI_ERROR)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetGlyphIndicesA(dc: Handle, text: *const u8, count: i32, out: *mut u16, flags: u32) -> u32 {
    unsafe { glyph_indices(dc, wide_of(text, Some(count.max(0) as usize)), out, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetGlyphIndicesW(dc: Handle, text: *const u16, count: i32, out: *mut u16, flags: u32) -> u32 {
    unsafe { glyph_indices(dc, wide_from(text, Some(count.max(0) as usize)), out, flags) }
}

/// One glyph by itself: its measurements (`GLYPHMETRICS`), and if asked
/// its pixels, in black and white or in five, seventeen or sixty-five
/// greys, under a matrix of the program's. Its outline as curves
/// (GGO_NATIVE, GGO_BEZIER) is not given, and the cell font gives
/// nothing: GDI_ERROR. Otherwise how many bytes the pixels are - none
/// for a glyph without ink - whether or not there was room to put them.
unsafe fn glyph_outline(dc: Handle, c: u32, format: u32, about: *mut u8, room: u32, out: *mut u8, by: *const [i32; 4]) -> u32 {
    const GGO_GLYPH_INDEX: u32 = 0x80;
    const GGO_UNHINTED: u32 = 0x100;
    if !there(dc) {
        return GDI_ERROR;
    }
    let kind = format & !(GGO_GLYPH_INDEX | GGO_UNHINTED);
    if by.is_null() || about.is_null() || !matches!(kind, 0 | 1 | 4 | 5 | 6) {
        fail(if matches!(kind, 2 | 3) { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_PARAMETER });
        return GDI_ERROR;
    }
    // Sixteen bits of whole number and sixteen of fraction each.
    let m = unsafe { by.read_unaligned() }.map(|v| v as f32 / 65536.0);
    let got = with(|g| {
        let font = selected(g, dc)?;
        let glyph = if format & GGO_GLYPH_INDEX != 0 { c as u16 } else { g.fonts.glyph(font, c) };
        let advance = g.fonts.advance(font, glyph);
        let f = g.fonts.font(font)?;
        let p = if m == [1.0, 0.0, 0.0, 1.0] {
            f.picture(glyph).clone()
        } else {
            // The font's units to pixels, then the program's matrix, in
            // which up is above zero as in the font.
            let (sx, sy) = f.scales();
            f.drawn(glyph, &[sx * m[0], -(sx * m[1]), sy * m[2], -(sy * m[3]), 0.0, 0.0])
        };
        Some((p, advance))
    });
    let Some((p, advance)) = got else { return GDI_ERROR };
    // GLYPHMETRICS: the ink's box, where its top left is from the pen
    // with up above zero, and how far the pen moves.
    let mut said = [0u8; 20];
    let ink = p.w > 0;
    let (w, h) = if ink { (p.w as u32, p.h as u32) } else { (1, 1) };
    said[..4].copy_from_slice(&w.to_le_bytes());
    said[4..8].copy_from_slice(&h.to_le_bytes());
    said[8..12].copy_from_slice(&(if ink { p.left } else { 0 }).to_le_bytes());
    said[12..16].copy_from_slice(&(if ink { -p.top } else { 0 }).to_le_bytes());
    said[16..18].copy_from_slice(&(crate::heap::round(advance as f64 * m[0] as f64) as i16).to_le_bytes());
    said[18..20].copy_from_slice(&(crate::heap::round(advance as f64 * m[1] as f64) as i16).to_le_bytes());
    unsafe { core::ptr::copy_nonoverlapping(said.as_ptr(), about, 20) };
    if kind == 0 || !ink {
        return 0;
    }
    // Rows are whole numbers of four bytes.
    let (w, h) = (p.w as usize, p.h as usize);
    let pitch = if kind == 1 { w.div_ceil(32) * 4 } else { (w + 3) & !3 };
    let size = (pitch * h) as u32;
    if out.is_null() || room == 0 {
        return size;
    }
    if room < size {
        fail(ERROR_INVALID_PARAMETER);
        return GDI_ERROR;
    }
    let mut rows = alloc::vec![0u8; pitch * h];
    let most = match kind {
        4 => 4,
        5 => 16,
        _ => 64,
    };
    for (from, to) in p.cover.chunks_exact(w).zip(rows.chunks_exact_mut(pitch)) {
        for (x, &v) in from.iter().enumerate() {
            if kind == 1 {
                to[x / 8] |= ((v >= 128) as u8) << (7 - x % 8);
            } else {
                to[x] = ((v as u32 * most + 127) / 255) as u8;
            }
        }
    }
    unsafe { core::ptr::copy_nonoverlapping(rows.as_ptr(), out, rows.len()) };
    size
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetGlyphOutlineA(
    dc: Handle, c: u32, format: u32, about: *mut u8, room: u32, out: *mut u8, by: *const [i32; 4],
) -> u32 {
    let c = if format & 0x80 != 0 { c } else { wide_char(c) };
    unsafe { glyph_outline(dc, c, format, about, room, out, by) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetGlyphOutlineW(
    dc: Handle, c: u32, format: u32, about: *mut u8, room: u32, out: *mut u8, by: *const [i32; 4],
) -> u32 {
    unsafe { glyph_outline(dc, c, format, about, room, out, by) }
}

/// Zero: how a script orders its characters is more than is done here,
/// and a program goes its simple way.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCharacterPlacementW(
    _dc: Handle, _text: *const u16, _count: i32, _most: i32, _results: *mut u8, _flags: u32,
) -> u32 {
    0
}

// ---- drawing -----------------------------------------------------------------------------

/// The first few pieces of text a program draws, to the log: for finding
/// out whether one that shows nothing draws nothing, or draws it
/// somewhere else.
fn told(text: &[u16], x: i32, y: i32, onto: bool) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    // Blanks are a terminal clearing itself; only text is news.
    if text.iter().all(|&c| c == b' ' as u16) || SAID.load(Ordering::Relaxed) >= 40 || SAID.fetch_add(1, Ordering::Relaxed) >= 40 {
        return;
    }
    let mut line: Vec<u8> = Vec::with_capacity(120);
    let number = |line: &mut Vec<u8>, v: i32| {
        if v < 0 {
            line.push(b'-');
        }
        let v = v.unsigned_abs();
        let mut unit = 1_000_000_000;
        while unit > 1 && v < unit {
            unit /= 10;
        }
        while unit > 0 {
            line.push(b'0' + (v / unit % 10) as u8);
            unit /= 10;
        }
    };
    line.extend_from_slice(b"gdi32: text at ");
    number(&mut line, x);
    line.push(b',');
    number(&mut line, y);
    line.extend_from_slice(b" count ");
    number(&mut line, text.len() as i32);
    line.extend_from_slice(if onto { b": \"" } else { b" onto NO SURFACE: \"" });
    line.extend(text.iter().take(40).map(|&c| if (32..127).contains(&c) { c as u8 } else { b'.' }));
    line.push(b'"');
    unsafe { muninn_log(line.as_ptr(), line.len() as u64) };
}

const ETO_OPAQUE: u32 = 0x0002;
const ETO_CLIPPED: u32 = 0x0004;
const ETO_GLYPH_INDEX: u32 = 0x0010;
const ETO_PDY: u32 = 0x2000;

const TA_UPDATECP: u32 = 1;
const TA_RIGHT: u32 = 2;
const TA_CENTER: u32 = 6;
const TA_BOTTOM: u32 = 8;
const TA_BASELINE: u32 = 24;

/// A glyph's pixels to be laid on, or a line under or through the text:
/// where its box is from the text's own corner.
struct Piece {
    glyph: Option<u16>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// `steps` are how far each character moves on, across and up; without
/// them each moves on its own width.
fn draw(dc: Handle, x: i32, y: i32, options: u32, rect: Option<Rect>, text: &[u16], steps: Option<Vec<(i32, i32)>>) -> i32 {
    let numbered = options & ETO_GLYPH_INDEX != 0;
    let done = drawing(dc, |g, t, now| {
        let font = real(g, now.font);
        let m = g.fonts.metrics(font);
        let run = laid(g, font, text, numbered);
        let map = now.map();
        let (ink, paper) = g.dc(dc).map_or((0, 0), |d| (d.rgb(g, now.text), d.rgb(g, now.back)));
        let flat = paint::flat(&t.canvas.format, paper, paper);
        if let (Some(r), true) = (rect, options & ETO_OPAQUE != 0) {
            compose(t, &map.region(&r), 0xF0, Some(&flat), None);
        }
        // Where each character starts, from the first; and how far they
        // all go.
        let mut at: Vec<(i32, i32)> = Vec::with_capacity(run.len());
        let mut pen = (0i32, 0i32);
        for (i, r) in run.iter().enumerate() {
            at.push(pen);
            let step = steps.as_ref().and_then(|s| s.get(i).copied()).unwrap_or((r.1, 0));
            pen = (pen.0.saturating_add(step.0), pen.1.saturating_sub(step.1));
        }
        let align = now.align;
        let (x, y) = if align & TA_UPDATECP != 0 { now.at } else { (x, y) };
        // The alignment says what the point is on the text: its left edge,
        // its right or its middle; its top, its bottom or its baseline.
        let left = match align & TA_CENTER {
            TA_RIGHT => x.saturating_sub(pen.0),
            TA_CENTER => x.saturating_sub(pen.0 / 2),
            _ => x,
        };
        let up = match align & TA_BASELINE {
            TA_BASELINE => m.ascent,
            TA_BOTTOM => m.height,
            _ => 0,
        };
        // A mapping that turns the page over does not turn the letters:
        // they hang from their point either way.
        let map = if map.straight() {
            let p = map.at(left as f64, y as f64);
            let (a, d) = (map.a.abs(), map.d.abs());
            Map { a, d, b: 0.0, c: 0.0, e: p.0 - left as f64 * a, f: p.1 - y as f64 * d }
        } else {
            map
        };
        let top = y.saturating_sub(up);
        let clipped;
        let t = match rect {
            Some(r) if options & ETO_CLIPPED != 0 => {
                clipped = crate::dc::Target {
                    canvas: t.canvas.clone(),
                    clip: t.clip.combined(&now.map().region(&r), RGN_AND),
                };
                &clipped
            }
            _ => t,
        };
        if now.back_mode != 1 && pen.0 != 0 && pen.1 == 0 {
            let behind = Rect::new(left, top, left.saturating_add(pen.0), top.saturating_add(m.height)).sorted();
            compose(t, &map.region(&behind), 0xF0, Some(&flat), None);
        }
        // Each glyph's box, of the ones that can be seen when nothing
        // stretches them; and the lines the font was asked to have.
        let seen = t.clip.bounds();
        let (ox, oy) = if map.plain() { map.point(left, top) } else { (0, 0) };
        let mut pieces: Vec<Piece> = Vec::with_capacity(run.len() + 2);
        for (i, r) in run.iter().enumerate() {
            let Some(glyph) = r.0 else { continue };
            let p = g.fonts.picture(font, glyph);
            let (px, py) = (at[i].0.saturating_add(p.left), at[i].1.saturating_add(m.ascent + p.top));
            let (sx, sy) = (ox.saturating_add(px), oy.saturating_add(py));
            let shows = !map.plain()
                || (sx < seen.right && sx.saturating_add(p.w) > seen.left && sy < seen.bottom && sy.saturating_add(p.h) > seen.top);
            if p.w > 0 && shows {
                pieces.push(Piece { glyph: Some(glyph), x: px, y: py, w: p.w, h: p.h });
            }
        }
        if pen.0 > 0 && pen.1 == 0 {
            let lines = g.fonts.font(font).map(|f| (f.underline(), f.strike()));
            if let Some((under, strike)) = lines {
                for (wanted, line) in [(m.underlined, under), (m.struck, strike)] {
                    if wanted {
                        pieces.push(Piece { glyph: None, x: 0, y: m.ascent + line.0, w: pen.0, h: line.1 });
                    }
                }
            }
        }
        // All of it as one picture of intensities, laid on like any other.
        let l = pieces.iter().map(|p| p.x).min().unwrap_or(0);
        let o = pieces.iter().map(|p| p.y).min().unwrap_or(0);
        let w = pieces.iter().map(|p| p.x as i64 + p.w as i64).max().unwrap_or(0) - l as i64;
        let h = pieces.iter().map(|p| p.y as i64 + p.h as i64).max().unwrap_or(0) - o as i64;
        if !pieces.is_empty() && !seen.empty() && w > 0 && h > 0 && w * h < 1 << 26 {
            let (w, h) = (w as i32, h as i32);
            let mut pixels = alloc::vec![0u32; (w * h) as usize];
            for p in &pieces {
                let (px, py) = ((p.x - l) as usize, (p.y - o) as usize);
                let rows = pixels.chunks_exact_mut(w as usize).skip(py).take(p.h as usize);
                match p.glyph {
                    Some(glyph) => {
                        let from = g.fonts.picture(font, glyph);
                        for (into, row) in rows.zip(from.cover.chunks_exact(p.w as usize)) {
                            for (o, &v) in into[px..px + p.w as usize].iter_mut().zip(row) {
                                *o = (*o).max(v as u32 * 0x01_0101);
                            }
                        }
                    }
                    None => rows.for_each(|into| into[px..px + p.w as usize].fill(0xFF_FFFF)),
                }
            }
            let c = picture(&mut pixels, w);
            let place = Place { x: left + l, y: top + o, w, h };
            let laid = lay(t, &map, place, &c, &Rect::new(0, 0, w, h), Place { x: 0, y: 0, w, h }, HALFTONE, &c.format, Mix::Same);
            let part = |over: u32, under: u32, v: u32| (over * v + under * (255 - v)) / 255;
            each_row(t, &laid, false, |d, s| {
                for (d, &s) in d.iter_mut().zip(s) {
                    let v = s & 0xFF;
                    if v == 255 {
                        *d = ink;
                    } else if v != 0 {
                        let one = |shift: u32| part(ink >> shift & 0xFF, *d >> shift & 0xFF, v) << shift;
                        *d = one(16) | one(8) | one(0);
                    }
                }
            });
        }
        if align & TA_UPDATECP != 0 {
            let x = match align & TA_CENTER {
                TA_RIGHT => left,
                TA_CENTER => x,
                _ => x.saturating_add(pen.0),
            };
            if let Some(d) = g.dc_mut(dc) {
                d.now.at = (x, y);
            }
        }
    });
    if !numbered {
        told(text, x, y, done.is_some());
    }
    done.is_some() as i32
}

unsafe fn text_out(dc: Handle, x: i32, y: i32, count: i32, null: bool, text: impl FnOnce(usize) -> Vec<u16>) -> i32 {
    if !there(dc) {
        return 0;
    }
    if count < 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if count == 0 {
        return 1;
    }
    if null {
        return 0;
    }
    draw(dc, x, y, 0, None, &text(count as usize), None)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutA(dc: Handle, x: i32, y: i32, text: *const u8, count: i32) -> i32 {
    unsafe { text_out(dc, x, y, count, text.is_null(), |n| wide_of(text, Some(n))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutW(dc: Handle, x: i32, y: i32, text: *const u16, count: i32) -> i32 {
    unsafe { text_out(dc, x, y, count, text.is_null(), |n| wide_from(text, Some(n))) }
}

#[allow(clippy::too_many_arguments)]
unsafe fn ext_text_out(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, null: bool, count: u32, steps: *const i32,
    text: impl FnOnce(usize) -> Vec<u16>,
) -> i32 {
    if count > 8192 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !there(dc) {
        return 0;
    }
    let n = if null { 0 } else { count as usize };
    let rect = if rect.is_null() { None } else { Some(unsafe { rect.read_unaligned() }) };
    let steps = if steps.is_null() {
        None
    } else {
        let pairs = options & ETO_PDY != 0;
        Some((0..n).map(|i| unsafe {
            if pairs { (steps.add(2 * i).read_unaligned(), steps.add(2 * i + 1).read_unaligned()) } else { (steps.add(i).read_unaligned(), 0) }
        }).collect::<Vec<_>>())
    };
    let mut text = if n == 0 { Vec::new() } else { text(n) };
    // One step for each byte, and a character for each here.
    text.resize(n, b' ' as u16);
    draw(dc, x, y, options, rect, &text, steps)
}

/// With ETO_GLYPH_INDEX the text is glyphs' numbers, sixteen bits each
/// in either call, as `GetGlyphIndices` gave them.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutA(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, text: *const u8, count: u32, steps: *const i32,
) -> i32 {
    unsafe {
        if options & ETO_GLYPH_INDEX != 0 {
            return ext_text_out(dc, x, y, options, rect, text.is_null(), count, steps, |n| wide_from(text as *const u16, Some(n)));
        }
        ext_text_out(dc, x, y, options, rect, text.is_null(), count, steps, |n| wide_of(text, Some(n)))
    }
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutW(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const Rect, text: *const u16, count: u32, steps: *const i32,
) -> i32 {
    unsafe { ext_text_out(dc, x, y, options, rect, text.is_null(), count, steps, |n| wide_from(text, Some(n))) }
}
