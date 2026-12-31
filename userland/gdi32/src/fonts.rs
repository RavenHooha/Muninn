//! The machine's fonts as GDI has them: which there are, and each as it
//! has been asked for - a face of a file at a size, or, on a machine with
//! no font file at all, the kernel's own cell font.
//!
//! The files are the ones DirectWrite lists (the Windows folder's
//! `Fonts`), read by the same code: the small tables of each once, when
//! the first text is measured, and a whole file when a font of it is
//! first used. All of it is kept behind GDI's one lock (object.rs).

use crate::face::{self, Asked, Font, Listed, Metrics, Picture, Sized, Tables};
use crate::object::LogFont;
use crate::one::Core;
use crate::sfnt::{directory, find};
use crate::sys::{self, File, View};
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU64, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_glyph(ch: u32, out: *mut u8, max: u64) -> u64;
}

/// The name of the font the kernel draws its own text with, which GDI
/// draws with where there is no font file.
pub const CELL_FACE: &str = "Muninn Mono";

/// The cell font's character width and height.
pub fn cell() -> (i32, i32) {
    static CELL: AtomicU64 = AtomicU64::new(0);
    let mut v = CELL.load(Ordering::Relaxed);
    if v == 0 {
        v = unsafe { muninn_glyph('M' as u32, null_mut(), 0) };
        if v == u64::MAX {
            return (8, 16);
        }
        CELL.store(v, Ordering::Relaxed);
    }
    (v as u32 as i32, (v >> 32) as i32)
}

/// What the cell font is like. The baseline sits four fifths of the way
/// down; the rest follows from the cell.
pub fn cell_metrics() -> Metrics {
    let (w, h) = cell();
    let ascent = h * 4 / 5;
    Metrics {
        height: h,
        ascent,
        descent: h - ascent,
        ave: w,
        max: w,
        weight: 400,
        // FF_MODERN, and not an outline; the low bit would say that its
        // letters differ in width.
        pitch: 0x30,
        first: 32,
        last: 255,
        default: b'?' as u16,
        brk: b' ' as u16,
        ..Metrics::default()
    }
}

/// A font file's bytes, mapped, for as long as a font of it is kept.
#[derive(Clone)]
pub struct Bytes(Rc<View>);

impl core::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.0.at, self.0.len) }
    }
}

struct FontFile {
    /// In full, ending with a zero.
    path: Vec<u16>,
    view: Option<Bytes>,
}

/// A font as it is drawn.
pub enum Made {
    Cell,
    Outline(Box<Font<Bytes>>),
}

use alloc::boxed::Box;

/// What of a `LOGFONT` decides the font.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    n: [i32; 3],
    b: [u8; 5],
    face: [u16; 32],
}

fn key(f: &LogFont) -> Key {
    Key { n: [f.n[0], f.n[1], f.n[4]], b: [f.b[0], f.b[1], f.b[2], f.b[3], f.b[7]], face: f.face }
}

pub fn asked(f: &LogFont) -> Asked {
    let n = f.face.iter().position(|&c| c == 0).unwrap_or(f.face.len());
    Asked {
        height: f.n[0],
        width: f.n[1],
        weight: f.n[4],
        italic: f.b[0] != 0,
        underline: f.b[1] != 0,
        struck: f.b[2] != 0,
        charset: f.b[3],
        pitch: f.b[7],
        face: String::from_utf16_lossy(&f.face[..n]),
    }
}

pub struct Fonts {
    looked: bool,
    files: Vec<FontFile>,
    listed: Vec<Listed>,
    made: Vec<(Key, Made)>,
    /// The cell font's characters, asked of the kernel once each.
    cells: BTreeMap<u16, Picture>,
}

/// How many fonts are kept as asked for before the oldest go: more than a
/// program has in use at once.
const KEPT: usize = 64;

impl Fonts {
    pub const fn new() -> Fonts {
        Fonts { looked: false, files: Vec::new(), listed: Vec::new(), made: Vec::new(), cells: BTreeMap::new() }
    }

    /// Every font of the machine, read on the first call. Empty where
    /// there is no font file that can be read.
    pub fn listed(&mut self) -> &[Listed] {
        if !self.looked {
            self.looked = true;
            for l in sys::system_fonts() {
                let Ok(file) = File::open(&l.path) else { continue };
                let size = file.size();
                // A table is asked for more than once, by the code that
                // names the font and by this.
                let had: RefCell<Vec<(usize, Vec<u8>)>> = RefCell::new(Vec::new());
                let read = |at: usize, len: usize| -> Option<Vec<u8>> {
                    let found = had.borrow().iter().find(|h| h.0 <= at && at + len <= h.0 + h.1.len()).map(|h| h.1[at - h.0..at - h.0 + len].to_vec());
                    found.or_else(|| {
                        let v = file.read(at, len)?;
                        had.borrow_mut().push((at, v.clone()));
                        Some(v)
                    })
                };
                let at = self.files.len();
                let found = face::faces(&read, size, at);
                if !found.is_empty() {
                    self.listed.extend(found);
                    self.files.push(FontFile { path: l.path, view: None });
                }
            }
        }
        &self.listed
    }

    /// Whether there is any font but the cell font.
    pub fn any(&mut self) -> bool {
        !self.listed().is_empty()
    }

    fn bytes(&mut self, file: usize) -> Option<Bytes> {
        let f = self.files.get_mut(file)?;
        if f.view.is_none() {
            f.view = File::open(&f.path).ok().and_then(|f| f.map()).map(|v| Bytes(Rc::new(v)));
        }
        f.view.clone()
    }

    /// One of a file's tables, whole, for a font that is only being
    /// listed and whose file is not otherwise read.
    fn table(&self, l: &Listed, tag: &[u8; 4]) -> Vec<u8> {
        let read = || {
            let file = File::open(&self.files.get(l.file)?.path).ok()?;
            let read = |at: usize, len: usize| file.read(at, len);
            let t = find(&directory(&read, file.size(), l.info.index)?, tag)?;
            file.read(t.at, t.len.min(1 << 20))
        };
        read().unwrap_or_default()
    }

    /// The font a `LOGFONT` comes to, made on the first asking: its place
    /// among those kept, good until the next is asked for.
    pub fn real(&mut self, f: &LogFont) -> usize {
        let k = key(f);
        if let Some(i) = self.made.iter().position(|m| m.0 == k) {
            return i;
        }
        if self.made.len() >= KEPT {
            self.made.drain(..KEPT / 2);
        }
        let made = self.make(&asked(f));
        self.made.push((k, made));
        self.made.len() - 1
    }

    fn make(&mut self, a: &Asked) -> Made {
        self.listed();
        // A file that will not open after all, or is not the font its
        // small tables said, is struck off and the mapper asked again.
        loop {
            let Some(choice) = face::choose(&self.listed, a) else { return Made::Cell };
            let l = self.listed[choice.font].clone();
            let core = self.bytes(l.file).and_then(|b| Core::new(b, l.info.index, face::simulations(choice), &[], Some(&l.info)));
            match core {
                Some(core) => return Made::Outline(Box::new(Font::new(core, &l, choice, a))),
                None => self.listed.retain(|o| o.file != l.file || o.info.index != l.info.index),
            }
        }
    }

    pub fn font(&mut self, i: usize) -> Option<&mut Font<Bytes>> {
        match self.made.get_mut(i) {
            Some((_, Made::Outline(f))) => Some(f),
            _ => None,
        }
    }

    pub fn metrics(&self, i: usize) -> Metrics {
        match self.made.get(i) {
            Some((_, Made::Outline(f))) => f.at.tm,
            _ => cell_metrics(),
        }
    }

    /// The family's name as the file has it.
    pub fn family(&self, i: usize) -> &str {
        match self.made.get(i) {
            Some((_, Made::Outline(f))) => &f.family,
            _ => CELL_FACE,
        }
    }

    /// The glyph for a character. The cell font has none to number, and
    /// its characters stand for themselves.
    pub fn glyph(&self, i: usize, c: u32) -> u16 {
        match self.made.get(i) {
            Some((_, Made::Outline(f))) => f.glyph(c),
            _ => u16::try_from(c).unwrap_or(b'?' as u16),
        }
    }

    pub fn advance(&mut self, i: usize, glyph: u16) -> i32 {
        match self.made.get_mut(i) {
            Some((_, Made::Outline(f))) => f.advance(glyph),
            _ => cell().0,
        }
    }

    /// The glyph's pixels, drawn on the first asking.
    pub fn picture(&mut self, i: usize, glyph: u16) -> &Picture {
        match self.made.get_mut(i) {
            Some((_, Made::Outline(f))) => f.picture(glyph),
            _ => self.cells.entry(glyph).or_insert_with(|| {
                let (w, h) = cell();
                let mut cover = alloc::vec![0u8; (w * h) as usize];
                let size = unsafe { muninn_glyph(glyph as u32, cover.as_mut_ptr(), cover.len() as u64) };
                // A character is as wide as its cell and not as high: the
                // gap to the next line is under it.
                if size == u64::MAX || size as u32 != w as u32 {
                    cover.fill(0);
                }
                Picture { left: 0, top: -cell_metrics().ascent, w, h, cover }
            }),
        }
    }

    /// The fonts to list for a name: every font of that family, or with
    /// no name one font of each family. Each with its measurements at
    /// the size Windows lists fonts at, thirty-two pixels to the em.
    pub fn listing(&mut self, name: &str) -> Vec<(Listed, Sized, Vec<u8>)> {
        self.listed();
        let name = name.to_lowercase();
        let mut seen: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for l in &self.listed {
            if name.is_empty() {
                // The family's regular font stands for it, where it has
                // one, and that is listed first (family.rs).
                if seen.contains(&l.family.as_str()) {
                    continue;
                }
                seen.push(&l.family);
            } else if !l.answers(&name) {
                continue;
            }
            let a = Asked { height: -32, weight: l.weight as i32, italic: l.italic, charset: face::DEFAULT_CHARSET, ..Asked::default() };
            // The heights a font carries are for its design as it is in
            // the file, which a font with axes to move along is not
            // asked for.
            let vdmx = if l.info.at.is_empty() { self.table(l, b"VDMX") } else { Vec::new() };
            let tables = Tables { head: &l.small.0, hhea: &l.small.1, os2: &l.small.2, vdmx: &vdmx };
            let choice = face::Choice { font: 0, bolder: false, slant: false };
            out.push((l.clone(), face::sized(&tables, l, choice, &a), l.small.2.clone()));
        }
        out
    }
}
