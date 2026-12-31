//! The same `LOGFONT`s put to Windows' GDI and to gdi32's font code.
//!
//! Two sets of fonts are asked about. The Liberation fonts Muninn's
//! stick carries (tools/fonts/fetch.py unpacks them under target/fonts)
//! are given to this process alone, for as long as it runs: nothing is
//! installed, and Windows forgets them when the test ends. And the fonts
//! this machine has, read from its fonts folder as Muninn reads the
//! laptop's. A test whose fonts are not there says so and passes.
//!
//! What must be the same is said in each test, and what may differ is
//! counted and held to a bound. Run with `--nocapture` to see the counts.

#![cfg(windows)]

use gdicheck::face::{self, Asked, Choice, Font, Listed, Metrics};
use gdicheck::one::Core;
use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

type Handle = *mut c_void;

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn CreateFontIndirectW(font: *const LogFont) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn GetTextMetricsW(dc: Handle, tm: *mut TextMetric) -> i32;
    fn GetTextFaceW(dc: Handle, room: i32, out: *mut u16) -> i32;
    fn GetCharWidth32W(dc: Handle, first: u32, last: u32, out: *mut i32) -> i32;
    fn AddFontResourceExW(path: *const u16, flags: u32, reserved: *mut c_void) -> i32;
}

/// For this process and no other, and not to be listed.
const FR_PRIVATE: u32 = 0x10;

#[repr(C)]
#[derive(Clone, Copy)]
struct LogFont {
    n: [i32; 5],
    b: [u8; 8],
    face: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TextMetric {
    n: [i32; 11],
    c: [u16; 4],
    b: [u8; 5],
}

fn log_font(a: &Asked) -> LogFont {
    let mut f = LogFont {
        n: [a.height, a.width, 0, 0, a.weight],
        b: [a.italic as u8, a.underline as u8, a.struck as u8, a.charset, 0, 0, 0, a.pitch],
        face: [0; 32],
    };
    f.face.iter_mut().zip(a.face.encode_utf16().take(31)).for_each(|(o, c)| *o = c);
    f
}

/// What Windows makes of a request: the face's name, its metrics, and
/// the widths of some characters.
struct Theirs {
    face: String,
    tm: Metrics,
    widths: Vec<i32>,
}

const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .,;:!?-()";

fn theirs(a: &Asked) -> Theirs {
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let font = CreateFontIndirectW(&log_font(a));
        let old = SelectObject(dc, font);
        let mut t = TextMetric::default();
        GetTextMetricsW(dc, &mut t);
        let mut name = [0u16; 64];
        let n = GetTextFaceW(dc, 64, name.as_mut_ptr());
        let widths = LETTERS
            .chars()
            .map(|c| {
                let mut w = 0;
                GetCharWidth32W(dc, c as u32, c as u32, &mut w);
                w
            })
            .collect();
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteDC(dc);
        Theirs {
            face: String::from_utf16_lossy(&name[..(n - 1).max(0) as usize]),
            tm: Metrics {
                height: t.n[0],
                ascent: t.n[1],
                descent: t.n[2],
                internal: t.n[3],
                external: t.n[4],
                ave: t.n[5],
                max: t.n[6],
                weight: t.n[7],
                italic: t.b[0] != 0,
                underlined: t.b[1] != 0,
                struck: t.b[2] != 0,
                pitch: t.b[3],
                charset: t.b[4],
                first: t.c[0],
                last: t.c[1],
                default: t.c[2],
                brk: t.c[3],
            },
            widths,
        }
    }
}

/// The font files of a folder, and every font in them.
struct Fonts {
    files: Vec<PathBuf>,
    listed: Vec<Listed>,
}

impl Fonts {
    fn of(folder: &Path) -> Fonts {
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let kind = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                matches!(kind.as_str(), "ttf" | "ttc" | "otf" | "otc")
            })
            .collect();
        files.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        let mut listed = Vec::new();
        for (i, path) in files.iter().enumerate() {
            let Ok(file) = std::fs::File::open(path) else { continue };
            let size = file.metadata().map_or(0, |m| m.len() as usize);
            let file = std::cell::RefCell::new(file);
            let read = |at: usize, len: usize| -> Option<Vec<u8>> {
                if at.checked_add(len)? > size {
                    return None;
                }
                let mut out = vec![0u8; len];
                let mut f = file.borrow_mut();
                f.seek(SeekFrom::Start(at as u64)).ok()?;
                f.read_exact(&mut out).ok()?;
                Some(out)
            };
            listed.extend(face::faces(&read, size, i));
        }
        Fonts { files, listed }
    }

    fn has(&self, family: &str) -> bool {
        self.listed.iter().any(|l| l.family.eq_ignore_ascii_case(family))
    }

    fn choose(&self, a: &Asked) -> Option<(Choice, &Listed)> {
        let c = face::choose(&self.listed, a)?;
        Some((c, &self.listed[c.font]))
    }

    /// The font a request comes to, as gdi32 makes it.
    fn ours(&self, a: &Asked) -> Option<Font<Vec<u8>>> {
        let (choice, l) = self.choose(a)?;
        let bytes = std::fs::read(&self.files[l.file]).ok()?;
        let core = Core::new(bytes, l.info.index, face::simulations(choice), &[], Some(&l.info))?;
        Some(Font::new(core, l, choice, a))
    }
}

fn widths(f: &mut Font<Vec<u8>>) -> Vec<i32> {
    LETTERS
        .chars()
        .map(|c| {
            let g = f.glyph(c as u32);
            f.advance(g)
        })
        .collect()
}

fn asked(face: &str, height: i32) -> Asked {
    Asked { face: face.into(), height, weight: 400, charset: face::DEFAULT_CHARSET, ..Asked::default() }
}

/// The fonts the stick carries, given to this process, or `None` where
/// they have not been fetched.
fn liberation() -> Option<Fonts> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target").join("fonts").join("Fonts");
    let fonts = Fonts::of(&folder);
    if fonts.listed.is_empty() {
        eprintln!("no fonts in {}: run tools/fonts/fetch.py", folder.display());
        return None;
    }
    static GIVEN: std::sync::Once = std::sync::Once::new();
    GIVEN.call_once(|| {
        for f in &fonts.files {
            let path: Vec<u16> = f.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").encode_utf16().chain([0]).collect();
            assert_eq!(unsafe { AddFontResourceExW(path.as_ptr(), FR_PRIVATE, std::ptr::null_mut()) }, 1, "{}", f.display());
        }
    });
    Some(fonts)
}

/// This machine's own fonts.
fn machine() -> Fonts {
    let windows = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    Fonts::of(&windows.join("Fonts"))
}

const STYLES: [(i32, bool); 4] = [(400, false), (700, false), (400, true), (700, true)];

/// A height asked as the letters' is answered with Windows' own numbers,
/// every one: the heights, the leadings, the average and the greatest
/// width, the weight, the pitch and family, and the four characters.
#[test]
fn liberation_at_a_character_height() {
    let Some(fonts) = liberation() else { return };
    let mut asked_ = 0;
    for family in ["Liberation Sans", "Liberation Serif", "Liberation Mono"] {
        for (weight, italic) in STYLES {
            // A height of zero is twelve points, and how many pixels
            // that is goes on Windows by the display's own density -
            // twenty on the machine this was written on, sixteen on a
            // screen of 96 to the inch, which Muninn's is. Not asked.
            for height in (-48..=-6).chain([-64, -100, -200]) {
                let a = Asked { weight, italic, ..asked(family, height) };
                let (w, o) = (theirs(&a), fonts.ours(&a).unwrap());
                assert_eq!(w.face, o.family, "{a:?}");
                assert_eq!(w.tm, o.at.tm, "{a:?}");
                asked_ += 1;
            }
        }
    }
    eprintln!("{asked_} fonts at a character height: every number of TEXTMETRIC as Windows has it");
}

/// A height asked as the cell's. Windows keeps the em to a sixty-fourth
/// of a pixel somewhere on its way, and a height that lands on a half
/// goes the other way now and then; no number is more than a pixel off,
/// and nine fonts in ten have every one the same.
#[test]
fn liberation_at_a_cell_height() {
    let Some(fonts) = liberation() else { return };
    let (mut asked_, mut differ) = (0, 0);
    for family in ["Liberation Sans", "Liberation Serif", "Liberation Mono"] {
        for (weight, italic) in STYLES {
            for height in 6..=72 {
                let a = Asked { weight, italic, ..asked(family, height) };
                let (w, o) = (theirs(&a), fonts.ours(&a).unwrap());
                let (w, o) = (w.tm, o.at.tm);
                asked_ += 1;
                assert!((w.height - o.height).abs() <= 1 && (w.ascent - o.ascent).abs() <= 1, "{a:?}: {w:?} and {o:?}");
                assert!((w.internal - o.internal).abs() <= 1 && (w.ave - o.ave).abs() <= 1, "{a:?}: {w:?} and {o:?}");
                differ += (w != o) as u32;
            }
        }
    }
    eprintln!("{asked_} fonts at a cell height: {differ} differ from Windows in some number, by one");
    assert!(differ * 10 <= asked_, "{differ} of {asked_}");
}

/// Widths. A fixed-pitch font's are Windows' own. A font of varying
/// widths has, on Windows, the widths its instructions for fitting
/// letters to pixels come to, and those are not run here: a letter is
/// its width scaled and rounded. Most are Windows' own, most of the rest
/// a pixel off, and none more than three (Windows' fitted widths are odd
/// in places: an exclamation mark of Arial is as wide at forty pixels as
/// at forty-eight). How many are how far off is counted and said.
#[test]
fn liberation_widths() {
    let Some(fonts) = liberation() else { return };
    let mut off = [0u32; 4];
    for family in ["Liberation Sans", "Liberation Serif", "Liberation Mono"] {
        for (weight, italic) in STYLES {
            for height in -40..=-8 {
                let a = Asked { weight, italic, ..asked(family, height) };
                let (w, mut o) = (theirs(&a), fonts.ours(&a).unwrap());
                let ours = widths(&mut o);
                if family == "Liberation Mono" {
                    assert_eq!(w.widths, ours, "{a:?}");
                    continue;
                }
                for (i, (x, y)) in w.widths.iter().zip(&ours).enumerate() {
                    assert!((x - y).abs() <= 3, "{a:?} {:?}: {x} and {y}", LETTERS.chars().nth(i));
                    off[(x - y).unsigned_abs() as usize] += 1;
                }
            }
        }
    }
    eprintln!("letters of fonts with varying widths: {} as wide as Windows fits them, {} a pixel off, {} two, {} three", off[0], off[1], off[2], off[3]);
    assert!(off[0] > 3 * (off[1] + off[2] + off[3]) && off[1] > 8 * (off[2] + off[3]), "{off:?}");
}

/// The fonts Windows comes with, where this machine has them: the same
/// numbers at a character height. Several carry their heights worked out
/// for each size (VDMX), and their widths (hdmx).
#[test]
fn this_machines_fonts() {
    let fonts = machine();
    let (mut asked_, mut letters, mut differ) = (0, 0u32, 0u32);
    for family in ["Segoe UI", "Arial", "Tahoma", "Microsoft Sans Serif", "Times New Roman", "Courier New", "Consolas", "Verdana"] {
        if !fonts.has(family) {
            eprintln!("{family} is not on this machine");
            continue;
        }
        let exact = matches!(family, "Courier New" | "Consolas");
        let (mut of, mut off) = (0u32, 0u32);
        for (weight, italic) in STYLES {
            for height in -40..=-8 {
                let a = Asked { weight, italic, ..asked(family, height) };
                let (w, mut o) = (theirs(&a), fonts.ours(&a).unwrap());
                assert_eq!(w.face, o.family, "{a:?}");
                // What Windows scaled the font from is in a field that
                // says 96 for every other font and not always for these.
                assert_eq!(w.tm, o.at.tm, "{a:?}");
                asked_ += 1;
                for (x, y) in w.widths.iter().zip(widths(&mut o)) {
                    assert!((x - y).abs() <= 3, "{a:?}: {x} and {y}");
                    of += 1;
                    off += (*x != y) as u32;
                }
            }
        }
        assert!(!exact || off == 0, "{family}: {off} widths differ");
        eprintln!("{family}: {off} of {of} widths off");
        letters += of;
        differ += off;
    }
    eprintln!("{asked_} of this machine's fonts measured as Windows measures them; {differ} of {letters} widths off");
}

/// The mapper's choices on this machine's fonts, against Windows' own.
/// A name Windows keeps a substitute for is answered by Windows with the
/// name that was asked, so those are held to its registry as it was read
/// when this was written.
#[test]
fn the_mapper_on_this_machine() {
    let fonts = machine();
    let family = |a: &Asked| fonts.choose(a).map(|c| c.1.family.clone()).unwrap_or_default();
    let mut same = 0;
    let mut hold = |a: Asked| {
        let w = theirs(&a);
        // A bitmap font of Windows' own is none of ours.
        if w.tm.pitch & 4 == 0 {
            return;
        }
        let (choice, l) = fonts.choose(&a).unwrap();
        assert_eq!(w.face, l.family, "{a:?}");
        assert_eq!(w.tm.weight, if choice.bolder { 700 } else { l.weight as i32 }, "{a:?}");
        assert_eq!(w.tm.italic, l.italic || choice.slant, "{a:?}");
        same += 1;
    };
    for name in ["Segoe UI", "Arial", "Tahoma", "Times New Roman", "Courier New", "Consolas", "Impact", "Segoe UI Semibold", "Segoe UI Light", "Lucida Console", "Arial Black"] {
        if !fonts.has(name) {
            continue;
        }
        // Not 550, which is as far from regular as from bold: Windows
        // gives the regular font upright and the bold one italic.
        for weight in [0, 100, 300, 400, 500, 600, 700, 900] {
            for italic in [false, true] {
                hold(Asked { weight, italic, ..asked(name, -20) });
            }
        }
    }
    // A name nobody has, by the kind of font asked for.
    for pitch in [0x00, 0x01, 0x02, 0x12, 0x22, 0x31, 0x41, 0x50] {
        hold(Asked { pitch, ..asked("No Such Font", -20) });
        hold(Asked { pitch, ..asked("", -20) });
    }
    // The character set before the name.
    if fonts.has("Wingdings") && fonts.has("Arial") {
        hold(Asked { charset: face::SYMBOL_CHARSET, ..asked("Arial", -20) });
        hold(Asked { charset: face::SYMBOL_CHARSET, ..asked("No Such Font", -20) });
    }
    eprintln!("{same} requests mapped as Windows maps them");
    for (name, to) in [("Helvetica", "Arial"), ("Times", "Times New Roman"), ("MS Shell Dlg", "Microsoft Sans Serif"), ("MS Shell Dlg 2", "Tahoma")] {
        if fonts.has(to) {
            assert_eq!(family(&asked(name, -11)), to, "{name}");
            // And it is that font Windows draws: the same numbers.
            let (w, o) = (theirs(&asked(name, -11)), fonts.ours(&asked(name, -11)).unwrap());
            assert_eq!(w.tm, o.at.tm, "{name}");
        }
    }
}

/// With nothing but the stick's fonts, as in the emulator: every name a
/// program takes to be there comes to the font that stands for it.
#[test]
fn the_mapper_with_only_the_sticks_fonts() {
    let Some(fonts) = liberation() else { return };
    let family = |a: &Asked| fonts.choose(a).map(|c| c.1.family.clone()).unwrap_or_default();
    for (name, to) in [
        ("Liberation Sans", "Liberation Sans"),
        ("Arial", "Liberation Sans"),
        ("Segoe UI", "Liberation Sans"),
        ("Tahoma", "Liberation Sans"),
        ("Helvetica", "Liberation Sans"),
        ("Helv", "Liberation Sans"),
        ("MS Sans Serif", "Liberation Sans"),
        ("MS Shell Dlg", "Liberation Sans"),
        ("MS Shell Dlg 2", "Liberation Sans"),
        ("System", "Liberation Sans"),
        ("Times New Roman", "Liberation Serif"),
        ("Times", "Liberation Serif"),
        ("Tms Rmn", "Liberation Serif"),
        ("MS Serif", "Liberation Serif"),
        ("Courier New", "Liberation Mono"),
        ("Courier", "Liberation Mono"),
        ("Consolas", "Liberation Mono"),
        ("Lucida Console", "Liberation Mono"),
        ("Fixedsys", "Liberation Mono"),
        ("Terminal", "Liberation Mono"),
        ("No Such Font", "Liberation Sans"),
        ("", "Liberation Sans"),
    ] {
        assert_eq!(family(&asked(name, -12)), to, "{name:?}");
    }
    assert_eq!(family(&Asked { pitch: 0x31, ..asked("No Such Font", -12) }), "Liberation Mono");
    assert_eq!(family(&Asked { pitch: 0x12, ..asked("No Such Font", -12) }), "Liberation Serif");
    // The four fonts of a family, by weight and slope; none is made up.
    for (weight, italic, style) in [(400, false, "Regular"), (550, false, "Regular"), (600, false, "Bold"), (700, true, "Bold Italic"), (0, true, "Italic")] {
        let (c, l) = fonts.choose(&Asked { weight, italic, ..asked("Arial", -12) }).unwrap();
        assert_eq!((l.style.as_str(), c.bolder, c.slant), (style, false, false), "{weight} {italic}");
    }
    // The size Chrome draws its interface at, from the font Windows says
    // messages are in: tmHeight - tmInternalLeading of -12 is 12.
    let f = fonts.ours(&asked("Segoe UI", -12)).unwrap();
    assert_eq!(f.at.tm.height - f.at.tm.internal, 12);
    // No fonts, no font.
    assert_eq!(face::choose(&[], &asked("Arial", -12)), None);
}

/// What is drawn is inside what is measured, and there is some of it: a
/// glyph's pixels lie between the font's ascent and descent, and a
/// letter's ink within a pixel of its own advance.
#[test]
fn pictures_fit_their_metrics() {
    let Some(fonts) = liberation() else { return };
    for family in ["Liberation Sans", "Liberation Serif", "Liberation Mono"] {
        for height in [-9, -12, -16, -24, -40] {
            let mut f = fonts.ours(&asked(family, height)).unwrap();
            let tm = f.at.tm;
            for c in "HxgjpQ|My0".chars() {
                let g = f.glyph(c as u32);
                let advance = f.advance(g);
                let p = f.picture(g).clone();
                assert!(p.w > 0 && p.cover.iter().any(|&v| v > 60), "{family} {height} {c:?} has no ink");
                assert!(p.top >= -tm.ascent && p.top + p.h <= tm.descent, "{family} {height} {c:?}: rows {} to {}", p.top, p.top + p.h);
                assert!(p.left >= -1 - (c == 'j') as i32 && p.left + p.w <= advance + 1, "{family} {height} {c:?}: {} to {} of {advance}", p.left, p.left + p.w);
            }
        }
    }
}
