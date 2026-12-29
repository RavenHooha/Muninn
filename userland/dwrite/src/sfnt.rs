//! Reading an OpenType font file: which tables it has, and what the small
//! ones say.
//!
//! A font is somebody else's data - a page on the web can send one - so
//! nothing here trusts a number it reads. Every access goes through
//! `u16at` and its relations, which answer `None` past the end, and every
//! loop is bounded by the size of the table it walks and not by a count
//! the table gives. A font missing something it needs is refused by
//! `Font::parse`; one that is wrong further in gives empty glyphs, or the
//! metrics its headers give, and never a read outside the file.
//!
//! Formats are from the OpenType specification (Microsoft and Adobe,
//! published); nothing here is from another implementation.

use alloc::vec::Vec;

pub type Tag = [u8; 4];

pub fn u8at(d: &[u8], at: usize) -> Option<u8> {
    d.get(at).copied()
}

pub fn u16at(d: &[u8], at: usize) -> Option<u16> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

pub fn i16at(d: &[u8], at: usize) -> Option<i16> {
    u16at(d, at).map(|v| v as i16)
}

pub fn u32at(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// A 16.16 fixed-point number.
pub fn fixed(d: &[u8], at: usize) -> Option<f32> {
    Some(u32at(d, at)? as i32 as f32 / 65536.0)
}

/// A 2.14 fixed-point number.
pub fn f2dot14(d: &[u8], at: usize) -> Option<f32> {
    Some(i16at(d, at)? as f32 / 16384.0)
}

/// The rest of `d` from `at`, empty when `at` is past the end.
pub fn from(d: &[u8], at: usize) -> &[u8] {
    d.get(at..).unwrap_or(&[])
}

// ---- the file ---------------------------------------------------------------

/// Where a table is in its file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Table {
    pub tag: Tag,
    pub at: usize,
    pub len: usize,
}

/// What a file is, as IDWriteFontFile::Analyze tells it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileKind {
    TrueType,
    Cff,
    Collection,
}

/// Reads `len` bytes at `at`, or `None`. A file on disk and a font in
/// memory are read through the same code this way, and building the
/// system collection reads a few kilobytes of each file and not all of it.
pub type Read<'a> = &'a dyn Fn(usize, usize) -> Option<Vec<u8>>;

/// The kind of file this is and how many faces it holds, or `None` if it
/// is not a font at all.
pub fn analyze(read: Read, size: usize) -> Option<(FileKind, u32)> {
    let head = read(0, 12)?;
    match &head[..4] {
        b"ttcf" => {
            let n = u32at(&head, 8)?;
            // Each face has an offset in the header, so a count that does
            // not fit in the file is a lie.
            if n == 0 || (n as usize).checked_mul(4)?.checked_add(12)? > size {
                return None;
            }
            directory(read, size, 0)?;
            Some((FileKind::Collection, n))
        }
        b"OTTO" => directory(read, size, 0).map(|_| (FileKind::Cff, 1)),
        [0, 1, 0, 0] | b"true" => directory(read, size, 0).map(|_| (FileKind::TrueType, 1)),
        _ => None,
    }
}

/// The table directory of face `index`. A table that runs past the end of
/// the file is left out, as if the font did not have it.
pub fn directory(read: Read, size: usize, index: u32) -> Option<Vec<Table>> {
    let head = read(0, 12)?;
    let start = if &head[..4] == b"ttcf" {
        if index >= u32at(&head, 8)? {
            return None;
        }
        let slot = read((index as usize).checked_mul(4)?.checked_add(12)?, 4)?;
        u32at(&slot, 0)? as usize
    } else if index == 0 {
        0
    } else {
        return None;
    };
    let head = read(start, 12)?;
    if !matches!(&head[..4], [0, 1, 0, 0] | b"true" | b"OTTO") {
        return None;
    }
    let n = u16at(&head, 4)? as usize;
    let list = read(start.checked_add(12)?, n * 16)?;
    let mut out = Vec::with_capacity(n);
    for e in list.chunks_exact(16) {
        let (at, len) = (u32at(e, 8)? as usize, u32at(e, 12)? as usize);
        if at.checked_add(len).is_some_and(|end| end <= size) {
            out.push(Table { tag: [e[0], e[1], e[2], e[3]], at, len });
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// The first table with this tag.
pub fn find(tables: &[Table], tag: &Tag) -> Option<Table> {
    tables.iter().find(|t| &t.tag == tag).copied()
}

/// `read` for a font that is already in memory.
pub fn reader(data: &[u8]) -> impl Fn(usize, usize) -> Option<Vec<u8>> + '_ {
    move |at, len| data.get(at..at.checked_add(len)?).map(Vec::from)
}

// ---- a face -----------------------------------------------------------------

/// What draws the glyphs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outlines {
    TrueType,
    Cff,
    /// Pictures only (an emoji font of bitmaps): every outline is empty.
    None,
}

/// The font-wide measurements, in design units, as DWRITE_FONT_METRICS
/// and DWRITE_FONT_METRICS1 have them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub units: u16,
    pub ascent: u16,
    pub descent: u16,
    pub line_gap: i16,
    pub cap_height: u16,
    pub x_height: u16,
    pub underline_position: i16,
    pub underline_thickness: u16,
    pub strike_position: i16,
    pub strike_thickness: u16,
    /// Left, top, right and bottom of a box every glyph is inside.
    pub bounds: [i16; 4],
    /// Position x and y, size x and y.
    pub subscript: [i16; 4],
    pub superscript: [i16; 4],
    pub typographic: bool,
}

/// The parts of a glyph's metrics that are not in its outline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Advance {
    pub width: u16,
    pub left: i16,
    pub height: u16,
}

/// One face, read as far as every question about it needs: the tables and
/// the numbers in the fixed-size ones. It holds places in the file and
/// not the file, and the file is passed to what needs it.
#[derive(Clone, Debug)]
pub struct Font {
    pub tables: Vec<Table>,
    pub outlines: Outlines,
    pub units: u16,
    pub glyphs: u16,
    pub long_loca: bool,
    h_metrics: usize,
    v_metrics: usize,
    cmap: Option<Cmap>,
    /// Whether its character map is a symbol font's own.
    symbol_map: bool,
    /// Whether it is one of pictures and signs, however it is mapped.
    pub symbol: bool,
    pub fixed_pitch: bool,
    pub metrics: Metrics,
    /// Where vertical text hangs its glyphs from, and how far a glyph
    /// without vertical metrics of its own moves down.
    pub vertical_origin: i16,
    pub vertical_advance: u16,
}

/// The one table of a font's `cmap` that is used.
#[derive(Clone, Copy, Debug)]
struct Cmap {
    at: usize,
    format: u16,
}

impl Font {
    /// Reads face `index` of `data`, or `None` if it is not a font this
    /// library can draw.
    pub fn parse(data: &[u8], index: u32) -> Option<Font> {
        let tables = directory(&reader(data), data.len(), index)?;
        let get = |tag: &Tag| find(&tables, tag).and_then(|t| data.get(t.at..t.at + t.len));
        let head = get(b"head")?;
        let units = u16at(head, 18)?;
        if !(16..=16384).contains(&units) {
            return None;
        }
        let maxp = get(b"maxp")?;
        let glyphs = u16at(maxp, 4)?;
        let hhea = get(b"hhea")?;
        let hmtx = get(b"hmtx")?;
        let h_metrics = (u16at(hhea, 34)? as usize).min(hmtx.len() / 4);
        if h_metrics == 0 || glyphs == 0 {
            return None;
        }
        let outlines = if get(b"glyf").is_some() && get(b"loca").is_some() {
            Outlines::TrueType
        } else if get(b"CFF ").is_some() {
            Outlines::Cff
        } else if get(b"CBDT").is_some() || get(b"sbix").is_some() || get(b"EBDT").is_some() {
            Outlines::None
        } else {
            // CFF2 among them: its outlines are not read here.
            return None;
        };
        let v_metrics = match (get(b"vhea"), get(b"vmtx")) {
            (Some(vhea), Some(vmtx)) => (u16at(vhea, 34).unwrap_or(0) as usize).min(vmtx.len() / 4),
            _ => 0,
        };
        let (cmap, symbol_cmap) = choose_cmap(&tables, data);
        let os2 = get(b"OS/2").unwrap_or(&[]);
        let post = get(b"post").unwrap_or(&[]);
        let mut font = Font {
            outlines,
            units,
            glyphs,
            long_loca: u16at(head, 50)? != 0,
            h_metrics,
            v_metrics,
            cmap,
            symbol_map: symbol_cmap,
            symbol: symbol_cmap || is_symbol(os2),
            fixed_pitch: u32at(post, 12).unwrap_or(0) != 0,
            metrics: Metrics::default(),
            vertical_origin: 0,
            vertical_advance: 0,
            tables,
        };
        font.measure(data, head, hhea, os2, post);
        Some(font)
    }

    pub fn table<'a>(&self, data: &'a [u8], tag: &Tag) -> Option<&'a [u8]> {
        let t = find(&self.tables, tag)?;
        data.get(t.at..t.at + t.len)
    }

    /// The font-wide metrics. Two sets of heights live in a font for
    /// historical reasons - Windows' own in OS/2 and the Macintosh's in
    /// `hhea` - and a flag in OS/2 asks for a third, the typographic ones.
    /// Which is used, and how the line gap is worked out, was held to
    /// Windows' DirectWrite over its own fonts (tools/dwritecheck).
    fn measure(&mut self, data: &[u8], head: &[u8], hhea: &[u8], os2: &[u8], post: &[u8]) {
        let (asc, desc, gap) =
            (i16at(hhea, 4).unwrap_or(0), i16at(hhea, 6).unwrap_or(0), i16at(hhea, 8).unwrap_or(0));
        let version = u16at(os2, 0).unwrap_or(0);
        let mut m = Metrics { units: self.units, ..Metrics::default() };
        // USE_TYPO_METRICS came with version 4 of the table; Cambria Math
        // sets it in version 3, and DirectWrite obeys it there.
        m.typographic = u16at(os2, 62).unwrap_or(0) & 0x80 != 0;
        let typo = (i16at(os2, 68), i16at(os2, 70), i16at(os2, 72));
        let win = (u16at(os2, 74), u16at(os2, 76));
        let clip = |v: i32| v.clamp(0, u16::MAX as i32) as u16;
        match (m.typographic, typo, win) {
            (true, (Some(a), Some(d), Some(g)), _) => {
                (m.ascent, m.descent, m.line_gap) = (clip(a as i32), clip(-(d as i32)), g);
            }
            (_, _, (Some(a), Some(d))) if a != 0 || d != 0 => {
                // The Macintosh line, less what Windows' heights already
                // cover of it.
                let mac = asc as i32 - desc as i32 + gap as i32;
                let gap = (mac - (a as i32 + d as i32)).clamp(0, i16::MAX as i32);
                (m.ascent, m.descent, m.line_gap) = (a, d, gap as i16);
            }
            _ => (m.ascent, m.descent, m.line_gap) = (clip(asc as i32), clip(-(desc as i32)), gap.max(0)),
        }
        m.underline_position = i16at(post, 8).unwrap_or(0);
        m.underline_thickness = i16at(post, 10).unwrap_or(0).max(0) as u16;
        m.strike_thickness = i16at(os2, 26).unwrap_or(0).max(0) as u16;
        m.strike_position = i16at(os2, 28).unwrap_or(0);
        let at = |n: usize| i16at(head, n).unwrap_or(0);
        m.bounds = [at(36), at(42), at(40), at(38)];
        let os = |n: usize| i16at(os2, n).unwrap_or(0);
        // Below the line is a positive number in the font, and a negative
        // one here.
        m.subscript = [os(14), os(16).saturating_neg(), os(10), os(12)];
        m.superscript = [os(22), os(24), os(18), os(20)];
        if version >= 2 {
            m.x_height = i16at(os2, 86).unwrap_or(0).max(0) as u16;
            m.cap_height = i16at(os2, 88).unwrap_or(0).max(0) as u16;
        }
        // A font that gives no thickness still wants a line drawn.
        for t in [&mut m.underline_thickness, &mut m.strike_thickness] {
            if *t == 0 {
                *t = self.units / 14;
            }
        }
        if self.symbol_map && version < 2 {
            // An x there is some picture, so these are a text font's.
            m.x_height = self.units / 2;
            m.cap_height = (self.units as u32 * 7 / 10) as u16;
        }
        self.metrics = m;
        // A font without them is measured: the tops of an x and an H.
        if m.x_height == 0 {
            self.metrics.x_height = self.top_of(data, 'x').unwrap_or(0);
        }
        if m.cap_height == 0 {
            self.metrics.cap_height = self.top_of(data, 'H').unwrap_or(0);
        }
        // Vertical text hangs from the typographic ascender.
        let (a, d) = match typo {
            (Some(a), Some(d), _) if a != 0 || d != 0 => (a as i32, d as i32),
            _ => (asc as i32, desc as i32),
        };
        self.vertical_origin = a as i16;
        // Wingdings gives its descent without the sign.
        self.vertical_advance = clip(a + d.abs());
    }

    fn top_of(&self, data: &[u8], c: char) -> Option<u16> {
        let glyph = self.glyph(data, c as u32);
        if glyph == 0 {
            return None;
        }
        let b = crate::outline::glyph(self, data, glyph, &[]).bounds()?;
        Some(b[3].clamp(0.0, 32767.0) as u16)
    }

    /// A glyph's advance width and left bearing, and its advance down the
    /// page. One the font does not have is measured as glyph 0, which is
    /// what is drawn for it.
    pub fn advance(&self, data: &[u8], glyph: u16) -> Advance {
        let g = if glyph < self.glyphs { glyph as usize } else { 0 };
        let (width, left) = pair(self.table(data, b"hmtx").unwrap_or(&[]), self.h_metrics, g);
        let height = if self.v_metrics > 0 {
            pair(self.table(data, b"vmtx").unwrap_or(&[]), self.v_metrics, g).0
        } else {
            self.vertical_advance
        };
        Advance { width, left, height }
    }

    /// The top bearing from `vmtx`, for a font that has one.
    pub fn top_bearing(&self, data: &[u8], glyph: u16) -> Option<i16> {
        if self.v_metrics == 0 {
            return None;
        }
        let g = if glyph < self.glyphs { glyph as usize } else { 0 };
        Some(pair(self.table(data, b"vmtx")?, self.v_metrics, g).1)
    }

    // ---- characters ---------------------------------------------------------

    /// The glyph for a character, 0 when the font has none. A symbol font
    /// (Wingdings) keeps its pictures at U+F020 to U+F0FF and is asked for
    /// them as plain letters, so both work.
    pub fn glyph(&self, data: &[u8], c: u32) -> u16 {
        let Some(map) = self.cmap else { return 0 };
        let d = from(data, map.at);
        let mut g = lookup(d, map.format, c);
        if g == 0 && self.symbol_map && c <= 0xFF {
            g = lookup(d, map.format, 0xF000 + c);
        }
        if g < self.glyphs { g } else { 0 }
    }

    /// Every character the font has, as sorted ranges that do not touch.
    pub fn ranges(&self, data: &[u8]) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        let Some(map) = self.cmap else { return out };
        let d = from(data, map.at);
        if self.symbol_map {
            for c in 0..=0xFF {
                add(&mut out, c, self.glyph(data, c) != 0);
            }
        }
        // `next` only rises, so however many overlapping segments a
        // hostile table lists, no character is looked at twice.
        let mut next = if self.symbol_map { 0x100 } else { 0 };
        for (first, last) in segments(d, map.format) {
            let last = last.min(0x10FFFF);
            for c in first.max(next)..=last {
                add(&mut out, c, self.glyph(data, c) != 0);
            }
            next = next.max(last.saturating_add(1));
        }
        out
    }
}

/// Entry `g` of an `hmtx` or `vmtx`: `n` pairs of advance and bearing,
/// then bearings alone that share the last advance.
fn pair(table: &[u8], n: usize, g: usize) -> (u16, i16) {
    let i = g.min(n.saturating_sub(1));
    let advance = u16at(table, i * 4).unwrap_or(0);
    let bearing = if g < n { i16at(table, g * 4 + 2) } else { i16at(table, n * 4 + (g - n) * 2) };
    (advance, bearing.unwrap_or(0))
}

/// Whether the font's PANOSE numbers say it is one of symbols.
fn is_symbol(os2: &[u8]) -> bool {
    u8at(os2, 32) == Some(5)
}

fn add(out: &mut Vec<(u32, u32)>, c: u32, has: bool) {
    if !has {
        return;
    }
    match out.last_mut() {
        Some(r) if r.1 + 1 == c => r.1 = c,
        _ => out.push((c, c)),
    }
}

/// The best character map: full Unicode, then the basic plane, then a
/// symbol font's own. The second answer is whether it was that last.
fn choose_cmap(tables: &[Table], data: &[u8]) -> (Option<Cmap>, bool) {
    let none = (None, false);
    let Some(t) = find(tables, b"cmap") else { return none };
    let Some(d) = data.get(t.at..t.at + t.len) else { return none };
    let mut best: Option<(u32, usize, u16, bool)> = None;
    for i in 0..u16at(d, 2).unwrap_or(0) as usize {
        let e = 4 + i * 8;
        let (Some(platform), Some(encoding), Some(at)) = (u16at(d, e), u16at(d, e + 2), u32at(d, e + 4)) else {
            break;
        };
        let Some(format) = u16at(d, at as usize) else { continue };
        if !matches!(format, 0 | 2 | 4 | 6 | 10 | 12 | 13) {
            continue;
        }
        let rank = match (platform, encoding) {
            (3, 10) => 6,
            (0, 4 | 6) => 5,
            (3, 1) => 4,
            (0, 0..=3) => 3,
            (3, 0) => 2,
            (1, 0) => 1,
            _ => continue,
        };
        if format == 2 || best.is_some_and(|b| b.0 >= rank) {
            continue;
        }
        best = Some((rank, t.at + at as usize, format, (platform, encoding) == (3, 0)));
    }
    match best {
        Some((_, at, format, symbol)) => (Some(Cmap { at, format }), symbol),
        None => none,
    }
}

/// The glyph `c` has in a character map, `d` starting at the map and
/// running to the end of the file.
fn lookup(d: &[u8], format: u16, c: u32) -> u16 {
    let found = match format {
        0 => (c < 256).then(|| u8at(d, 6 + c as usize).map(u16::from)).flatten(),
        4 => format4(d, c),
        6 => {
            let first = u16at(d, 6).unwrap_or(0) as u32;
            let n = u16at(d, 8).unwrap_or(0) as u32;
            (c >= first && c - first < n).then(|| u16at(d, 10 + (c - first) as usize * 2)).flatten()
        }
        10 => {
            let first = u32at(d, 12).unwrap_or(0);
            let n = u32at(d, 16).unwrap_or(0);
            (c >= first && c - first < n).then(|| u16at(d, 20 + (c - first) as usize * 2)).flatten()
        }
        12 | 13 => groups(d, format, c),
        _ => None,
    };
    found.unwrap_or(0)
}

/// Format 4: segments of the basic plane, sorted by their last character.
fn format4(d: &[u8], c: u32) -> Option<u16> {
    let c = u16::try_from(c).ok()?;
    let n = u16at(d, 6)? as usize / 2;
    let (mut low, mut high) = (0, n);
    while low < high {
        let mid = (low + high) / 2;
        if u16at(d, 14 + mid * 2)? < c { low = mid + 1 } else { high = mid }
    }
    if low == n {
        return None;
    }
    let start = u16at(d, 16 + n * 2 + low * 2)?;
    if c < start {
        return None;
    }
    let delta = u16at(d, 16 + n * 4 + low * 2)?;
    let at = 16 + n * 6 + low * 2;
    match u16at(d, at)? {
        0 => Some(c.wrapping_add(delta)),
        // The offset is from the word it was read from, into the glyph
        // list behind.
        offset => match u16at(d, at + offset as usize + (c - start) as usize * 2)? {
            0 => None,
            g => Some(g.wrapping_add(delta)),
        },
    }
}

/// Formats 12 and 13: groups of characters over all of Unicode.
fn groups(d: &[u8], format: u16, c: u32) -> Option<u16> {
    let n = u32at(d, 12)? as usize;
    let (mut low, mut high) = (0, n.min(d.len() / 12));
    while low < high {
        let mid = (low + high) / 2;
        let e = 16 + mid * 12;
        let (first, last) = (u32at(d, e)?, u32at(d, e + 4)?);
        if c < first {
            high = mid;
        } else if c > last {
            low = mid + 1;
        } else {
            let g = u32at(d, e + 8)?;
            let g = if format == 12 { g.checked_add(c - first)? } else { g };
            return u16::try_from(g).ok();
        }
    }
    None
}

/// The runs of characters a map covers, for enumerating them.
fn segments(d: &[u8], format: u16) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    match format {
        0 => out.push((0, 255)),
        4 => {
            let n = u16at(d, 6).unwrap_or(0) as usize / 2;
            for i in 0..n {
                let (Some(last), Some(first)) = (u16at(d, 14 + i * 2), u16at(d, 16 + n * 2 + i * 2)) else {
                    break;
                };
                if first <= last {
                    out.push((first as u32, last as u32));
                }
            }
        }
        6 => {
            let (first, n) = (u16at(d, 6).unwrap_or(0) as u32, u16at(d, 8).unwrap_or(0) as u32);
            if n > 0 {
                out.push((first, first + n - 1));
            }
        }
        10 => {
            let (first, n) = (u32at(d, 12).unwrap_or(0), u32at(d, 16).unwrap_or(0));
            if n > 0 {
                out.push((first, first.saturating_add(n - 1)));
            }
        }
        12 | 13 => {
            let n = (u32at(d, 12).unwrap_or(0) as usize).min(d.len() / 12);
            for i in 0..n {
                let (Some(first), Some(last)) = (u32at(d, 16 + i * 12), u32at(d, 20 + i * 12)) else { break };
                if first <= last {
                    out.push((first, last));
                }
            }
        }
        _ => {}
    }
    out
}

// ---- fvar, for the axes -----------------------------------------------------

/// One axis of a variable font, in the units its designer gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub tag: Tag,
    pub min: f32,
    pub default: f32,
    pub max: f32,
    pub hidden: bool,
    /// Where in the `name` table the axis is named.
    pub name: u16,
}

/// A design the font's maker gave a name: "Bold Condensed".
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub name: u16,
    /// Its PostScript name, 0xFFFF when it is not given one.
    pub postscript: u16,
    pub at: Vec<f32>,
}

/// More axes than any font has (the most known is 19), and few enough
/// that a font claiming thousands cannot make each glyph cost millions.
pub const MOST_AXES: usize = 64;

/// The axes in an `fvar`, empty when there is something wrong with it.
pub fn axes(fvar: &[u8]) -> Vec<Axis> {
    read_axes(fvar).unwrap_or_default()
}

fn read_axes(d: &[u8]) -> Option<Vec<Axis>> {
    let at = u16at(d, 4)? as usize;
    let n = u16at(d, 8)? as usize;
    let size = u16at(d, 10)? as usize;
    if size < 20 || n > MOST_AXES {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..n {
        let e = at + i * size;
        let a = Axis {
            tag: d.get(e..e + 4)?.try_into().ok()?,
            min: fixed(d, e + 4)?,
            default: fixed(d, e + 8)?,
            max: fixed(d, e + 12)?,
            hidden: u16at(d, e + 16)? & 1 != 0,
            name: u16at(d, e + 18)?,
        };
        if a.min > a.default || a.default > a.max {
            return None;
        }
        out.push(a);
    }
    Some(out)
}

pub fn instances(d: &[u8], axes: usize) -> Vec<Instance> {
    let mut out = Vec::new();
    let read = |n| u16at(d, n).unwrap_or(0) as usize;
    let (at, size) = (read(4) + axes * read(10), read(14));
    if size < 4 + axes * 4 {
        return out;
    }
    for i in 0..read(12) {
        let e = at + i * size;
        let coordinates: Option<Vec<f32>> = (0..axes).map(|a| fixed(d, e + 4 + a * 4)).collect();
        match (u16at(d, e), coordinates) {
            (Some(name), Some(at)) => {
                let postscript = if size >= 6 + axes * 4 { u16at(d, e + 4 + axes * 4) } else { None };
                out.push(Instance { name, postscript: postscript.unwrap_or(0xFFFF), at });
            }
            _ => break,
        }
    }
    out
}

// ---- colour -----------------------------------------------------------------

/// The layers of a colour glyph (`COLR` version 0): a glyph and a palette
/// entry each, bottom first. Empty for a glyph without colour.
pub fn layers(colr: &[u8], glyph: u16) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    let n = u16at(colr, 2).unwrap_or(0) as usize;
    let (bases, list) = (u32at(colr, 4).unwrap_or(0) as usize, u32at(colr, 8).unwrap_or(0) as usize);
    let (mut low, mut high) = (0, n);
    while low < high {
        let mid = (low + high) / 2;
        let e = bases + mid * 6;
        let Some(g) = u16at(colr, e) else { return out };
        if g < glyph {
            low = mid + 1;
        } else if g > glyph {
            high = mid;
        } else {
            let first = u16at(colr, e + 2).unwrap_or(0) as usize;
            let total = u16at(colr, 12).unwrap_or(0) as usize;
            for i in first..(first + u16at(colr, e + 4).unwrap_or(0) as usize).min(total) {
                match (u16at(colr, list + i * 4), u16at(colr, list + i * 4 + 2)) {
                    (Some(g), Some(c)) => out.push((g, c)),
                    _ => break,
                }
            }
            return out;
        }
    }
    out
}

/// How many palettes a `CPAL` has, and how many colours each.
pub fn palettes(cpal: &[u8]) -> (u32, u32) {
    match (u16at(cpal, 4), u16at(cpal, 2)) {
        (Some(p), Some(c)) => (p as u32, c as u32),
        _ => (0, 0),
    }
}

/// One colour of a palette: red, green, blue and opacity.
pub fn palette_colour(cpal: &[u8], palette: u32, entry: u32) -> Option<[f32; 4]> {
    let (n, each) = palettes(cpal);
    if palette >= n || entry >= each {
        return None;
    }
    let first = u16at(cpal, 12 + palette as usize * 2)? as usize;
    let at = u32at(cpal, 8)? as usize + (first + entry as usize) * 4;
    let b = cpal.get(at..at + 4)?;
    // Times and not over: the last bit is then DirectWrite's.
    let f = |v: u8| v as f32 * (1.0 / 255.0);
    Some([f(b[2]), f(b[1]), f(b[0]), f(b[3])])
}
