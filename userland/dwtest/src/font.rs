//! A small font, made here: six glyphs whose shapes are known to the
//! unit, as TrueType or as CFF. The test disk has no fonts, and a test
//! against known shapes says more than one against somebody's letters.
//! `tools/dwritecheck` builds the same file and shows it to Microsoft's
//! DirectWrite as well.
//!
//! An em is 1000 units. The glyphs:
//!
//! 0. the missing glyph: a box from (50, 0) to (450, 700), 500 wide
//! 1. space, 250 wide
//! 2. A: a triangle with a triangle cut out, 600 wide
//! 3. O, and U+1F600: a ring, 700 wide
//! 4. an acute accent, 400 wide
//! 5. A with the accent, 600 wide: in TrueType made of 2 and 4

use alloc::vec::Vec;

pub const WIDTHS: [u16; 6] = [500, 250, 600, 700, 400, 600];
pub const LETTERS: [(u32, u16); 6] = [(0x20, 1), (0x41, 2), (0x4F, 3), (0xB4, 4), (0xC1, 5), (0x1F600, 3)];
pub const FAMILY: &str = "Muninn Test";
const NAME_AT: u16 = 6 + 12 * 5;

fn put(v: &mut Vec<u8>, words: &[i32]) {
    for w in words {
        v.extend_from_slice(&(*w as u16).to_be_bytes());
    }
}

fn long(v: &mut Vec<u8>, n: u32) {
    v.extend_from_slice(&n.to_be_bytes());
}

type Dot = (i32, i32, bool);

const BOX: &[Dot] = &[(50, 0, true), (50, 700, true), (450, 700, true), (450, 0, true)];
const OUTER: &[Dot] = &[(50, 0, true), (300, 700, true), (550, 0, true)];
const INNER: &[Dot] = &[(200, 150, true), (400, 150, true), (300, 450, true)];
const RING: &[Dot] = &[
    (350, -10, true),
    (50, -10, false),
    (50, 350, true),
    (50, 710, false),
    (350, 710, true),
    (650, 710, false),
    (650, 350, true),
    (650, -10, false),
];
/// No point of this one is on the curve.
const HOLE: &[Dot] = &[(200, 200, false), (500, 200, false), (500, 500, false), (200, 500, false)];
const ACUTE: &[Dot] = &[(250, 750, true), (300, 900, true), (400, 900, true), (320, 750, true)];

fn simple(contours: &[&[Dot]]) -> Vec<u8> {
    let dots: Vec<Dot> = contours.iter().flat_map(|c| c.iter().copied()).collect();
    let of = |f: fn(&Dot) -> i32| {
        let v = dots.iter().map(f);
        (v.clone().min().unwrap_or(0), v.max().unwrap_or(0))
    };
    let (x, y) = (of(|d| d.0), of(|d| d.1));
    let mut out = Vec::new();
    put(&mut out, &[contours.len() as i32, x.0, y.0, x.1, y.1]);
    let mut end = -1;
    for c in contours {
        end += c.len() as i32;
        put(&mut out, &[end]);
    }
    put(&mut out, &[0]);
    out.extend(dots.iter().map(|d| d.2 as u8));
    for part in [|d: &Dot| d.0, |d: &Dot| d.1] {
        let mut last = 0;
        for d in &dots {
            put(&mut out, &[part(d) - last]);
            last = part(d);
        }
    }
    out
}

fn truetype() -> (Vec<u8>, Vec<u8>) {
    let mut accented = Vec::new();
    put(&mut accented, &[-1, 50, 0, 550, 880]);
    // Words, offsets, more to come; then the last, ten right and twenty
    // down.
    put(&mut accented, &[0x23, 2, 0, 0, 0x03, 4, 10, -20]);
    let glyphs = [simple(&[BOX]), Vec::new(), simple(&[OUTER, INNER]), simple(&[RING, HOLE]), simple(&[ACUTE]), accented];
    let (mut glyf, mut loca) = (Vec::new(), Vec::new());
    for g in &glyphs {
        long(&mut loca, glyf.len() as u32);
        glyf.extend_from_slice(g);
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
    }
    long(&mut loca, glyf.len() as u32);
    (glyf, loca)
}

/// A CFF INDEX.
fn list(items: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::new();
    put(&mut v, &[items.len() as i32]);
    if items.is_empty() {
        return v;
    }
    v.push(2);
    let mut at = 1;
    put(&mut v, &[at]);
    for i in items {
        at += i.len() as i32;
        put(&mut v, &[at]);
    }
    for i in items {
        v.extend_from_slice(i);
    }
    v
}

/// Charstring code: numbers, and operators as 1000 and up.
fn code(items: &[i32]) -> Vec<u8> {
    let mut v = Vec::new();
    for &i in items {
        match i {
            1000..=1031 => v.push((i - 1000) as u8),
            1100..=1199 => v.extend_from_slice(&[12, (i - 1100) as u8]),
            _ => {
                v.push(28);
                put(&mut v, &[i]);
            }
        }
    }
    v
}

const VLINE: i32 = 1007;
const HLINE: i32 = 1006;
const LINE: i32 = 1005;
const CURVE: i32 = 1008;
const CALL: i32 = 1010;
const RETURN: i32 = 1011;
const END: i32 = 1014;
const HSTEM: i32 = 1018;
const MASK: i32 = 1019;
const MOVE: i32 = 1021;
const HMOVE: i32 = 1022;
const CALL_SHARED: i32 = 1029;
const HV_CURVE: i32 = 1031;

fn cff() -> Vec<u8> {
    // The same shapes. Subroutine 0 is numbered -107.
    let outer = code(&[250, 700, 250, -700, LINE, RETURN]);
    let inner = code(&[-350, 150, MOVE, 200, 0, -100, 300, LINE, RETURN]);
    let mut masked = code(&[700, -10, 90, 630, 90, HSTEM, 50, 100, 500, 100]);
    masked.extend(code(&[MASK]));
    masked.push(0xF0);
    masked.extend(code(&[
        350, -10, MOVE, //
        -166, 0, -134, 161, 0, 199, CURVE, 0, 199, 134, 161, 166, 0, CURVE, //
        166, 0, 134, -161, 0, -199, CURVE, 0, -199, -134, -161, -166, 0, CURVE, //
        // The ring's inside, turning at every quarter.
        0, 210, MOVE, 83, 67, 67, 83, 83, -67, 67, -83, -83, -67, -67, -83, -83, 67, -67, 83, HV_CURVE, END,
    ]));
    let glyphs = [
        code(&[50, HMOVE, 700, 400, -700, VLINE, END]),
        code(&[250, END]),
        code(&[600, 50, HMOVE, -107, CALL, -107, CALL_SHARED, END]),
        masked,
        code(&[400, 250, 750, MOVE, 50, 150, LINE, 100, HLINE, -80, -150, LINE, END]),
        code(&[600, 50, HMOVE, -107, CALL, -107, CALL_SHARED, -40, 280, MOVE, 50, 150, 100, 0, -80, -150, LINE, END]),
    ];
    let glyphs: Vec<&[u8]> = glyphs.iter().map(|g| &g[..]).collect();
    let start = {
        let mut v = alloc::vec![1, 0, 4, 2];
        v.extend(list(&[b"MuninnTest"]));
        v
    };
    let after = {
        let mut v = list(&[]);
        v.extend(list(&[&inner]));
        v
    };
    // Offsets are written the long way, so their size is known before they
    // are.
    let top = |charset: usize, glyphs: usize, private: usize, size: usize| {
        let mut v = Vec::new();
        for (n, op) in [(charset, 15), (glyphs, 17)] {
            v.push(29);
            long(&mut v, n as u32);
            v.push(op);
        }
        for n in [size, private] {
            v.push(29);
            long(&mut v, n as u32);
        }
        v.push(18);
        list(&[&v])
    };
    let charset_at = start.len() + top(0, 0, 0, 0).len() + after.len();
    let mut charset = alloc::vec![0];
    // The standard names' numbers: space, A, O, acute, Aacute.
    put(&mut charset, &[1, 34, 48, 125, 171]);
    let glyphs_at = charset_at + charset.len();
    let glyphs = list(&glyphs);
    let private_at = glyphs_at + glyphs.len();
    // The width of a glyph that says none is 500, and the others say
    // theirs from nothing. The subroutines follow at once.
    let mut private = code(&[500, 1020, 0, 1021]);
    let size = private.len() + 4;
    private.extend(code(&[size as i32, 1019]));
    private.extend(list(&[&outer]));
    [start, top(charset_at, glyphs_at, private_at, size), after, charset, glyphs, private].concat()
}

fn cmap() -> Vec<u8> {
    let near: Vec<(u32, u16)> = LETTERS.iter().copied().filter(|l| l.0 < 0x10000).collect();
    let n = near.len() as i32 + 1;
    let mut four = Vec::new();
    put(&mut four, &[4, 16 + n * 8, 0, n * 2, 8, 2, n * 2 - 8]);
    put(&mut four, &near.iter().map(|l| l.0 as i32).collect::<Vec<_>>());
    put(&mut four, &[0xFFFF, 0]);
    put(&mut four, &near.iter().map(|l| l.0 as i32).collect::<Vec<_>>());
    put(&mut four, &[0xFFFF]);
    put(&mut four, &near.iter().map(|l| l.1 as i32 - l.0 as i32).collect::<Vec<_>>());
    put(&mut four, &[1]);
    put(&mut four, &alloc::vec![0; n as usize]);
    let mut twelve = Vec::new();
    put(&mut twelve, &[12, 0]);
    for v in [16 + 12 * LETTERS.len() as u32, 0, LETTERS.len() as u32] {
        long(&mut twelve, v);
    }
    for l in LETTERS {
        for v in [l.0, l.0, l.1 as u32] {
            long(&mut twelve, v);
        }
    }
    let mut v = Vec::new();
    put(&mut v, &[0, 2, 3, 1]);
    long(&mut v, 20);
    put(&mut v, &[3, 10]);
    long(&mut v, 20 + four.len() as u32);
    v.extend(four);
    v.extend(twelve);
    v
}

fn name() -> Vec<u8> {
    let names = [(1, FAMILY), (2, "Regular"), (3, "Muninn Test 1"), (4, FAMILY), (6, "MuninnTest")];
    let mut v = Vec::new();
    put(&mut v, &[0, names.len() as i32, NAME_AT as i32]);
    let mut text = Vec::new();
    for (id, s) in names {
        put(&mut v, &[3, 1, 0x409, id, s.len() as i32 * 2, text.len() as i32]);
        put(&mut text, &s.bytes().map(|b| b as i32).collect::<Vec<_>>());
    }
    v.extend(text);
    v
}

/// The font file.
pub fn font(as_cff: bool) -> Vec<u8> {
    let mut head = Vec::new();
    put(&mut head, &[1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 3, 1000, 0, 0, 0, 0, 0, 0, 0, 0]);
    put(&mut head, &[50, -10, 650, 900, 0, 8, 2, 1, 0]);
    let mut hhea = Vec::new();
    put(&mut hhea, &[1, 0, 800, -200, 50, 700, 50, 50, 650, 1, 0, 0, 0, 0, 0, 0, 0, 6]);
    let mut hmtx = Vec::new();
    for (w, left) in WIDTHS.iter().zip([50, 0, 50, 50, 250, 50]) {
        put(&mut hmtx, &[*w as i32, left]);
    }
    let mut maxp = Vec::new();
    if as_cff {
        put(&mut maxp, &[0, 0x5000, 6]);
    } else {
        put(&mut maxp, &[1, 0, 6, 12, 2, 16, 3, 1, 0, 0, 0, 0, 0, 0, 2, 1]);
    }
    let mut os2 = Vec::new();
    put(&mut os2, &[4, 508, 400, 5, 0, 650, 600, 0, 75, 650, 600, 0, 350, 50, 300, 0]);
    put(&mut os2, &[0, 0, 0, 0, 0, 0, 1, 0x200, 0, 0, 0, 0, 0]); // PANOSE and the ranges
    put(&mut os2, &[0x4D55, 0x4E49, 0x40, 0x20, 0xFFFF, 800, -200, 50, 850, 250, 0, 1, 0, 0, 500, 700, 0, 0x20, 0]);
    let mut post = Vec::new();
    put(&mut post, &[3, 0, 0, 0, -100, 50, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mut tables: Vec<([u8; 4], Vec<u8>)> = alloc::vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap()),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"maxp", maxp),
        (*b"name", name()),
        (*b"post", post),
    ];
    if as_cff {
        tables.push((*b"CFF ", cff()));
    } else {
        let (glyf, loca) = truetype();
        tables.push((*b"glyf", glyf));
        tables.push((*b"loca", loca));
    }
    tables.sort();
    let n = tables.len();
    let mut out = Vec::new();
    long(&mut out, if as_cff { 0x4F54_544F } else { 0x0001_0000 });
    put(&mut out, &[n as i32, 128, 3, n as i32 * 16 - 128]);
    let mut at = 12 + n * 16;
    for (tag, t) in &tables {
        out.extend_from_slice(tag);
        let sum = t.chunks(4).fold(0u32, |a, c| {
            let mut w = [0; 4];
            w[..c.len()].copy_from_slice(c);
            a.wrapping_add(u32::from_be_bytes(w))
        });
        for v in [sum, at as u32, t.len() as u32] {
            long(&mut out, v);
        }
        at += t.len().div_ceil(4) * 4;
    }
    for (_, t) in &tables {
        out.extend_from_slice(t);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}
