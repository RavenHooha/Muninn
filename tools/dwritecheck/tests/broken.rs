//! Fonts that are cut short, scribbled on, or made to waste time. A web
//! page can send any of them, and nothing it sends may stop the program:
//! no read past the end (Rust would panic, and in the library a panic is
//! the end of the process), no endless loop, no arithmetic that overflows
//! (this is built with those checks on).
//!
//! The damage is from a fixed seed, so a failure happens again; the
//! message says which font and which round.

use dwritecheck::{com, family, one::Core, raster, sfnt, testfont};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::*;

struct Dice(u64);
impl Dice {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % below.max(1)
    }
}

/// The made fonts, and some real ones where Windows is.
fn fonts() -> Vec<(String, Vec<u8>)> {
    let mut out = vec![("made TrueType".into(), testfont::font(false)), ("made CFF".into(), testfont::font(true))];
    let folder = std::env::var("WINDIR").unwrap_or_default() + "\\Fonts\\";
    for name in ["arial.ttf", "cambria.ttc", "bahnschrift.ttf", "seguiemj.ttf", "segoeui.ttf", "symbol.ttf", "ariblk.ttf"] {
        if let Ok(d) = std::fs::read(folder.clone() + name) {
            out.push((name.into(), d));
        }
    }
    for p in std::env::var("DWRITECHECK_FONTS").unwrap_or_default().split(';').filter(|p| !p.is_empty()) {
        out.push((p.into(), std::fs::read(p).unwrap()));
    }
    out
}

/// Everything the library does with a font, done with this one.
fn use_all(d: &[u8], dice: &mut Dice) {
    let read = sfnt::reader(d);
    let faces = sfnt::analyze(&read, d.len()).map_or(1, |a| a.1);
    for index in [0, faces.saturating_sub(1), dice.next(9) as u32] {
        let _ = family::describe(&read, d.len(), index);
        for simulations in [0, 3] {
            let place = [(*b"wght", dice.next(1200) as f32), (*b"wdth", dice.next(200) as f32)];
            let Some(core) = Core::new(d, index, simulations, &place, None) else { continue };
            let _ = core.font.ranges(d);
            for id in 0..26 {
                let _ = core.names(id);
            }
            let mut ink = raster::Ink::default();
            for i in 0..24 {
                let glyph = match i {
                    0..8 => core.glyph(0x20 + dice.next(0x60) as u32),
                    8..12 => core.glyph(dice.next(0x20000) as u32),
                    _ => dice.next(core.font.glyphs as usize + 2) as u16,
                };
                let _ = (core.measure(glyph), core.width(glyph), core.device_width(glyph, 13), core.kern(glyph, 36));
                let path = core.path(glyph);
                let _ = path.bounds();
                let s = 20.0 / core.font.units.max(1) as f32;
                ink.add(&path, &[s, 0.0, 0.0, -s, i as f32 * 3.0, 0.0]);
                let table = |t| core.font.table(d, t).unwrap_or(&[]);
                let _ = sfnt::layers(table(b"COLR"), glyph);
                let _ = sfnt::palette_colour(table(b"CPAL"), dice.next(3) as u32, dice.next(300) as u32);
            }
            let _ = core.gasp(12.0);
            let area = ink.pixels(0.4);
            let area = [area[0], area[1], area[2].min(area[0] + 400), area[3].min(area[1] + 400)];
            let _ = (ink.cover(area, 3), ink.on_or_off(area));
        }
    }
}

/// Damages a font where it tells: the directory, the starts of tables,
/// and here and there within them.
fn damage(d: &[u8], dice: &mut Dice) -> Vec<u8> {
    let mut d = d.to_vec();
    if dice.next(4) == 0 {
        let n = dice.next(d.len());
        d.truncate(n);
    }
    let tables = sfnt::directory(&sfnt::reader(&d), d.len(), 0).unwrap_or_default();
    let spots: Vec<(usize, usize)> = tables.iter().map(|t| (t.at, t.len)).collect();
    for _ in 0..1 + dice.next(12) {
        let at = match dice.next(8) {
            0 => dice.next(300),
            k if !spots.is_empty() => {
                let (at, len) = spots[dice.next(spots.len())];
                at + dice.next(if k < 5 { len.min(80) } else { len })
            }
            _ => dice.next(d.len()),
        };
        let value = [0, 0xFF, 0x7F, 0x80, 1, dice.next(256) as u8][dice.next(6)];
        for i in 0..1 + dice.next(4) {
            if let Some(b) = d.get_mut(at + i) {
                *b = value;
            }
        }
    }
    d
}

#[test]
fn damaged() {
    let rounds: usize = std::env::var("DWRITECHECK_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(150);
    for (name, font) in fonts() {
        let mut dice = Dice(0x4D75_6E69_6E6E ^ font.len() as u64);
        let many = if font.len() < 5000 { rounds * 10 } else { rounds };
        let mut slowest = Duration::ZERO;
        for round in 0..many {
            let bad = damage(&font, &mut dice);
            let start = Instant::now();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| use_all(&bad, &mut dice)));
            assert!(r.is_ok(), "{name}, round {round}");
            let took = start.elapsed();
            assert!(took < Duration::from_secs(20), "{name}, round {round}: {took:?}");
            slowest = slowest.max(took);
        }
        println!("{name}: {many} rounds, the slowest {slowest:?}");
    }
}

/// Every length a small font can be cut to.
#[test]
fn cut_short() {
    for cff in [false, true] {
        let font = testfont::font(cff);
        for n in 0..font.len() {
            let r = std::panic::catch_unwind(|| use_all(&font[..n], &mut Dice(n as u64 + 1)));
            assert!(r.is_ok(), "cff {cff}, cut to {n}");
        }
    }
}

/// A glyph made of itself, and glyphs each made of two of the next: found
/// out, and not followed to the end.
#[test]
fn made_of_itself() {
    let font = testfont::font(false);
    let read = sfnt::reader(&font);
    let tables = sfnt::directory(&read, font.len(), 0).unwrap();
    let glyf = sfnt::find(&tables, b"glyf").unwrap();
    // The accented letter's two pieces are numbered at the end of the
    // last glyph.
    let end = glyf.at + glyf.len;
    let mut bad = font.clone();
    let first = (0..20).map(|i| end - 26 + i).find(|&i| bad[i..i + 4] == [0, 0x23, 0, 2]).unwrap();
    bad[first + 3] = 5;
    let core = Core::new(&bad[..], 0, 0, &[], None).unwrap();
    assert!(core.path(5).is_empty());
    assert!(!core.path(2).is_empty());
}

#[implement(IDWriteFontFileLoader)]
struct Loader(Vec<Vec<u8>>);
impl IDWriteFontFileLoader_Impl for Loader_Impl {
    fn CreateStreamFromKey(&self, key: *const core::ffi::c_void, _: u32) -> Result<IDWriteFontFileStream> {
        Ok(Stream(self.0[unsafe { (key as *const u32).read_unaligned() } as usize].clone()).into())
    }
}
#[implement(IDWriteFontFileStream)]
struct Stream(Vec<u8>);
impl IDWriteFontFileStream_Impl for Stream_Impl {
    fn ReadFileFragment(
        &self, start: *mut *mut core::ffi::c_void, at: u64, size: u64, context: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if at + size > self.0.len() as u64 {
            return Err(E_FAIL.into());
        }
        unsafe { (*start, *context) = (self.0.as_ptr().add(at as usize) as _, std::ptr::null_mut()) };
        Ok(())
    }
    fn ReleaseFileFragment(&self, _: *mut core::ffi::c_void) {}
    fn GetFileSize(&self) -> Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn GetLastWriteTime(&self) -> Result<u64> {
        Ok(0)
    }
}

/// The same through the interfaces, as a browser gives them.
#[test]
fn through_the_interfaces() {
    let mut p = std::ptr::null_mut();
    com::factory::create(1, &IDWriteFactory3::IID, &mut p).ok().unwrap();
    let f = unsafe { IDWriteFactory3::from_raw(p) };
    let mut dice = Dice(77);
    let bad: Vec<Vec<u8>> = fonts()
        .iter()
        .filter(|f| f.1.len() < 2_000_000)
        .flat_map(|f| (0..60).map(|_| damage(&f.1, &mut dice)).collect::<Vec<_>>())
        .collect();
    let n = bad.len() as u32;
    let l: IDWriteFontFileLoader = Loader(bad).into();
    let (mut faces, mut sets) = (0, 0);
    unsafe {
        f.RegisterFontFileLoader(&l).unwrap();
        for i in 0..n {
            let file = f.CreateCustomFontFileReference(&i as *const u32 as _, 4, &l).unwrap();
            let b = f.CreateFontSetBuilder().unwrap();
            let r = f.CreateFontFaceReference(&file, 0, DWRITE_FONT_SIMULATIONS_NONE).unwrap();
            if b.AddFontFaceReference2(&r).is_ok() {
                let c = f.CreateFontCollectionFromFontSet(&b.CreateFontSet().unwrap()).unwrap();
                sets += c.GetFontFamilyCount();
            }
            let kind = DWRITE_FONT_FACE_TYPE_UNKNOWN;
            let Ok(face) = f.CreateFontFace(kind, &[Some(file)], 0, DWRITE_FONT_SIMULATIONS_BOLD) else { continue };
            faces += 1;
            let (ids, advances) = ([2u16, 3, 5, 9000], [9.0f32; 4]);
            let run = DWRITE_GLYPH_RUN {
                fontFace: std::mem::transmute_copy(&face),
                fontEmSize: 18.0,
                glyphCount: 4,
                glyphIndices: ids.as_ptr(),
                glyphAdvances: advances.as_ptr(),
                ..Default::default()
            };
            let a = f.cast::<IDWriteFactory>().unwrap().CreateGlyphRunAnalysis(
                &run, 1.0, None, DWRITE_RENDERING_MODE_NATURAL, DWRITE_MEASURING_MODE_NATURAL, 0.0, 0.0,
            );
            let a = a.unwrap();
            let r = a.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1).unwrap();
            let size = (r.right - r.left) as usize * (r.bottom - r.top) as usize * 3;
            if size > 0 && size < 3_000_000 {
                a.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &r, &mut vec![0; size]).unwrap();
            }
        }
        f.UnregisterFontFileLoader(&l).unwrap();
    }
    println!("{faces} of {n} broken fonts still opened, {sets} had a family");
    assert!(faces > 0);
}
