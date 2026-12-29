//! The same questions put to Microsoft's DirectWrite and to ours, about
//! the fonts of this machine and about the small font Muninn's own test
//! program makes.
//!
//! Some answers are allowed to differ, and `hold` says how many and why.
//! Set `DWRITECHECK_SAY=1` and run with `--nocapture` to see them.

use dwritecheck::{com, testfont};
use std::collections::BTreeMap;
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::LOGFONTW;
use windows_core::*;
use windows_numerics::Vector2;

fn theirs() -> IDWriteFactory3 {
    unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED).unwrap() }
}

fn ours() -> IDWriteFactory3 {
    let mut p = std::ptr::null_mut();
    com::factory::create(1, &IDWriteFactory3::IID, &mut p).ok().unwrap();
    unsafe { IDWriteFactory3::from_raw(p) }
}

fn strings(s: &IDWriteLocalizedStrings) -> Vec<(String, String)> {
    unsafe {
        (0..s.GetCount())
            .map(|i| {
                let mut b = vec![0u16; s.GetStringLength(i).unwrap() as usize + 1];
                s.GetString(i, &mut b).unwrap();
                let mut c = vec![0u16; s.GetLocaleNameLength(i).unwrap() as usize + 1];
                s.GetLocaleName(i, &mut c).unwrap();
                let t = |v: &[u16]| String::from_utf16_lossy(&v[..v.len() - 1]);
                (t(&c), t(&b))
            })
            .collect()
    }
}

fn path(face: &IDWriteFontFace) -> String {
    unsafe {
        let mut n = 1;
        let mut files = [None];
        face.GetFiles(&mut n, Some(files.as_mut_ptr())).unwrap();
        let f = files[0].take().unwrap();
        let (mut key, mut size) = (std::ptr::null_mut(), 0);
        f.GetReferenceKey(&mut key, &mut size).unwrap();
        let l: IDWriteLocalFontFileLoader = f.GetLoader().unwrap().cast().unwrap();
        let mut b = vec![0u16; l.GetFilePathLengthFromKey(key, size).unwrap() as usize + 1];
        l.GetFilePathFromKey(key, size, &mut b).unwrap();
        String::from_utf16_lossy(&b[..b.len() - 1]).to_lowercase()
    }
}

fn collection(f: &IDWriteFactory3) -> IDWriteFontCollection1 {
    let mut c = None;
    unsafe { f.GetSystemFontCollection(false, &mut c, false).unwrap() };
    c.unwrap()
}

/// Every font by family name and what tells it apart.
fn all(c: &IDWriteFontCollection1) -> (BTreeMap<String, Vec<(String, String)>>, BTreeMap<String, IDWriteFont3>) {
    let (mut families, mut fonts) = (BTreeMap::new(), BTreeMap::new());
    unsafe {
        for i in 0..c.GetFontFamilyCount() {
            let f = c.GetFontFamily(i).unwrap();
            let names = strings(&f.GetFamilyNames().unwrap());
            let name = names.iter().find(|n| n.0 == "en-us").unwrap_or(&names[0]).1.clone();
            for j in 0..f.GetFontCount() {
                let x: IDWriteFont3 = f.GetFont(j).unwrap();
                let faces = strings(&x.GetFaceNames().unwrap());
                let face = faces.iter().find(|n| n.0 == "en-us").unwrap_or(&faces[0]);
                let key = format!("{name} | {j} {} w{} s{} st{} sim{}", face.1, x.GetWeight().0, x.GetStretch().0, x.GetStyle().0, x.GetSimulations().0);
                fonts.insert(key, x);
            }
            families.insert(name, names);
        }
    }
    (families, fonts)
}

#[derive(Default)]
struct Tally(BTreeMap<String, (u64, u64, Vec<String>)>);
impl Tally {
    fn check<T: PartialEq + std::fmt::Debug>(&mut self, what: &str, who: &str, a: T, b: T) {
        let e = self.0.entry(what.to_string()).or_default();
        e.0 += 1;
        if a != b {
            e.1 += 1;
            if e.2.len() < 9 {
                e.2.push(format!("{who}: theirs {a:?} ours {b:?}"));
            }
        }
    }
    /// Fails unless every answer agreed, but for the share allowed to
    /// the questions named.
    fn hold(&self, allowed: &[(&str, f64)]) {
        let mut wrong = Vec::new();
        for (k, v) in &self.0 {
            let share = allowed.iter().find(|a| k.starts_with(a.0)).map_or(0.0, |a| a.1);
            let bad = v.1 as f64 > share * v.0 as f64;
            if bad || std::env::var_os("DWRITECHECK_SAY").is_some() {
                println!("{k}: {} of {} differ", v.1, v.0);
                for l in &v.2 {
                    println!("    {}", l.chars().take(1100).collect::<String>());
                }
            }
            if bad {
                wrong.push(k.clone());
            }
        }
        assert!(wrong.is_empty(), "differs from DirectWrite: {wrong:?}");
    }
}

#[test]
fn system_fonts() {
    let (a, b) = (theirs(), ours());
    let (a, b) = (collection(&a), collection(&b));
    let ((fa, xa), (fb, xb)) = (all(&a), all(&b));
    let mut t = Tally::default();
    // Windows also lists fonts its registry names from other folders, so
    // what ours leaves out is a matter of the machine. The other way
    // round, everything of ours must be there.
    for k in fb.keys() {
        t.check("family", k, fa.get(k), fb.get(k));
    }
    for k in xb.keys() {
        t.check("font listed", k, xa.contains_key(k), true);
    }
    let folder = std::env::var("WINDIR").unwrap_or_default().to_lowercase() + "\\fonts";
    for (k, x) in &xa {
        if path(&unsafe { x.CreateFontFace() }.unwrap()).starts_with(&folder) {
            t.check("font found", k, true, xb.contains_key(k));
        }
    }
    unsafe {
        for (k, x) in &xa {
            let Some(y) = xb.get(k) else { continue };
            t.check("face names", k, strings(&x.GetFaceNames().unwrap()), strings(&y.GetFaceNames().unwrap()));
            let (f, g) = (x.CreateFontFace().unwrap(), y.CreateFontFace().unwrap());
            let (f, g): (IDWriteFontFace5, IDWriteFontFace5) = (f.cast().unwrap(), g.cast().unwrap());
            t.check("file", k, (path(&f), f.GetIndex(), f.GetType()), (path(&g), g.GetIndex(), g.GetType()));
            t.check("symbol", k, x.IsSymbolFont(), y.IsSymbolFont());
            t.check("mono", k, f.IsMonospacedFont(), g.IsMonospacedFont());
            t.check("colour", k, f.IsColorFont(), g.IsColorFont());
            let (mut m, mut n) = Default::default();
            IDWriteFontFace1::GetMetrics(&f, &mut m);
            IDWriteFontFace1::GetMetrics(&g, &mut n);
            t.check("metrics", k, m.Base, n.Base);
            t.check("metrics1", k, m, n);
            t.check("glyph count", k, f.GetGlyphCount(), g.GetGlyphCount());
            let ax = |f: &IDWriteFontFace5| {
                let mut v = vec![DWRITE_FONT_AXIS_VALUE::default(); f.GetFontAxisValueCount() as usize];
                f.GetFontAxisValues(&mut v).unwrap();
                v.iter().map(|a| (String::from_utf8_lossy(&a.axisTag.0.to_le_bytes()).to_string(), a.value)).collect::<Vec<_>>()
            };
            t.check("axes", k, ax(&f), ax(&g));
            for id in 1..=21 {
                let get = |f: &IDWriteFontFace5| {
                    let (mut s, mut e) = (None, BOOL(0));
                    f.GetInformationalStrings(DWRITE_INFORMATIONAL_STRING_ID(id), &mut s, &mut e).unwrap();
                    s.map(|s| strings(&s))
                };
                t.check(&format!("info {id:02}"), k, get(&f), get(&g));
            }
            let rng = |f: &IDWriteFontFace5| {
                let mut n = 0;
                let _ = f.GetUnicodeRanges(None, &mut n);
                let mut v = vec![DWRITE_UNICODE_RANGE::default(); n as usize];
                f.GetUnicodeRanges(Some(&mut v), &mut n).unwrap();
                v.iter().map(|r| (r.first, r.last)).collect::<Vec<_>>()
            };
            let (r, s) = (rng(&f), rng(&g));
            t.check("ranges", k, r.len(), s.len());
            t.check("ranges exact", k, r.iter().zip(&s).find(|(a, b)| a != b), None);
        }
    }
    // The scripts a font is for: DirectWrite adds some of its own to what
    // the font says, for the East Asian ones.
    t.hold(&[("info 20", 0.2), ("info 21", 0.2)]);
}

type Pair = (String, IDWriteFont3, IDWriteFont3);
fn pairs(a: &IDWriteFontCollection1, b: &IDWriteFontCollection1) -> Vec<Pair> {
    let (xa, xb) = (all(a).1, all(b).1);
    xa.into_iter().filter_map(|(k, x)| xb.get(&k).cloned().map(|y| (k, x, y))).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    Fill(i32),
    Begin(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    End(i32),
    Other,
}

#[implement(ID2D1SimplifiedGeometrySink)]
struct Sink(std::rc::Rc<std::cell::RefCell<Vec<Call>>>);
impl ID2D1SimplifiedGeometrySink_Impl for Sink_Impl {
    fn SetFillMode(&self, m: D2D1_FILL_MODE) {
        self.0.borrow_mut().push(Call::Fill(m.0));
    }
    fn SetSegmentFlags(&self, _: D2D1_PATH_SEGMENT) {
        self.0.borrow_mut().push(Call::Other);
    }
    fn BeginFigure(&self, p: &Vector2, _: D2D1_FIGURE_BEGIN) {
        self.0.borrow_mut().push(Call::Begin(p.X, p.Y));
    }
    fn AddLines(&self, p: *const Vector2, n: u32) {
        for p in unsafe { std::slice::from_raw_parts(p, n as usize) } {
            self.0.borrow_mut().push(Call::Line(p.X, p.Y));
        }
    }
    fn AddBeziers(&self, p: *const D2D1_BEZIER_SEGMENT, n: u32) {
        for p in unsafe { std::slice::from_raw_parts(p, n as usize) } {
            let c = [p.point1.X, p.point1.Y, p.point2.X, p.point2.Y, p.point3.X, p.point3.Y];
            self.0.borrow_mut().push(Call::Curve(c));
        }
    }
    fn EndFigure(&self, e: D2D1_FIGURE_END) {
        self.0.borrow_mut().push(Call::End(e.0));
    }
    fn Close(&self) -> Result<()> {
        self.0.borrow_mut().push(Call::Other);
        Ok(())
    }
}

fn outline(f: &IDWriteFontFace, em: f32, g: u16, sideways: bool, rtl: bool) -> Vec<Call> {
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink: ID2D1SimplifiedGeometrySink = Sink(calls.clone()).into();
    unsafe { f.GetGlyphRunOutline(em, &g, None, None, 1, sideways, rtl, &sink).unwrap() };
    let out = calls.borrow().clone();
    out
}

/// The largest difference between two outlines of one structure, or
/// `None` if they are built differently.
fn apart(a: &[Call], b: &[Call]) -> Option<f32> {
    if a.len() != b.len() {
        return None;
    }
    let mut most = 0.0f32;
    for (a, b) in a.iter().zip(b) {
        let d = match (a, b) {
            (Call::Begin(x, y), Call::Begin(u, v)) | (Call::Line(x, y), Call::Line(u, v)) => (x - u).abs().max((y - v).abs()),
            (Call::Curve(p), Call::Curve(q)) => p.iter().zip(q).map(|(p, q)| (p - q).abs()).fold(0.0, f32::max),
            _ if a == b => 0.0,
            _ => return None,
        };
        most = most.max(d);
    }
    Some(most)
}

#[test]
fn glyphs() {
    let (a, b) = (theirs(), ours());
    let (a, b) = (collection(&a), collection(&b));
    let mut t = Tally::default();
    for (k, x, y) in pairs(&a, &b) {
        unsafe { compare(&mut t, &k, &x.CreateFontFace().unwrap(), &y.CreateFontFace().unwrap()) };
    }
    t.hold(&ALLOWED);
}

/// How often the glyph questions may be answered differently.
const ALLOWED: [(&str, f64); 7] = [
    // Theirs runs the glyphs' instructions, which for some fonts change
    // widths at small sizes ...
    ("gdi", 0.4),
    // ... and in a few glyphs change the shape at every size.
    ("outline", 0.01),
    // Of a font on its axes, the last unit is rounded elsewhere.
    ("width var", 0.001),
    ("box var", 0.02),
    ("width bold var", 0.02),
    ("width bold", 0.001),
    // Theirs says 0 for the right bearing of many a made-up bold.
    ("box bold", 0.4),
];

unsafe fn compare(t: &mut Tally, k: &str, x: &IDWriteFontFace3, y: &IDWriteFontFace3) {
    unsafe {
        let (f, g): (IDWriteFontFace5, IDWriteFontFace5) = (x.cast().unwrap(), y.cast().unwrap());
        let n = f.GetGlyphCount();
        let ids: Vec<u16> = (0..n).step_by((n / 400).max(1) as usize).chain([n, 0xFFFF]).collect();
        let mut m = Default::default();
        IDWriteFontFace::GetMetrics(&f, &mut m);
        let sim = f.GetSimulations().0;
        let kind = match (sim & 1 != 0, f.HasVariations().as_bool()) {
            (true, true) => "bold var",
            (true, false) => "bold",
            (false, true) => "var",
            _ => "plain",
        };
        let code: Vec<u32> = (0..0x3000).step_by(7).chain((0x3000..0x20000).step_by(301)).chain([0xF041, 0x1F600, 0x110000, !0]).collect();
        let index = |f: &IDWriteFontFace5| {
            let mut v = vec![9; code.len()];
            f.GetGlyphIndices(code.as_ptr(), code.len() as u32, v.as_mut_ptr()).unwrap();
            v
        };
        t.check("glyph indices", k, index(&f), index(&g));
        let metrics = |f: &IDWriteFontFace5| {
            let mut v = vec![DWRITE_GLYPH_METRICS::default(); ids.len()];
            f.GetDesignGlyphMetrics(ids.as_ptr(), ids.len() as u32, v.as_mut_ptr(), false).unwrap();
            v
        };
        for ((p, q), id) in metrics(&f).iter().zip(&metrics(&g)).zip(&ids) {
            let who = format!("{k} g{id}");
            t.check(&format!("width {kind}"), &who, p.advanceWidth, q.advanceWidth);
            let sides = |m: &DWRITE_GLYPH_METRICS| {
                [m.leftSideBearing, m.rightSideBearing, m.topSideBearing, m.bottomSideBearing, m.advanceHeight as i32, m.verticalOriginY]
            };
            let most = match kind {
                "bold" | "bold var" => m.designUnitsPerEm as i32 / 40,
                "var" => 1,
                // A curve's turning point is worked out, and rounded.
                _ if f.GetType() == DWRITE_FONT_FACE_TYPE_CFF => 1,
                _ => 0,
            };
            let near = sides(p).iter().zip(sides(q)).all(|(a, b)| (a - b).abs() <= most);
            t.check(&format!("box {kind}"), &format!("{who} {p:?} {q:?}"), true, near);
        }
        let advances = |f: &IDWriteFontFace5| {
            let mut v = vec![0; ids.len()];
            f.GetDesignGlyphAdvances(ids.len() as u32, ids.as_ptr(), v.as_mut_ptr(), false).unwrap();
            v
        };
        for ((p, q), id) in advances(&f).iter().zip(&advances(&g)).zip(&ids) {
            t.check(&format!("width {kind} alone"), &format!("{k} g{id}"), p, q);
        }
        let gdi = |f: &IDWriteFontFace5| {
            let mut v = vec![0; ids.len()];
            f.GetGdiCompatibleGlyphAdvances(13.0, 1.0, None, true, false, ids.len() as u32, ids.as_ptr(), v.as_mut_ptr())
                .unwrap();
            v
        };
        for ((p, q), id) in gdi(&f).iter().zip(&gdi(&g)).zip(&ids) {
            t.check("gdi advances", &format!("{k} g{id}"), p, q);
        }
        for em in [9.0, 13.0, 31.0] {
            let (mut p, mut q) = Default::default();
            IDWriteFontFace::GetGdiCompatibleMetrics(&f, em, 1.0, None, &mut p).unwrap();
            IDWriteFontFace::GetGdiCompatibleMetrics(&g, em, 1.0, None, &mut q).unwrap();
            t.check("gdi metrics", &format!("{k} {em}"), p, q);
        }
        let em = m.designUnitsPerEm as f32;
        for (i, &id) in ids.iter().step_by(3).enumerate() {
            let (side, rtl) = (i % 8 == 1, i % 8 == 2);
            let (p, q) = (outline(&f, em, id, side, rtl), outline(&g, em, id, side, rtl));
            let d = apart(&p, &q);
            let far = if sim & 1 != 0 { em / 40.0 } else { em / 500.0 };
            t.check("outline", &format!("{k} g{id} {side} {rtl} {d:?}"), false, d.is_none_or(|d| d > far));
        }
    }
}

#[test]
fn matching() {
    let (a, b) = (theirs(), ours());
    let (a, b) = (collection(&a), collection(&b));
    let mut t = Tally::default();
    let id = |f: IDWriteFont| unsafe { (f.GetWeight().0, f.GetStretch().0, f.GetStyle().0, f.GetSimulations().0) };
    unsafe {
        for i in 0..b.GetFontFamilyCount() {
            let g = b.GetFontFamily(i).unwrap();
            let name = strings(&g.GetFamilyNames().unwrap())[0].1.clone();
            let (mut j, mut e) = (0, BOOL(0));
            a.FindFamilyName(&HSTRING::from(&name), &mut j, &mut e).unwrap();
            assert!(e.as_bool(), "{name}");
            let f = a.GetFontFamily(j).unwrap();
            for w in (50..=950).step_by(50) {
                for (s, st) in (1..=9).flat_map(|s| (0..3).map(move |st| (s, st))) {
                    let (w, s, st) = (DWRITE_FONT_WEIGHT(w), DWRITE_FONT_STRETCH(s), DWRITE_FONT_STYLE(st));
                    let best = |f: &IDWriteFontFamily1| id(f.GetFirstMatchingFont(w, s, st).unwrap());
                    t.check("first match", &format!("{name} {} {} {}", w.0, s.0, st.0), best(&f), best(&g));
                }
            }
        }
    }
    t.hold(&[]);
}

fn run(face: &IDWriteFontFace, em: f32, ids: &[u16], advances: &[f32], sideways: bool, level: u32) -> DWRITE_GLYPH_RUN {
    DWRITE_GLYPH_RUN {
        // Borrowed: the run is never dropped as an owner.
        fontFace: unsafe { std::mem::transmute_copy(face) },
        fontEmSize: em,
        glyphCount: ids.len() as u32,
        glyphIndices: ids.as_ptr(),
        glyphAdvances: advances.as_ptr(),
        glyphOffsets: std::ptr::null(),
        isSideways: sideways.into(),
        bidiLevel: level,
    }
}

type Texture = ((i32, i32, i32, i32), Vec<u8>);
unsafe fn texture(f: &IDWriteFactory3, run: &DWRITE_GLYPH_RUN, turn: Option<DWRITE_MATRIX>, mode: i32, grey: bool) -> Texture {
    unsafe {
        let turn = turn.as_ref().map(|t| t as *const _);
        let (x, y) = (0.25, 0.5);
        let a = f.cast::<IDWriteFactory2>().unwrap().CreateGlyphRunAnalysis(
            run, turn, DWRITE_RENDERING_MODE(mode), DWRITE_MEASURING_MODE_NATURAL, DWRITE_GRID_FIT_MODE_DISABLED,
            DWRITE_TEXT_ANTIALIAS_MODE(grey as i32), x, y,
        );
        let a = a.unwrap();
        let (kind, wide) = if mode == 1 || grey { (DWRITE_TEXTURE_ALIASED_1x1, 1) } else { (DWRITE_TEXTURE_CLEARTYPE_3x1, 3) };
        let r = a.GetAlphaTextureBounds(kind).unwrap();
        let mut v = vec![0; ((r.right - r.left) * (r.bottom - r.top)) as usize * wide];
        if !v.is_empty() {
            a.CreateAlphaTexture(kind, &r, &mut v).unwrap();
        }
        ((r.left, r.top, r.right, r.bottom), v)
    }
}

#[test]
fn textures() {
    let (fa, fb) = (theirs(), ours());
    let mut t = Tally::default();
    let (a, b) = (made(&fa), made(&fb));
    let mut faces: Vec<(String, IDWriteFontFace, IDWriteFontFace)> = a.into_iter().zip(b).map(|(a, b)| (a.0, a.1, b.1)).collect();
    for (k, x, y) in pairs(&collection(&fa), &collection(&fb)) {
        if ["Arial | ", "Georgia | ", "Segoe UI | ", "Bahnschrift | "].iter().any(|n| k.starts_with(n)) {
            unsafe { faces.push((k, x.CreateFontFace().unwrap().into(), y.CreateFontFace().unwrap().into())) };
        }
    }
    let turn = DWRITE_MATRIX { m11: 0.8, m12: 0.6, m21: -0.6, m22: 0.8, dx: 3.0, dy: -2.0 };
    for (k, x, y) in &faces {
        let letters = ['A' as u32, 'O' as u32, 0xC1, 0x20];
        let mut ids = [0; 4];
        unsafe { x.GetGlyphIndices(letters.as_ptr(), 4, ids.as_mut_ptr()).unwrap() };
        for em in [11.0f32, 16.0, 37.5, 90.0] {
            for (mode, grey) in [(1, false), (5, true), (5, false)] {
                for shape in 0..4 {
                    let advances = [em * 0.7; 4];
                    let r = |f| run(f, em, &ids, &advances, shape == 1, (shape == 2) as u32);
                    let turn = (shape == 3).then_some(turn);
                    let (p, q) = unsafe { (texture(&fa, &r(x), turn, mode, grey), texture(&fb, &r(y), turn, mode, grey)) };
                    let who = format!("{k} em {em} mode {mode} grey {grey} shape {shape}");
                    let what = ["aliased", "smooth"][(mode == 5) as usize];
                    let near = |a: i32, b: i32| (a - b).abs() <= 1;
                    let (c, d) = (p.0, q.0);
                    let close = near(c.0, d.0) && near(c.1, d.1) && near(c.2, d.2) && near(c.3, d.3);
                    t.check(&format!("bounds {what}"), &format!("{who} {c:?} {d:?}"), true, close);
                    let ink = |v: &[u8]| v.iter().map(|b| *b as f64).sum::<f64>() / 255.0;
                    let (i, j) = (ink(&p.1), ink(&q.1));
                    t.check(&format!("ink {what}"), &format!("{who} {i:.1} {j:.1}"), true, (i - j).abs() <= 2.0 + 0.04 * i);
                    if c == d && !p.1.is_empty() {
                        let off = p.1.iter().zip(&q.1).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / 255.0;
                        t.check(&format!("pixels {what}"), &format!("{who} {off:.1} of {i:.1}"), true, off <= 2.0 + 0.08 * i);
                    }
                }
            }
        }
    }
    // Theirs has steps of a quarter pixel where ours has none, draws small
    // CFF text heavier than its outlines, and makes an unsmoothed bold a
    // whole pixel bolder.
    t.hold(&[("bounds", 0.01), ("ink", 0.12), ("pixels", 0.3)]);
}

/// Two fonts made here, in memory, through a loader of our own.
#[implement(IDWriteFontFileLoader, IDWriteFontCollectionLoader)]
struct Loader;
impl IDWriteFontFileLoader_Impl for Loader_Impl {
    fn CreateStreamFromKey(&self, key: *const core::ffi::c_void, size: u32) -> Result<IDWriteFontFileStream> {
        let key = if size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(key as *const u8, size as usize) } };
        match key {
            [0] => Ok(Stream(testfont::font(false)).into()),
            [1] => Ok(Stream(testfont::font(true)).into()),
            [2] => Ok(Stream(b"This is not a font at all, only words about one.".to_vec()).into()),
            _ => Err(E_FAIL.into()),
        }
    }
}
impl IDWriteFontCollectionLoader_Impl for Loader_Impl {
    fn CreateEnumeratorFromKey(
        &self, factory: Ref<IDWriteFactory>, key: *const core::ffi::c_void, size: u32,
    ) -> Result<IDWriteFontFileEnumerator> {
        let keys = if size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(key as *const u8, size as usize) } };
        let keys = keys.to_vec();
        Ok(Files { loader: self.to_interface(), factory: factory.unwrap().clone(), keys, at: 0.into() }.into())
    }
}
#[implement(IDWriteFontFileEnumerator)]
struct Files {
    loader: IDWriteFontFileLoader,
    factory: IDWriteFactory,
    keys: Vec<u8>,
    at: std::cell::Cell<usize>,
}
impl IDWriteFontFileEnumerator_Impl for Files_Impl {
    fn MoveNext(&self) -> Result<BOOL> {
        self.at.set(self.at.get() + 1);
        Ok((self.at.get() <= self.keys.len()).into())
    }
    fn GetCurrentFontFile(&self) -> Result<IDWriteFontFile> {
        unsafe { self.factory.CreateCustomFontFileReference(&self.keys[self.at.get() - 1] as *const u8 as _, 1, &self.loader) }
    }
}
#[implement(IDWriteFontFileStream)]
struct Stream(Vec<u8>);
impl IDWriteFontFileStream_Impl for Stream_Impl {
    fn ReadFileFragment(
        &self, start: *mut *mut core::ffi::c_void, at: u64, size: u64, context: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if at.checked_add(size).is_none_or(|end| end > self.0.len() as u64) {
            return Err(E_FAIL.into());
        }
        unsafe {
            *start = self.0.as_ptr().add(at as usize) as _;
            *context = std::ptr::null_mut();
        }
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

/// The made fonts' faces, in every simulation.
fn made(f: &IDWriteFactory3) -> Vec<(String, IDWriteFontFace)> {
    let l: IDWriteFontFileLoader = Loader.into();
    let mut out = Vec::new();
    unsafe {
        f.RegisterFontFileLoader(&l).unwrap();
        for (key, kind) in [(0u8, DWRITE_FONT_FACE_TYPE_TRUETYPE), (1, DWRITE_FONT_FACE_TYPE_CFF)] {
            let file = f.CreateCustomFontFileReference(&key as *const u8 as _, 1, &l).unwrap();
            for sim in 0..4 {
                let face = f.CreateFontFace(kind, &[Some(file.clone())], 0, DWRITE_FONT_SIMULATIONS(sim)).unwrap();
                out.push((format!("made {key} sim {sim}"), face));
            }
        }
        f.UnregisterFontFileLoader(&l).unwrap();
    }
    out
}

/// Compares fonts named in `DWRITECHECK_FONTS` (parted by semicolons) as
/// well: how a font that is not installed is looked at.
#[test]
fn fonts_from_files() {
    let (a, b) = (theirs(), ours());
    let mut t = Tally::default();
    for (x, y) in made(&a).into_iter().zip(made(&b)) {
        unsafe { compare(&mut t, &x.0, &x.1.cast().unwrap(), &y.1.cast().unwrap()) };
    }
    for p in std::env::var("DWRITECHECK_FONTS").unwrap_or_default().split(';').filter(|p| !p.is_empty()) {
        let face = |f: &IDWriteFactory3| unsafe {
            f.CreateFontFaceReference2(&HSTRING::from(p), None, 0, DWRITE_FONT_SIMULATIONS_NONE).unwrap().CreateFontFace().unwrap()
        };
        unsafe { compare(&mut t, p, &face(&a), &face(&b)) };
    }
    t.hold(&ALLOWED);
}

fn code(r: Result<()>) -> String {
    match r {
        Ok(()) => "ok".into(),
        Err(e) => format!("{:08x}", e.code().0),
    }
}
fn done<T>(r: &Result<T>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:08x}", e.code().0),
    }
}

/// A list of small questions, most of them ones to refuse.
unsafe fn interview(f: &IDWriteFactory3) -> Vec<String> {
    let mut out = Vec::new();
    macro_rules! say { ($($t:tt)*) => { out.push(format!($($t)*)) } }
    unsafe {
        let l: IDWriteFontFileLoader = Loader.into();
        let c: IDWriteFontCollectionLoader = l.cast().unwrap();
        let sim = DWRITE_FONT_SIMULATIONS_NONE;
        let file = |k: &u8| f.CreateCustomFontFileReference(k as *const u8 as _, 1, &l);
        say!("not registered: {} {}", done(&file(&0)), code(f.UnregisterFontFileLoader(&l)));
        say!("registered: {} {}", code(f.RegisterFontFileLoader(&l)), code(f.RegisterFontFileLoader(&l)));
        say!("no key: {}", done(&f.CreateCustomFontFileReference(std::ptr::null(), 0, &l)));
        let keys = [0u8, 1, 2];
        let kc = |n: usize| f.CreateCustomFontCollection(&c, keys.as_ptr() as _, n as u32);
        say!("collection not registered: {}", done(&kc(2)));
        say!("collection registered: {} {}", code(f.RegisterFontCollectionLoader(&c)), code(f.RegisterFontCollectionLoader(&c)));
        for n in [0, 1, 2, 3] {
            let k = kc(n);
            say!("collection of {n}: {}", done(&k));
            let Ok(k) = k else { continue };
            say!("  families {}", k.GetFontFamilyCount());
            for i in 0..k.GetFontFamilyCount() {
                let m = k.GetFontFamily(i).unwrap();
                say!("  {:?} fonts {}", strings(&m.GetFamilyNames().unwrap()), m.GetFontCount());
                for j in 0..m.GetFontCount() {
                    let x = m.GetFont(j).unwrap();
                    let face = x.CreateFontFace().unwrap();
                    let back = k.GetFontFromFontFace(&face);
                    say!("    {} {} {} {:?} back {}", x.GetWeight().0, x.GetSimulations().0, face.GetType().0, strings(&x.GetFaceNames().unwrap()), done(&back));
                }
            }
            let (mut i, mut e) = (7, BOOL(7));
            say!("  find {} {i} {}", code(k.FindFamilyName(w!("muninn TEST"), &mut i, &mut e)), e.0);
            say!("  find {} {i} {}", code(k.FindFamilyName(w!("Nobody's"), &mut i, &mut e)), e.0);
            say!("  beyond {}", done(&k.GetFontFamily(99)));
        }
        for key in [0u8, 1, 2, 9] {
            let x = file(&key).unwrap();
            let (mut ok, mut kind, mut face, mut n) = (BOOL(9), DWRITE_FONT_FILE_TYPE(9), DWRITE_FONT_FACE_TYPE(9), 9);
            let r = code(x.Analyze(&mut ok, &mut kind, Some(&mut face), &mut n));
            say!("analyze {key}: {r} {} {} {} {n}", ok.0, kind.0, face.0);
            for (kind, index) in [(0, 0), (1, 0), (1, 3), (2, 0), (3, 0), (4, 0), (6, 0)] {
                let r = f.CreateFontFace(DWRITE_FONT_FACE_TYPE(kind), &[Some(x.clone())], index, sim);
                say!("  as {kind} face {index}: {}", done(&r));
            }
            let r = f.CreateFontFaceReference(&x, 0, sim);
            say!("  reference {} {}", done(&r), r.map(|r| done(&r.CreateFontFace())).unwrap_or_default());
        }
        let missing = f.CreateFontFileReference(w!("C:\\no\\such.ttf"), None);
        say!("missing: {}", done(&missing));
        if let Ok(x) = missing {
            let (mut ok, mut kind, mut n) = (BOOL(9), DWRITE_FONT_FILE_TYPE(9), 9);
            say!("  {} {}", code(x.Analyze(&mut ok, &mut kind, None, &mut n)), ok.0);
            say!("  {}", done(&f.CreateFontFace(DWRITE_FONT_FACE_TYPE_TRUETYPE, &[Some(x)], 0, sim)));
        }
        let face = f.CreateFontFace(DWRITE_FONT_FACE_TYPE_TRUETYPE, &[Some(file(&0).unwrap())], 0, sim).unwrap();
        for tag in [b"head", b"ABCD"] {
            let (mut p, mut n, mut x, mut e) = (std::ptr::null_mut(), 9, std::ptr::null_mut(), BOOL(9));
            let r = code(face.TryGetFontTable(u32::from_le_bytes(*tag), &mut p, &mut n, &mut x, &mut e));
            say!("table: {r} {} {n} {}", p.is_null(), e.0);
            if e.as_bool() {
                face.ReleaseFontTable(x);
            }
        }
        let mut n = 0;
        say!("files: {} {n}", code(face.GetFiles(&mut n, None)));
        let mut none = [None];
        n = 0;
        say!("files: {} {}", code(face.GetFiles(&mut n, Some(none.as_mut_ptr()))), none[0].is_none());
        let known: [(&str, bool); 6] = [
            ("1", face.cast::<IDWriteFontFace1>().is_ok()),
            ("2", face.cast::<IDWriteFontFace2>().is_ok()),
            ("3", face.cast::<IDWriteFontFace3>().is_ok()),
            ("4", face.cast::<IDWriteFontFace4>().is_ok()),
            ("5", face.cast::<IDWriteFontFace5>().is_ok()),
            ("factory", face.cast::<IDWriteFactory>().is_ok()),
        ];
        say!("face is {known:?}");
        say!("system font from it: {}", done(&collection(f).GetFontFromFontFace(&face)));
        let set = f.CreateFontSetBuilder().unwrap();
        say!("empty set {}", set.CreateFontSet().map(|s| s.GetFontCount().to_string()).unwrap_or_else(|e| e.to_string()));
        let r = f.CreateFontFaceReference(&file(&0).unwrap(), 0, sim).unwrap();
        say!("add {}", code(set.AddFontFaceReference2(&r)));
        let set = set.CreateFontSet().unwrap();
        let c1 = f.CreateFontCollectionFromFontSet(&set).unwrap();
        say!("set of {} families {}", set.GetFontCount(), c1.GetFontFamilyCount());
        // How a glyph run is drawn, and is not.
        let f2: IDWriteFactory2 = f.cast().unwrap();
        let (ids, advances) = ([2u16, 0], [600.0f32 / 50.0, 0.0]);
        let run = run(&face, 20.0, &ids, &advances, false, 0);
        for mode in 0..8 {
            for grey in 0..2 {
                let a = f2.CreateGlyphRunAnalysis(
                    &run, None, DWRITE_RENDERING_MODE(mode), DWRITE_MEASURING_MODE_NATURAL, DWRITE_GRID_FIT_MODE_DISABLED,
                    DWRITE_TEXT_ANTIALIAS_MODE(grey), 0.0, 0.0,
                );
                say!("draw {mode} {grey}: {}", done(&a));
                let Ok(a) = a else { continue };
                for kind in [DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TEXTURE_CLEARTYPE_3x1] {
                    let empty = a.GetAlphaTextureBounds(kind).map(|r| r.right <= r.left);
                    let r = RECT { left: -3, top: -20, right: 40, bottom: 5 };
                    let mut v = vec![7; 43 * 25 * 3];
                    let r1 = code(a.CreateAlphaTexture(kind, &r, &mut v));
                    let r2 = code(a.CreateAlphaTexture(kind, &r, &mut v[..9]));
                    say!("  {} empty {empty:?} {r1} small {r2}", kind.0);
                }
            }
        }
        say!("turn: {}", code(f2.CreateGlyphRunAnalysis(
            &run, Some(&DWRITE_MATRIX { m11: 0.0, m12: 0.0, m21: 0.0, m22: 0.0, dx: 0.0, dy: 0.0 }), DWRITE_RENDERING_MODE(5),
            DWRITE_MEASURING_MODE_NATURAL, DWRITE_GRID_FIT_MODE_DISABLED, DWRITE_TEXT_ANTIALIAS_MODE(0), 0.0, 0.0,
        ).map(|_| ())));
        say!("colour: {}", done(&f2.TranslateColorGlyphRun(0.0, 0.0, &run, None, DWRITE_MEASURING_MODE_NATURAL, None, 0)));
        let p = f.CreateRenderingParams().unwrap();
        for (g, c, l, geo, mode) in [(1.0, 0.0, 0.0, 0, 0), (0.0, 0.0, 0.0, 0, 0), (1.0, -1.0, 0.0, 0, 0), (1.0, 0.0, 2.0, 0, 0), (1.0, 0.0, 0.0, 7, 0), (1.0, 0.0, 0.0, 0, 77)] {
            let r = IDWriteFactory::CreateCustomRenderingParams(f, g, c, l, DWRITE_PIXEL_GEOMETRY(geo), DWRITE_RENDERING_MODE(mode));
            say!("params: {}", done(&r));
        }
        for em in [6.0f32, 12.0, 19.0, 60.0, 101.0, 300.0] {
            let v: Vec<_> = (0..3).map(|m| face.GetRecommendedRenderingMode(em, 1.0, DWRITE_MEASURING_MODE(m), &p).unwrap().0).collect();
            say!("recommended at {em}: {v:?}");
        }
        let g = f.GetGdiInterop().unwrap();
        let mut font = LOGFONTW { lfHeight: -20, lfWeight: 700, ..Default::default() };
        for (to, c) in font.lfFaceName.iter_mut().zip("Nobody's".encode_utf16()) {
            *to = c;
        }
        say!("a font GDI has not: {}", done(&g.CreateFontFromLOGFONT(&font)));
        let mut back = LOGFONTW::default();
        say!("as GDI has it: {} {} {:?}", code(g.ConvertFontFaceToLOGFONT(&face, &mut back)), back.lfWeight, back.lfFaceName);
        say!("undone: {} {}", code(f.UnregisterFontFileLoader(&l)), code(f.UnregisterFontCollectionLoader(&c)));
    }
    out
}

#[test]
fn answers() {
    let (a, b) = unsafe { (interview(&theirs()), interview(&ours())) };
    for (i, (a, b)) in a.iter().zip(&b).enumerate() {
        if a != b {
            println!("{i}: theirs {a}\n    ours   {b}");
        }
    }
    assert_eq!(a, b);
}

/// What a text is, for the font fallback.
#[implement(IDWriteTextAnalysisSource)]
struct Text(Vec<u16>);
impl IDWriteTextAnalysisSource_Impl for Text_Impl {
    fn GetTextAtPosition(&self, at: u32, text: *mut *mut u16, n: *mut u32) -> Result<()> {
        let rest = self.0.get(at as usize..).unwrap_or(&[]);
        unsafe { (*text, *n) = (if rest.is_empty() { std::ptr::null_mut() } else { rest.as_ptr() as _ }, rest.len() as u32) };
        Ok(())
    }
    fn GetTextBeforePosition(&self, at: u32, text: *mut *mut u16, n: *mut u32) -> Result<()> {
        unsafe { (*text, *n) = (if at == 0 { std::ptr::null_mut() } else { self.0.as_ptr() as _ }, at) };
        Ok(())
    }
    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }
    fn GetLocaleName(&self, at: u32, n: *mut u32, name: *mut *mut u16) -> Result<()> {
        unsafe { (*n, *name) = (self.0.len() as u32 - at, w!("en-us").0 as _) };
        Ok(())
    }
    fn GetNumberSubstitution(&self, at: u32, n: *mut u32, out: OutRef<IDWriteNumberSubstitution>) -> Result<()> {
        unsafe { *n = self.0.len() as u32 - at };
        out.write(None)
    }
}

#[test]
fn fallback() {
    let mut t = Tally::default();
    let texts = [
        "plain", "\u{0395}\u{03BB}", "\u{0416}\u{0443}", "\u{05D0}\u{05D1}", "\u{0627}\u{0628}", "\u{0905}\u{0906}",
        "\u{0E01}\u{0E02}", "\u{3042}\u{3044}", "\u{4E00}\u{4E8C}", "\u{AC00}\u{AC01}", "\u{1F600}", "\u{1F600}\u{1F601}abc",
        "ab\u{4E00}", "\u{2203}", "\u{10A0}", "\u{0531}", "\u{1200}", "\u{E000}", "\u{10FFFD}", "\u{0B95}", "\u{0C05}", "\u{0D05}",
        "\u{1000}", "\u{1780}", "\u{0E81}", "\u{0F40}", "\u{13A0}", "\u{1401}",
    ];
    for f in ["Segoe UI", "Arial", "No Such Family", ""] {
        for s in texts {
            let ask = |factory: IDWriteFactory3| unsafe {
                let text: IDWriteTextAnalysisSource = Text(s.encode_utf16().collect()).into();
                let system = collection(&factory);
                let back = factory.cast::<IDWriteFactory2>().unwrap().GetSystemFontFallback().unwrap();
                let (mut n, mut font, mut scale) = (0, None, 0.0);
                back.MapCharacters(
                    &text, 0, s.encode_utf16().count() as u32, &system.cast::<IDWriteFontCollection>().unwrap(), &HSTRING::from(f),
                    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, &mut n, &mut font, &mut scale,
                )
                .unwrap();
                let name = font.map(|f: IDWriteFont| strings(&f.GetFontFamily().unwrap().GetFamilyNames().unwrap())[0].1.clone());
                (n, name, scale)
            };
            t.check("fallback", &format!("{s:?} after {f:?}"), ask(theirs()), ask(ours()));
        }
    }
    // Which font Windows picks for a script is a table of its own, and
    // ours is another; that there is one is what matters.
    t.hold(&[("fallback", 0.35)]);
}

#[test]
fn colours() {
    let (a, b) = (theirs(), ours());
    let mut t = Tally::default();
    for (k, x, y) in pairs(&collection(&a), &collection(&b)) {
        if !k.starts_with("Segoe UI Emoji | 0") {
            continue;
        }
        let letters: Vec<u32> = (0x1F600..0x1F640).chain([0x41, 0x2764]).collect();
        let ask = |f: &IDWriteFactory3, x: &IDWriteFont3| unsafe {
            let face: IDWriteFontFace = x.CreateFontFace().unwrap().into();
            let mut ids = vec![0; letters.len()];
            face.GetGlyphIndices(letters.as_ptr(), letters.len() as u32, ids.as_mut_ptr()).unwrap();
            ids.iter()
                .map(|&g| {
                    let advances = [0.0];
                    let ids = [g];
                    let run = run(&face, 20.0, &ids, &advances, false, 0);
                    let f: IDWriteFactory2 = f.cast().unwrap();
                    let e = match f.TranslateColorGlyphRun(3.0, 4.0, &run, None, DWRITE_MEASURING_MODE_NATURAL, None, 0) {
                        Ok(e) => e,
                        Err(e) => return (e.code().0, Vec::new()),
                    };
                    let mut v = Vec::new();
                    while e.MoveNext().unwrap().as_bool() {
                        let r = &*e.GetCurrentRun().unwrap();
                        let c = r.runColor;
                        v.push((*r.glyphRun.glyphIndices, r.paletteIndex, [c.r, c.g, c.b, c.a], (r.baselineOriginX, r.baselineOriginY)));
                    }
                    (0, v)
                })
                .collect::<Vec<_>>()
        };
        for ((p, q), c) in ask(&a, &x).into_iter().zip(ask(&b, &y)).zip(&letters) {
            t.check("colour runs", &format!("{c:x}"), p, q);
        }
    }
    t.hold(&[]);
}

/// A variable font put anywhere on its axes, as a web page's styles do.
/// The face's name there is not compared: theirs is the nearest one the
/// font gives, and ours the plain word for the weight.
#[test]
fn along_the_axes() {
    let (a, b) = (theirs(), ours());
    let mut t = Tally::default();
    let axis = |t: &[u8; 4], value| DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*t)), value };
    let places = [
        vec![axis(b"wght", 455.0)],
        vec![axis(b"wght", 610.0), axis(b"wdth", 83.0)],
        vec![axis(b"wght", 5000.0), axis(b"wdth", -3.0)],
        vec![axis(b"opsz", 14.0), axis(b"wght", 333.0), axis(b"zzzz", 1.0)],
    ];
    for (k, x, y) in pairs(&collection(&a), &collection(&b)) {
        if !k.contains("| 0 ") {
            continue;
        }
        for (i, place) in places.iter().enumerate() {
            for sim in [DWRITE_FONT_SIMULATIONS_NONE, DWRITE_FONT_SIMULATIONS_BOLD] {
                let at = |x: &IDWriteFont3| unsafe {
                    let f: IDWriteFontFace5 = x.CreateFontFace().unwrap().cast().unwrap();
                    if !f.HasVariations().as_bool() {
                        return None;
                    }
                    let f = f.GetFontResource().unwrap().CreateFontFace(sim, place).unwrap();
                    let mut v = vec![DWRITE_FONT_AXIS_VALUE::default(); f.GetFontAxisValueCount() as usize];
                    f.GetFontAxisValues(&mut v).unwrap();
                    let v: Vec<_> = v.iter().map(|a| (a.axisTag.0, a.value)).collect();
                    Some((f.cast::<IDWriteFontFace3>().unwrap(), v))
                };
                let (Some(p), Some(q)) = (at(&x), at(&y)) else { continue };
                let who = format!("{k} place {i} sim {}", sim.0);
                t.check("place", &who, p.1, q.1);
                let is = |f: &IDWriteFontFace3| unsafe { (f.GetWeight().0, f.GetStretch().0, f.GetStyle().0) };
                t.check("design", &who, is(&p.0), is(&q.0));
                unsafe { compare(&mut t, &who, &p.0, &q.0) };
            }
        }
    }
    t.hold(&ALLOWED);
}

/// Fonts found by their full or PostScript name, as `src: local()` is.
#[test]
fn sets() {
    let (a, b) = (theirs(), ours());
    let mut t = Tally::default();
    let (sa, sb) = unsafe { (a.GetSystemFontSet().unwrap(), b.GetSystemFontSet().unwrap()) };
    let find = |s: &IDWriteFontSet, id, name: &str, locale: &str| unsafe {
        let (n, l) = (HSTRING::from(name), HSTRING::from(locale));
        let p = DWRITE_FONT_PROPERTY { propertyId: id, propertyValue: PCWSTR(n.as_ptr()), localeName: PCWSTR(l.as_ptr()) };
        let m = s.GetMatchingFonts2(&[p]).unwrap();
        let mut v: Vec<_> = (0..m.GetFontCount())
            .filter_map(|i| {
                // Windows lists fonts it could fetch, too.
                let f = m.GetFontFaceReference(i).unwrap().CreateFontFace().ok()?;
                Some((path(&f), f.GetIndex(), f.GetSimulations().0, f.GetWeight().0))
            })
            .collect();
        v.sort();
        v
    };
    for (k, x, _) in pairs(&collection(&a), &collection(&b)) {
        for (what, id, info) in [
            ("full", DWRITE_FONT_PROPERTY_ID_FULL_NAME, DWRITE_INFORMATIONAL_STRING_FULL_NAME),
            ("postscript", DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME, DWRITE_INFORMATIONAL_STRING_POSTSCRIPT_NAME),
        ] {
            let (mut s, mut e) = (None, BOOL(0));
            unsafe { x.GetInformationalStrings(info, &mut s, &mut e).unwrap() };
            let Some(s) = s else { continue };
            for (_, name) in strings(&s).iter().take(2) {
                let name = name.to_uppercase();
                t.check(what, &format!("{k} {name}"), find(&sa, id, &name, ""), find(&sb, id, &name, ""));
            }
        }
    }
    t.hold(&[]);
}
