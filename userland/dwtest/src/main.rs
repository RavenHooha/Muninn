//! DirectWrite used the way Skia uses it, and every answer checked.
//!
//! The factory through the import table and through LoadLibrary; the
//! machine's font collection, whatever is in it; and a font of this
//! program's own (font.rs), given through a loader as a browser gives one
//! from a web page: its family, glyph numbers, measurements, tables,
//! outlines and pixels, as TrueType and as CFF. The font's shapes are
//! known to the unit, so the answers are exact ones. All of them hold on
//! Windows too, with Microsoft's library.
//!
//! One line per check. The program ends with 0 when every one passed, or
//! 100 plus the number of the first that did not, after running the rest.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;

mod font;
/// memcpy and its like, which the compiler calls by name.
#[path = "../../dwrite/src/mem.rs"]
mod mem;

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::RefCell;
use core::ffi::c_void;
use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::*;
use windows_numerics::Vector2;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn WriteFile(handle: *mut c_void, buffer: *const u8, n: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, size: usize) -> *mut u8;
    fn HeapFree(heap: *mut c_void, flags: u32, block: *mut u8) -> i32;
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn GetTempPathW(room: u32, into: *mut u16) -> u32;
}

struct Heap;
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // A Windows heap block is aligned to sixteen, and nothing here
        // asks for more.
        unsafe { HeapAlloc(GetProcessHeap(), 0, l.size()) }
    }
    unsafe fn dealloc(&self, p: *mut u8, _: Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, p) };
    }
}
#[global_allocator]
static HEAP: Heap = Heap;

fn say(text: &str) {
    let mut n = 0;
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut n, core::ptr::null_mut()) };
}

#[derive(Default)]
struct Tally {
    checks: u32,
    failed: u32,
}

impl Tally {
    fn check(&mut self, ok: bool, what: &str) {
        self.checks += 1;
        if !ok && self.failed == 0 {
            self.failed = self.checks;
        }
        say(&alloc::format!("  {} {:2} {what}\n", if ok { "ok  " } else { "FAIL" }, self.checks));
    }

    /// For a value: what it was is said when it is wrong.
    fn same<T: PartialEq + core::fmt::Debug>(&mut self, got: T, want: T, what: &str) {
        if got == want {
            self.check(true, what);
        } else {
            self.check(false, &alloc::format!("{what}: got {got:?}, want {want:?}"));
        }
    }
}

// ---- what a program brings --------------------------------------------------

/// Key 0 is the TrueType font, 1 the CFF one, 2 the first cut in half.
#[implement(IDWriteFontFileLoader, IDWriteFontCollectionLoader, Agile = false)]
struct Loader;

impl IDWriteFontFileLoader_Impl for Loader_Impl {
    fn CreateStreamFromKey(&self, key: *const c_void, size: u32) -> Result<IDWriteFontFileStream> {
        if size != 1 {
            return Err(E_FAIL.into());
        }
        let key = unsafe { *(key as *const u8) };
        let mut bytes = font::font(key == 1);
        if key == 2 {
            bytes.truncate(bytes.len() / 2);
        }
        Ok(Stream(bytes).into())
    }
}

impl IDWriteFontCollectionLoader_Impl for Loader_Impl {
    fn CreateEnumeratorFromKey(
        &self, factory: Ref<IDWriteFactory>, _: *const c_void, _: u32,
    ) -> Result<IDWriteFontFileEnumerator> {
        let factory = factory.as_ref().ok_or(E_FAIL)?.clone();
        Ok(Files { loader: self.to_interface(), factory, at: RefCell::new(None) }.into())
    }
}

/// The one file of the collection.
#[implement(IDWriteFontFileEnumerator, Agile = false)]
struct Files {
    loader: IDWriteFontFileLoader,
    factory: IDWriteFactory,
    at: RefCell<Option<u8>>,
}

impl IDWriteFontFileEnumerator_Impl for Files_Impl {
    fn MoveNext(&self) -> Result<BOOL> {
        let next = self.at.borrow().map_or(0, |n| n + 1);
        *self.at.borrow_mut() = Some(next);
        Ok((next == 0).into())
    }
    fn GetCurrentFontFile(&self) -> Result<IDWriteFontFile> {
        unsafe { self.factory.CreateCustomFontFileReference(&0u8 as *const u8 as *const c_void, 1, &self.loader) }
    }
}

#[implement(IDWriteFontFileStream, Agile = false)]
struct Stream(Vec<u8>);

impl IDWriteFontFileStream_Impl for Stream_Impl {
    fn ReadFileFragment(
        &self, start: *mut *mut c_void, at: u64, size: u64, context: *mut *mut c_void,
    ) -> Result<()> {
        let end = at.checked_add(size).filter(|&e| e <= self.0.len() as u64);
        if end.is_none() {
            return Err(E_FAIL.into());
        }
        unsafe {
            *start = self.0.as_ptr().add(at as usize) as *mut c_void;
            *context = core::ptr::null_mut();
        }
        Ok(())
    }
    fn ReleaseFileFragment(&self, _: *mut c_void) {}
    fn GetFileSize(&self) -> Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn GetLastWriteTime(&self) -> Result<u64> {
        Ok(0)
    }
}

/// An outline as it arrives, in whole units.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Start(i32, i32),
    Line(i32, i32),
    Curve,
    End,
}

#[implement(ID2D1SimplifiedGeometrySink, Agile = false)]
struct Sink(Rc<RefCell<Vec<Part>>>);

fn whole(p: &Vector2) -> (i32, i32) {
    let near = |v: f32| (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32;
    (near(p.X), near(p.Y))
}

impl ID2D1SimplifiedGeometrySink_Impl for Sink_Impl {
    fn SetFillMode(&self, _: D2D1_FILL_MODE) {}
    fn SetSegmentFlags(&self, _: D2D1_PATH_SEGMENT) {}
    fn BeginFigure(&self, p: &Vector2, _: D2D1_FIGURE_BEGIN) {
        let (x, y) = whole(p);
        self.0.borrow_mut().push(Part::Start(x, y));
    }
    fn AddLines(&self, p: *const Vector2, n: u32) {
        for p in unsafe { core::slice::from_raw_parts(p, n as usize) } {
            let (x, y) = whole(p);
            self.0.borrow_mut().push(Part::Line(x, y));
        }
    }
    fn AddBeziers(&self, _: *const D2D1_BEZIER_SEGMENT, n: u32) {
        self.0.borrow_mut().extend((0..n).map(|_| Part::Curve));
    }
    fn EndFigure(&self, _: D2D1_FIGURE_END) {
        self.0.borrow_mut().push(Part::End);
    }
    fn Close(&self) -> Result<()> {
        Ok(())
    }
}

// ---- the checks -------------------------------------------------------------

fn name(s: &IDWriteLocalizedStrings) -> alloc::string::String {
    let mut text = [0u16; 64];
    match unsafe { s.GetString(0, &mut text) } {
        Ok(()) => alloc::string::String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or(&[])),
        Err(_) => alloc::string::String::new(),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn factory(t: &mut Tally) -> Option<IDWriteFactory3> {
    let f: Result<IDWriteFactory> = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) };
    t.check(f.is_ok(), "DWriteCreateFactory, through the import table");
    let f = f.ok()?;
    t.check(f.cast::<IDWriteFactory2>().is_ok(), "it is an IDWriteFactory2, as Skia needs");
    let newer = f.cast::<IDWriteFactory3>();
    t.check(newer.is_ok(), "and an IDWriteFactory3");
    let mut none = 1 as *mut c_void;
    let r = unsafe { f.query(&IDWriteTextFormat::IID, &mut none) };
    t.check(r == E_NOINTERFACE && none.is_null(), "what it is not is refused, and the pointer cleared");

    let library = unsafe { LoadLibraryA(c"DWrite.dll".as_ptr() as *const u8) };
    t.check(!library.is_null(), "LoadLibrary finds DWrite.dll");
    let create = unsafe { GetProcAddress(library, c"DWriteCreateFactory".as_ptr() as *const u8) };
    t.check(!create.is_null(), "and GetProcAddress its one function");
    if !create.is_null() {
        type Create = unsafe extern "system" fn(i32, *const GUID, *mut *mut c_void) -> HRESULT;
        let create: Create = unsafe { core::mem::transmute(create) };
        let mut p = core::ptr::null_mut();
        let r = unsafe { create(DWRITE_FACTORY_TYPE_ISOLATED.0, &IDWriteFactory::IID, &mut p) };
        t.check(r.is_ok() && !p.is_null(), "which makes a factory too");
        if !p.is_null() {
            drop(unsafe { IDWriteFactory::from_raw(p) });
        }
    }
    newer.ok()
}

/// The machine's own fonts. A disk with none has an empty collection, and
/// that is a proper answer.
fn system(t: &mut Tally, f: &IDWriteFactory3) {
    let mut c = None;
    let r = unsafe { f.cast::<IDWriteFactory>().and_then(|f| f.GetSystemFontCollection(&mut c, false)) };
    t.check(r.is_ok() && c.is_some(), "the system's font collection");
    let Some(c) = c else { return };
    let n = unsafe { c.GetFontFamilyCount() };
    say(&alloc::format!("       {n} families on this machine\n"));
    let mut good = true;
    for i in 0..n {
        let family = unsafe { c.GetFontFamily(i) };
        let face = family.and_then(|f| unsafe {
            good &= f.GetFontCount() > 0 && !name(&f.GetFamilyNames()?).is_empty();
            f.GetFont(0)?.CreateFontFace()
        });
        good &= face.is_ok_and(|f| unsafe { f.GetGlyphCount() } > 0);
    }
    t.check(good, "every family has a name and a font that opens");
    t.check(unsafe { c.GetFontFamily(n) }.is_err(), "a family past the last is refused");
    let (mut at, mut exists) = (0, BOOL(1));
    let nobody = wide("No Family Of This Name");
    let r = unsafe { c.FindFamilyName(PCWSTR(nobody.as_ptr()), &mut at, &mut exists) };
    t.check(r.is_ok() && !exists.as_bool() && at == u32::MAX, "a family that is not there is not found");
}

fn face(t: &mut Tally, f: &IDWriteFactory3, loader: &IDWriteFontFileLoader, cff: bool) {
    say(if cff { "  the font as CFF\n" } else { "  the font as TrueType\n" });
    let key = cff as u8;
    let file = unsafe { f.CreateCustomFontFileReference(&key as *const u8 as *const c_void, 1, loader) };
    t.check(file.is_ok(), "a file by our own loader");
    let Ok(file) = file else { return };
    let (mut ok, mut kind, mut is, mut n) = (BOOL(0), Default::default(), Default::default(), 0);
    let r = unsafe { file.Analyze(&mut ok, &mut kind, Some(&mut is), &mut n) };
    let want = if cff { DWRITE_FONT_FACE_TYPE_CFF } else { DWRITE_FONT_FACE_TYPE_TRUETYPE };
    t.check(r.is_ok() && ok.as_bool() && n == 1 && is == want, "Analyze: one face, of the right type");
    let make = |simulations| unsafe { f.CreateFontFace(is, &[Some(file.clone())], 0, simulations) };
    let face = make(DWRITE_FONT_SIMULATIONS_NONE);
    t.check(face.is_ok(), "a face of it");
    let Ok(face) = face else { return };

    let letters: Vec<u32> = font::LETTERS.iter().map(|l| l.0).chain([0x42]).collect();
    let mut ids = [9u16; 7];
    let r = unsafe { face.GetGlyphIndices(letters.as_ptr(), 7, ids.as_mut_ptr()) };
    t.check(r.is_ok(), "GetGlyphIndices");
    t.same(ids, [1, 2, 3, 4, 5, 3, 0], "each letter's glyph, one past U+FFFF, and 0 for one it lacks");

    let mut m = DWRITE_FONT_METRICS::default();
    unsafe { face.GetMetrics(&mut m) };
    t.same((m.designUnitsPerEm, m.ascent, m.descent, m.capHeight), (1000, 850, 250, 700), "the font's metrics");
    let all = [0u16, 1, 2, 3, 4, 5];
    let mut g = [DWRITE_GLYPH_METRICS::default(); 6];
    let r = unsafe { face.GetDesignGlyphMetrics(all.as_ptr(), 6, g.as_mut_ptr(), false) };
    t.check(r.is_ok(), "GetDesignGlyphMetrics");
    t.same(g.map(|g| g.advanceWidth as u16), font::WIDTHS, "the advance widths");
    t.same((g[0].leftSideBearing, g[0].rightSideBearing), (50, 50), "the bearings of the box");

    let (mut table, mut size, mut context, mut exists) = (core::ptr::null_mut(), 0, core::ptr::null_mut(), BOOL(0));
    let tag = |t: &[u8; 4]| u32::from_le_bytes(*t);
    let r = unsafe { face.TryGetFontTable(tag(b"head"), &mut table, &mut size, &mut context, &mut exists) };
    let magic = if r.is_ok() && exists.as_bool() && size == 54 {
        unsafe { (table as *const [u8; 4]).byte_add(12).read() }
    } else {
        [0; 4]
    };
    t.same(magic, [0x5F, 0x0F, 0x3C, 0xF5], "the head table's own bytes");
    unsafe { face.ReleaseFontTable(context) };
    let r = unsafe { face.TryGetFontTable(tag(b"nope"), &mut table, &mut size, &mut context, &mut exists) };
    t.check(r.is_ok() && !exists.as_bool(), "a table it lacks does not exist, which is no error");

    let outline = |face: &IDWriteFontFace, glyph: u16| {
        let parts = Rc::new(RefCell::new(Vec::new()));
        let sink: ID2D1SimplifiedGeometrySink = Sink(parts.clone()).into();
        let r = unsafe { face.GetGlyphRunOutline(1000.0, &glyph, None, None, 1, false, false, &sink) };
        let parts = parts.borrow().clone();
        if r.is_ok() { parts } else { Vec::new() }
    };
    use Part::*;
    let a = [
        Start(50, 0), Line(300, -700), Line(550, 0), End, //
        Start(200, -150), Line(400, -150), Line(300, -450), End,
    ];
    t.same(&outline(&face, 2)[..], &a[..], "the outline of A");
    let ring = outline(&face, 3);
    let count = |p: Part| ring.iter().filter(|q| **q == p).count();
    t.same((count(Curve), count(End)), (8, 2), "O is two rings of four curves");
    let accented = outline(&face, 5);
    t.check(
        accented.len() == 13 && accented[..8] == a && accented[8] == Start(260, -730),
        "A with an accent is A, and the accent where it belongs",
    );
    t.check(outline(&face, 1).is_empty(), "a space has no outline");

    if let Ok(bold) = make(DWRITE_FONT_SIMULATIONS_BOLD) {
        let mut w = [DWRITE_GLYPH_METRICS::default()];
        let r = unsafe { bold.GetDesignGlyphMetrics(&2, 1, w.as_mut_ptr(), false) };
        t.same((r.is_ok(), w[0].advanceWidth), (true, 620), "made bold, it is a fiftieth of an em wider");
    } else {
        t.check(false, "made bold");
    }
    pixels(t, f, &face, cff);
}

/// At twenty pixels to the em the box is eight by fourteen, on whole
/// pixels: every one of them is full, and none beside it touched. (Not
/// asked of CFF, whose small letters Microsoft's library draws a little
/// heavier than they are.)
fn pixels(t: &mut Tally, f: &IDWriteFactory3, face: &IDWriteFontFace, cff: bool) {
    let draw = |glyph: u16, grey: bool| -> Result<IDWriteGlyphRunAnalysis> {
        let run = DWRITE_GLYPH_RUN {
            fontFace: core::mem::ManuallyDrop::new(Some(face.clone())),
            fontEmSize: 20.0,
            glyphCount: 1,
            glyphIndices: &glyph,
            glyphAdvances: &0.0,
            ..Default::default()
        };
        let antialias = if grey { DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE } else { DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE };
        let a = unsafe {
            f.cast::<IDWriteFactory2>()?.CreateGlyphRunAnalysis(
                &run, None, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_DISABLED, antialias, 0.0, 0.0,
            )
        };
        drop(core::mem::ManuallyDrop::into_inner(run.fontFace));
        a
    };
    let a = draw(0, true);
    t.check(a.is_ok(), "CreateGlyphRunAnalysis");
    let Ok(a) = a else { return };
    let r = unsafe { a.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1) }.unwrap_or_default();
    if !cff {
        t.same((r.left, r.top, r.right, r.bottom), (1, -14, 9, 0), "the box's pixels at size 20");
    }
    // Asked for with a pixel to spare all round.
    let wide = windows::Win32::Foundation::RECT { left: 0, top: -15, right: 10, bottom: 1 };
    let mut v = [7u8; 160];
    let r = unsafe { a.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &wide, &mut v) };
    let right = v.iter().enumerate().all(|(i, &p)| {
        let (x, y) = (i % 10, i / 10);
        p == if (1..9).contains(&x) && (1..15).contains(&y) { 255 } else { 0 }
    });
    t.check(r.is_ok() && (right || cff), if cff { "CreateAlphaTexture" } else { "all of them full, and nothing around them" });
    let r = unsafe { a.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &wide, &mut v[..159]) };
    t.check(r.is_err_and(|e| e.code().0 as u32 == 0x8007_007A), "a buffer one short is refused");

    // A's ink is half of 500 by 700, less half of 200 by 300: 145,000
    // square units, which at this size are 58 pixels.
    let ink = |grey: bool| -> Result<(usize, usize)> {
        let a = draw(2, grey)?;
        let kind = if grey { DWRITE_TEXTURE_ALIASED_1x1 } else { DWRITE_TEXTURE_CLEARTYPE_3x1 };
        let each = if grey { 1 } else { 3 };
        let r = unsafe { a.GetAlphaTextureBounds(kind) }?;
        let mut v = alloc::vec![0u8; (r.right - r.left) as usize * (r.bottom - r.top) as usize * each];
        unsafe { a.CreateAlphaTexture(kind, &r, &mut v) }?;
        let some = v.iter().filter(|p| !matches!(p, 0 | 255)).count();
        Ok((v.iter().map(|p| *p as usize).sum::<usize>() / (255 * each), some))
    };
    for grey in [true, false] {
        let (sum, between) = ink(grey).unwrap_or_default();
        let what = if grey { "A in greys" } else { "A for a screen's three colours" };
        t.check((54..=66).contains(&sum), &alloc::format!("{what}: {sum} pixels of ink, near its 58"));
        t.check(between > 10, "with edges that are neither on nor off");
    }
}

/// A collection of our own file, as a program makes for its own fonts.
fn collection(t: &mut Tally, f: &IDWriteFactory3, loader: &IDWriteFontCollectionLoader) {
    let c = unsafe {
        f.RegisterFontCollectionLoader(loader).and_then(|_| f.CreateCustomFontCollection(loader, core::ptr::null(), 0))
    };
    t.check(c.is_ok(), "a collection by our own loader");
    let Ok(c) = c else { return };
    t.same(unsafe { c.GetFontFamilyCount() }, 1, "one family");
    let (mut at, mut exists) = (9, BOOL(0));
    let asked = wide("muninn TEST");
    let r = unsafe { c.FindFamilyName(PCWSTR(asked.as_ptr()), &mut at, &mut exists) };
    t.check(r.is_ok() && exists.as_bool() && at == 0, "found by name, in any case");
    let Ok(family) = (unsafe { c.GetFontFamily(0) }) else { return t.check(false, "the family") };
    let called = unsafe { family.GetFamilyNames() }.map(|n| name(&n)).unwrap_or_default();
    t.same(&called[..], font::FAMILY, "the family's name");
    let bold = unsafe {
        family.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
    };
    let made = bold.map(|b| unsafe { (b.GetWeight(), b.GetSimulations()) });
    t.check(
        made.is_ok_and(|b| b == (DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_SIMULATIONS_BOLD)),
        "asked for bold, it makes one",
    );
    let back = unsafe { family.GetFont(0).and_then(|x| x.CreateFontFace()).and_then(|x| c.GetFontFromFontFace(&x)) };
    t.check(back.is_ok(), "and a face leads back to its font");
    drop(family);
    t.check(unsafe { f.UnregisterFontCollectionLoader(loader) }.is_ok(), "the loader is let go");
}

fn save(path: &[u16], bytes: &[u8]) -> bool {
    unsafe {
        let file = CreateFileW(path.as_ptr(), 0x4000_0000, 0, core::ptr::null_mut(), 2, 0x80, core::ptr::null_mut());
        let mut n = 0;
        file as isize != -1
            && WriteFile(file, bytes.as_ptr(), bytes.len() as u32, &mut n, core::ptr::null_mut()) != 0
            && CloseHandle(file) != 0
            && n as usize == bytes.len()
    }
}

/// On a machine with no fonts folder - Muninn's test disk - makes one with
/// the two fonts in it, and takes it away again. Anywhere else the folder
/// is left alone.
fn installed(t: &mut Tally, f: &IDWriteFactory3) {
    let mut windows = [0u16; 300];
    let n = unsafe { GetWindowsDirectoryW(windows.as_mut_ptr(), 260) } as usize;
    let windows = &windows[..n.min(260)];
    let below = |rest: &str| -> Vec<u16> { windows.iter().copied().chain(rest.encode_utf16()).chain([0]).collect() };
    let folder = below("\\Fonts");
    let absent = |path: &[u16]| unsafe { GetFileAttributesW(path.as_ptr()) } == u32::MAX;
    if !absent(&folder) {
        return;
    }
    let made = absent(&below("")) && unsafe { CreateDirectoryW(below("").as_ptr(), core::ptr::null_mut()) } != 0;
    if unsafe { CreateDirectoryW(folder.as_ptr(), core::ptr::null_mut()) } == 0 {
        return say("  no fonts folder here, and none can be made\n");
    }
    say("  a fonts folder, made for this\n");
    let paths = [below("\\Fonts\\dwtest.ttf"), below("\\Fonts\\dwtest.otf"), below("\\Fonts\\dwtest.txt")];
    let wrote = save(&paths[0], &font::font(false)) && save(&paths[1], &font::font(true)) && save(&paths[2], b"words");
    t.check(wrote, "two fonts and a text put in it");
    let families = |check: bool| -> Option<IDWriteFontCollection> {
        let mut c = None;
        unsafe { f.cast::<IDWriteFactory>().ok()?.GetSystemFontCollection(&mut c, check) }.ok()?;
        c
    };
    t.same(families(false).map(|c| unsafe { c.GetFontFamilyCount() }), Some(0), "not looked for unless asked");
    if let Some(c) = families(true) {
        t.same(unsafe { c.GetFontFamilyCount() }, 1, "looked for, they are one family");
        let family = unsafe { c.GetFontFamily(0) };
        // Each as it is, slanted, bold, and both.
        t.same(family.as_ref().map_or(0, |f| unsafe { f.GetFontCount() }), 8, "of eight fonts");
        let all = family.is_ok_and(|f| {
            (0..8).all(|i| unsafe { f.GetFont(i).and_then(|x| x.CreateFontFace()) }.is_ok_and(|x| unsafe { x.GetGlyphCount() } == 6))
        });
        t.check(all, "and every one opens");
    } else {
        t.check(false, "the collection again");
    }
    let mut gone = paths.iter().all(|p| unsafe { DeleteFileW(p.as_ptr()) } != 0);
    gone &= unsafe { RemoveDirectoryW(folder.as_ptr()) } != 0;
    if made {
        gone &= unsafe { RemoveDirectoryW(below("").as_ptr()) } != 0;
    }
    t.check(gone, "the folder taken away");
    t.same(families(true).map(|c| unsafe { c.GetFontFamilyCount() }), Some(0), "and its fonts with it");
}

/// The font as a file on the disk, opened by its path as the system's own
/// fonts are.
fn on_disk(t: &mut Tally, f: &IDWriteFactory3) {
    say("  the font as a file\n");
    let mut path = [0u16; 300];
    let n = unsafe { GetTempPathW(260, path.as_mut_ptr()) } as usize;
    for (to, c) in path[n.min(260)..].iter_mut().zip("dwtest.ttf".encode_utf16()) {
        *to = c;
    }
    t.check(save(&path, &font::font(false)), "written to the temporary folder");
    let name = PCWSTR(path.as_ptr());
    let file = unsafe { f.CreateFontFileReference(name, None) };
    t.check(file.is_ok(), "CreateFontFileReference by its path");
    if let Ok(file) = file {
        let face = unsafe {
            f.CreateFontFace(DWRITE_FONT_FACE_TYPE_TRUETYPE, &[Some(file.clone())], 0, DWRITE_FONT_SIMULATIONS_NONE)
        };
        let width = face.map(|face| {
            let mut m = [DWRITE_GLYPH_METRICS::default()];
            let _ = unsafe { face.GetDesignGlyphMetrics(&3, 1, m.as_mut_ptr(), false) };
            m[0].advanceWidth
        });
        t.same(width.unwrap_or(0), 700, "its O is as wide as it was made");
        let written = unsafe {
            let (mut key, mut size) = (core::ptr::null_mut(), 0);
            file.GetReferenceKey(&mut key, &mut size)
                .and_then(|_| file.GetLoader()?.cast::<IDWriteLocalFontFileLoader>())
                .and_then(|l| {
                    let mut back = [0u16; 300];
                    l.GetFilePathFromKey(key, size, &mut back)?;
                    // Not when: a FAT volume may have no answer here.
                    l.GetLastWriteTimeFromKey(key, size)?;
                    // Windows writes the path in capitals.
                    let upper = |c: &u16| if (97..123).contains(c) { c - 32 } else { *c };
                    Ok(back.iter().map(upper).eq(path.iter().map(upper)))
                })
        };
        t.check(written.unwrap_or(false), "its loader leads back to the path");
    }
    t.check(unsafe { DeleteFileW(path.as_ptr()) } != 0, "and once let go, it can be deleted");
    let gone = unsafe { f.CreateFontFaceReference2(name, None, 0, DWRITE_FONT_SIMULATIONS_NONE)
        .and_then(|r| r.CreateFontFace()) };
    t.check(gone.is_err_and(|e| e.code().0 as u32 == 0x8898_5003), "then it is DWRITE_E_FILENOTFOUND");
}

fn run(t: &mut Tally) {
    let Some(f) = factory(t) else { return };
    system(t, &f);
    let loader: IDWriteFontFileLoader = Loader.into();
    t.check(unsafe { f.RegisterFontFileLoader(&loader) }.is_ok(), "a loader of our own, registered");
    t.check(unsafe { f.RegisterFontFileLoader(&loader) }.is_err(), "and not twice");
    face(t, &f, &loader, false);
    face(t, &f, &loader, true);
    let half = unsafe {
        f.CreateCustomFontFileReference(&2u8 as *const u8 as *const c_void, 1, &loader)
            .and_then(|x| f.CreateFontFace(DWRITE_FONT_FACE_TYPE_TRUETYPE, &[Some(x)], 0, DWRITE_FONT_SIMULATIONS_NONE))
    };
    t.check(half.is_err(), "half a font is refused");
    on_disk(t, &f);
    installed(t, &f);
    if let Ok(l) = loader.cast() {
        collection(t, &f, &l);
    }
    t.check(unsafe { f.UnregisterFontFileLoader(&loader) }.is_ok(), "the file loader is let go");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say("dwtest: DirectWrite, as Skia uses it\n");
    let mut t = Tally::default();
    run(&mut t);
    if t.failed == 0 {
        say(&alloc::format!("dwtest: all {} checks passed\n", t.checks));
        unsafe { ExitProcess(0) }
    }
    say("dwtest: a check failed - its FAIL line says which\n");
    unsafe { ExitProcess(100 + t.failed.min(150)) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(99) }
}
