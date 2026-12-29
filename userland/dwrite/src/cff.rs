//! PostScript outlines: the `CFF ` table of an OpenType .otf.
//!
//! Each glyph is a small program for a stack machine (Adobe's Type 2
//! charstring, Technical Note 5177) that draws lines and curves. The hint
//! operators are read past and not obeyed, as glyf.rs does not run
//! TrueType's: the outline is the designer's.

use crate::outline::Path;
use crate::sfnt::{from, u16at, u8at, Font};
use alloc::vec::Vec;

/// What bounds a glyph's program: how deep it may call, how many
/// operators it may run in all, and the stack the format allows.
const DEEP: u32 = 10;
const STEPS: u32 = 200_000;
const STACK: usize = 48;

/// A list of byte strings, as CFF stores every list.
#[derive(Clone, Copy, Default)]
struct Index<'a> {
    d: &'a [u8],
    count: usize,
    size: usize,
}

impl<'a> Index<'a> {
    /// The index at `at`, and where what follows it starts.
    fn read(d: &'a [u8], at: usize) -> Option<(Index<'a>, usize)> {
        let count = u16at(d, at)? as usize;
        if count == 0 {
            return Some((Index::default(), at + 2));
        }
        let size = u8at(d, at + 2)? as usize;
        if !(1..=4).contains(&size) {
            return None;
        }
        let index = Index { d: from(d, at + 3), count, size };
        let end = index.offset(count)?;
        Some((index, at.checked_add(3 + (count + 1) * size)?.checked_add(end)?.checked_sub(1)?))
    }

    fn offset(&self, i: usize) -> Option<usize> {
        let b = self.d.get(i * self.size..(i + 1) * self.size)?;
        Some(b.iter().fold(0, |v, &b| v << 8 | b as usize))
    }

    fn get(&self, i: usize) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        // Offsets count from the byte before the data.
        let base = (self.count + 1) * self.size;
        let (a, b) = (self.offset(i)?.checked_sub(1)?, self.offset(i + 1)?.checked_sub(1)?);
        self.d.get(base.checked_add(a)?..base.checked_add(b)?)
    }
}

/// The operands of one operator in a DICT. Two-byte operators are
/// `0x0C00` and the second byte.
fn dict(d: &[u8], wanted: u16) -> Option<Vec<f32>> {
    let mut pos = 0;
    let mut args: Vec<f32> = Vec::new();
    while pos < d.len() {
        let b = d[pos];
        pos += 1;
        match b {
            0..=21 => {
                let op = if b == 12 {
                    pos += 1;
                    0x0C00 | u8at(d, pos - 1)? as u16
                } else {
                    b as u16
                };
                if op == wanted {
                    return Some(args);
                }
                args.clear();
            }
            28 => {
                args.push(u16at(d, pos)? as i16 as f32);
                pos += 2;
            }
            29 => {
                args.push(crate::sfnt::u32at(d, pos)? as i32 as f32);
                pos += 4;
            }
            30 => args.push(real(d, &mut pos)?),
            32..=246 => args.push(b as f32 - 139.0),
            247..=250 => {
                args.push((b as f32 - 247.0) * 256.0 + u8at(d, pos)? as f32 + 108.0);
                pos += 1;
            }
            251..=254 => {
                args.push(-(b as f32 - 251.0) * 256.0 - u8at(d, pos)? as f32 - 108.0);
                pos += 1;
            }
            _ => return None,
        }
        if args.len() > STACK {
            return None;
        }
    }
    None
}

/// A decimal number, a digit to each half byte.
fn real(d: &[u8], pos: &mut usize) -> Option<f32> {
    let (mut value, mut negative) = (0.0f64, false);
    let (mut places, mut after_point) = (0i32, false);
    let (mut exponent, mut sign, mut in_exponent) = (0i32, 1, false);
    'read: loop {
        let b = u8at(d, *pos)?;
        *pos += 1;
        for n in [b >> 4, b & 15] {
            match n {
                0..=9 if in_exponent => exponent = (exponent * 10 + n as i32).min(99),
                0..=9 => {
                    value = value * 10.0 + n as f64;
                    places += after_point as i32;
                }
                10 => after_point = true,
                11 | 12 => (in_exponent, sign) = (true, if n == 12 { -1 } else { 1 }),
                14 => negative = true,
                15 => break 'read,
                _ => return None,
            }
        }
    }
    let mut power = sign * exponent - places;
    while power != 0 && value != 0.0 && value.is_finite() {
        if power > 0 {
            value *= 10.0;
            power -= 1;
        } else {
            value /= 10.0;
            power += 1;
        }
    }
    let v = if negative { -value } else { value } as f32;
    v.is_finite().then_some(v)
}

/// A DICT operand that is a place in the table.
fn place(d: &[u8], op: u16) -> Option<usize> {
    let v = *dict(d, op)?.first()?;
    (v >= 0.0).then_some(v as usize)
}

struct Cff<'a> {
    table: &'a [u8],
    top: &'a [u8],
    glyphs: Index<'a>,
    global: Index<'a>,
}

impl<'a> Cff<'a> {
    fn read(table: &'a [u8]) -> Option<Cff<'a>> {
        let (_, at) = Index::read(table, u8at(table, 2)? as usize)?; // the font's name
        let (tops, at) = Index::read(table, at)?;
        let (_, at) = Index::read(table, at)?; // strings
        let (global, _) = Index::read(table, at)?;
        let top = tops.get(0)?;
        let (glyphs, _) = Index::read(table, place(top, 17)?)?;
        Some(Cff { table, top, glyphs, global })
    }

    /// The private subroutines a glyph calls, and the matrix of the part
    /// of the font it is in. A font for Chinese or Japanese is several
    /// parts and a table saying which has each glyph.
    fn part(&self, glyph: usize) -> (Index<'a>, Option<Vec<f32>>) {
        let read = || {
            let list = Index::read(self.table, place(self.top, 0x0C24)?)?.0;
            list.get(self.select(from(self.table, place(self.top, 0x0C25)?), glyph)?)
        };
        let (d, matrix) = match read() {
            Some(d) => (d, dict(d, 0x0C07)),
            None => (self.top, None),
        };
        let subrs = || {
            let private = dict(d, 18)?;
            let (size, at) = (*private.first()?, *private.get(1)?);
            if size < 0.0 || at < 0.0 {
                return None;
            }
            let at = at as usize;
            let d = self.table.get(at..at.checked_add(size as usize)?)?;
            Some(Index::read(self.table, at.checked_add(place(d, 19)?)?)?.0)
        };
        (subrs().unwrap_or_default(), matrix)
    }

    fn select(&self, d: &[u8], glyph: usize) -> Option<usize> {
        match u8at(d, 0)? {
            0 => u8at(d, 1 + glyph).map(usize::from),
            3 => {
                let (mut low, mut high) = (0, u16at(d, 1)? as usize);
                while high - low > 1 {
                    let mid = (low + high) / 2;
                    if u16at(d, 3 + mid * 3)? as usize <= glyph { low = mid } else { high = mid }
                }
                u8at(d, 5 + low * 3).map(usize::from)
            }
            _ => None,
        }
    }

    /// The glyph for a code of Adobe's standard encoding, for the old way
    /// of making an accented letter (`endchar` with four numbers).
    fn standard(&self, code: u8) -> Option<usize> {
        // The standard strings are numbered in the encoding's order, with
        // these runs of codes.
        let sid = match code {
            32..=126 => code as u16 - 31,
            161..=175 => code as u16 - 65,
            177..=180 => code as u16 - 66,
            182..=189 => code as u16 - 67,
            191 => 123,
            193..=200 => code as u16 - 69,
            202 | 203 => code as u16 - 70,
            205..=208 => code as u16 - 71,
            225 => 138,
            227 => 139,
            232..=235 => code as u16 - 92,
            241 => 144,
            245 => 145,
            248..=251 => code as u16 - 102,
            _ => return None,
        };
        let at = place(self.top, 15).unwrap_or(0);
        if at <= 2 {
            return (at == 0).then_some(sid as usize); // ISOAdobe: in order
        }
        let d = from(self.table, at);
        let format = u8at(d, 0)?;
        let mut glyph = 1;
        let mut pos = 1;
        while glyph < self.glyphs.count {
            let first = u16at(d, pos)?;
            let more = match format {
                0 => 0,
                1 => u8at(d, pos + 2)? as usize,
                2 => u16at(d, pos + 2)? as usize,
                _ => return None,
            };
            if sid >= first && (sid - first) as usize <= more {
                return Some(glyph + (sid - first) as usize);
            }
            glyph += more + 1;
            pos += 2 + format as usize;
        }
        None
    }
}

pub fn outline(font: &Font, data: &[u8], glyph: u16) -> Option<Path> {
    let cff = Cff::read(font.table(data, b"CFF ")?)?;
    let (local, part) = cff.part(glyph as usize);
    let mut m = Machine {
        cff: &cff,
        local,
        path: Path::default(),
        stack: Vec::with_capacity(STACK),
        x: 0.0,
        y: 0.0,
        hints: 0,
        width_read: false,
        steps: 0,
        memory: [0.0; 32],
    };
    m.run(cff.glyphs.get(glyph as usize)?, 0)?;
    let mut path = m.path;
    // The numbers are thousandths of an em unless the font says.
    let units = font.units as f32;
    let whole = dict(cff.top, 0x0C07);
    let matrix = match (whole, part) {
        (Some(a), Some(b)) if a.len() == 6 && b.len() == 6 => Some(multiply(&b, &a)),
        (Some(a), _) | (None, Some(a)) if a.len() == 6 => Some(a),
        _ => None,
    };
    let m = matrix.unwrap_or_else(|| [0.001, 0.0, 0.0, 0.001, 0.0, 0.0].to_vec());
    let k: Vec<f32> = m.iter().map(|v| v * units).collect();
    if (k[0] - 1.0).abs() > 1e-4 || (k[3] - 1.0).abs() > 1e-4 || k[1] != 0.0 || k[2] != 0.0 {
        path.map(|p| (p.0 * k[0] + p.1 * k[2] + k[4], p.0 * k[1] + p.1 * k[3] + k[5]));
    }
    Some(path)
}

fn multiply(a: &[f32], b: &[f32]) -> Vec<f32> {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
    .to_vec()
}

struct Machine<'a> {
    cff: &'a Cff<'a>,
    local: Index<'a>,
    path: Path,
    stack: Vec<f32>,
    x: f32,
    y: f32,
    hints: usize,
    /// Whether the first operator that clears the stack has been met: it
    /// may carry the glyph's width in front of its own numbers.
    width_read: bool,
    steps: u32,
    memory: [f32; 32],
}

/// What a program did when it stopped.
#[derive(PartialEq)]
enum Stop {
    Returned,
    Ended,
}

impl<'a> Machine<'a> {
    /// Drops the width, if the stack holds more than the operator takes.
    fn width(&mut self, extra: bool) {
        if !self.width_read {
            self.width_read = true;
            if extra && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }

    fn hint(&mut self) {
        self.width(self.stack.len() % 2 == 1);
        self.hints += self.stack.len() / 2;
        self.stack.clear();
    }

    fn go(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.path.move_to((self.x, self.y));
    }

    fn line(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.path.line_to((self.x, self.y));
    }

    fn curve(&mut self, d: [f32; 6]) {
        let a = (self.x + d[0], self.y + d[1]);
        let b = (a.0 + d[2], a.1 + d[3]);
        (self.x, self.y) = (b.0 + d[4], b.1 + d[5]);
        self.path.curve_to(a, b, (self.x, self.y));
    }

    fn pop(&mut self) -> Option<f32> {
        self.stack.pop()
    }

    fn push(&mut self, v: f32) -> Option<()> {
        // A number no glyph has would spread to every later point.
        if self.stack.len() >= STACK || !v.is_finite() || v.abs() > 1e7 {
            return None;
        }
        self.stack.push(v);
        Some(())
    }

    fn run(&mut self, code: &'a [u8], depth: u32) -> Option<Stop> {
        if depth > DEEP {
            return None;
        }
        let mut pos = 0;
        while pos < code.len() {
            self.steps += 1;
            if self.steps > STEPS {
                return None;
            }
            let b = code[pos];
            pos += 1;
            match b {
                28 => {
                    self.push(u16at(code, pos)? as i16 as f32)?;
                    pos += 2;
                }
                32..=246 => self.push(b as f32 - 139.0)?,
                247..=250 => {
                    self.push((b as f32 - 247.0) * 256.0 + u8at(code, pos)? as f32 + 108.0)?;
                    pos += 1;
                }
                251..=254 => {
                    self.push(-(b as f32 - 251.0) * 256.0 - u8at(code, pos)? as f32 - 108.0)?;
                    pos += 1;
                }
                255 => {
                    self.push(crate::sfnt::fixed(code, pos)?)?;
                    pos += 4;
                }
                1 | 3 | 18 | 23 => self.hint(),
                19 | 20 => {
                    self.hint();
                    pos += self.hints.div_ceil(8);
                }
                21 => {
                    self.width(self.stack.len() > 2);
                    let (dy, dx) = (self.pop()?, self.pop()?);
                    self.stack.clear();
                    self.go(dx, dy);
                }
                22 => {
                    self.width(self.stack.len() > 1);
                    let dx = self.pop()?;
                    self.stack.clear();
                    self.go(dx, 0.0);
                }
                4 => {
                    self.width(self.stack.len() > 1);
                    let dy = self.pop()?;
                    self.stack.clear();
                    self.go(0.0, dy);
                }
                10 | 29 => {
                    let list = if b == 10 { self.local } else { self.cff.global };
                    // Subroutine numbers are stored around zero, so that
                    // the commonest are short.
                    let bias = match list.count {
                        0..=1239 => 107,
                        1240..=33899 => 1131,
                        _ => 32768,
                    };
                    let i = usize::try_from(self.pop()? as i32 + bias).ok()?;
                    if self.run(list.get(i)?, depth + 1)? == Stop::Ended {
                        return Some(Stop::Ended);
                    }
                }
                11 => return Some(Stop::Returned),
                14 => {
                    self.width(matches!(self.stack.len(), 1 | 5));
                    if self.stack.len() >= 4 {
                        self.accent(depth)?;
                    }
                    return Some(Stop::Ended);
                }
                5..=8 | 24..=27 | 30 | 31 => {
                    let args = core::mem::take(&mut self.stack);
                    self.draw(b, &args)?;
                    self.stack = args;
                    self.stack.clear();
                }
                12 => {
                    let op = u8at(code, pos)?;
                    pos += 1;
                    match op {
                        34..=37 => {
                            let args = core::mem::take(&mut self.stack);
                            self.flex(op, &args)?;
                            self.stack = args;
                            self.stack.clear();
                        }
                        _ => self.sum(op)?,
                    }
                }
                _ => return None,
            }
        }
        // Falling off the end of a glyph is a missing `endchar`, which
        // some fonts leave out.
        Some(Stop::Returned)
    }

    fn draw(&mut self, op: u8, a: &[f32]) -> Option<()> {
        // Drawing before a move has nowhere to start from.
        if self.path.is_empty() {
            return None;
        }
        let six = |c: &[f32]| [c[0], c[1], c[2], c[3], c[4], c[5]];
        match op {
            5 => a.chunks_exact(2).for_each(|c| self.line(c[0], c[1])),
            6 | 7 => {
                for (i, &v) in a.iter().enumerate() {
                    if (i % 2 == 0) == (op == 6) { self.line(v, 0.0) } else { self.line(0.0, v) }
                }
            }
            8 => a.chunks_exact(6).for_each(|c| self.curve(six(c))),
            24 => {
                let (curves, line) = a.split_at(a.len().checked_sub(2)?);
                curves.chunks_exact(6).for_each(|c| self.curve(six(c)));
                self.line(line[0], line[1]);
            }
            25 => {
                let (lines, curve) = a.split_at(a.len().checked_sub(6)?);
                lines.chunks_exact(2).for_each(|c| self.line(c[0], c[1]));
                self.curve(six(curve));
            }
            26 | 27 => {
                // Mostly vertical, or mostly horizontal; an odd number in
                // front is the first curve's way across.
                let (mut across, rest) =
                    if a.len() % 4 == 1 { (a[0], &a[1..]) } else { (0.0, a) };
                for c in rest.chunks_exact(4) {
                    if op == 26 {
                        self.curve([across, c[0], c[1], c[2], 0.0, c[3]]);
                    } else {
                        self.curve([c[0], across, c[1], c[2], c[3], 0.0]);
                    }
                    across = 0.0;
                }
            }
            _ => {
                // Curves that start along one axis and end along the
                // other, turn about; the last may end anywhere.
                let mut flat = op == 31;
                let n = a.len() / 4;
                for (i, c) in a.chunks_exact(4).enumerate() {
                    let last = if i + 1 == n && a.len() % 4 == 1 { a[a.len() - 1] } else { 0.0 };
                    if flat {
                        self.curve([c[0], 0.0, c[1], c[2], last, c[3]]);
                    } else {
                        self.curve([0.0, c[0], c[1], c[2], c[3], last]);
                    }
                    flat = !flat;
                }
            }
        }
        Some(())
    }

    /// Two curves nearly a straight line, which a coarse device may draw
    /// as one. Here they are the curves.
    fn flex(&mut self, op: u8, a: &[f32]) -> Option<()> {
        if self.path.is_empty() {
            return None;
        }
        let need = [7, 13, 9, 11][op as usize - 34];
        if a.len() < need - (op == 35) as usize {
            return None;
        }
        match op {
            34 => {
                self.curve([a[0], 0.0, a[1], a[2], a[3], 0.0]);
                self.curve([a[4], 0.0, a[5], -a[2], a[6], 0.0]);
            }
            35 => {
                self.curve([a[0], a[1], a[2], a[3], a[4], a[5]]);
                self.curve([a[6], a[7], a[8], a[9], a[10], a[11]]);
            }
            36 => {
                self.curve([a[0], a[1], a[2], a[3], a[4], 0.0]);
                self.curve([a[5], 0.0, a[6], a[7], a[8], -(a[1] + a[3] + a[7])]);
            }
            _ => {
                let dx = a[0] + a[2] + a[4] + a[6] + a[8];
                let dy = a[1] + a[3] + a[5] + a[7] + a[9];
                let end = if dx.abs() > dy.abs() { (a[10], -dy) } else { (-dx, a[10]) };
                self.curve([a[0], a[1], a[2], a[3], a[4], a[5]]);
                self.curve([a[6], a[7], a[8], a[9], end.0, end.1]);
            }
        }
        Some(())
    }

    /// The arithmetic operators. Fonts of several masters used them; few
    /// others do.
    fn sum(&mut self, op: u8) -> Option<()> {
        let truth = |b: bool| if b { 1.0 } else { 0.0 };
        match op {
            0 => {} // dotsection, an old hint
            3 | 4 | 10 | 11 | 12 | 15 | 24 => {
                let (b, a) = (self.pop()?, self.pop()?);
                self.push(match op {
                    3 => truth(a != 0.0 && b != 0.0),
                    4 => truth(a != 0.0 || b != 0.0),
                    10 => a + b,
                    11 => a - b,
                    12 => a / b,
                    15 => truth(a == b),
                    _ => a * b,
                })?;
            }
            5 | 9 | 14 | 26 => {
                let a = self.pop()?;
                self.push(match op {
                    5 => truth(a == 0.0),
                    9 => a.abs(),
                    14 => -a,
                    _ => crate::num::sqrt(a),
                })?;
            }
            18 => {
                self.pop()?;
            }
            20 => {
                let (i, v) = (self.pop()?, self.pop()?);
                *self.memory.get_mut(i as usize)? = v;
            }
            21 => {
                let i = self.pop()?;
                self.push(*self.memory.get(i as usize)?)?;
            }
            22 => {
                let (v2, v1, s2, s1) = (self.pop()?, self.pop()?, self.pop()?, self.pop()?);
                self.push(if v1 <= v2 { s1 } else { s2 })?;
            }
            // "Random" must be more than nothing and at most one; the
            // same every time, so that a glyph is.
            23 => self.push(0.5)?,
            27 => {
                let a = *self.stack.last()?;
                self.push(a)?;
            }
            28 => {
                let (b, a) = (self.pop()?, self.pop()?);
                self.push(b)?;
                self.push(a)?;
            }
            29 => {
                let i = self.pop()?.max(0.0) as usize;
                self.push(*self.stack.get(self.stack.len().checked_sub(i + 1)?)?)?;
            }
            30 => {
                let (by, n) = (self.pop()? as i32, self.pop()?);
                let n = (n >= 0.0).then_some(n as usize)?;
                let start = self.stack.len().checked_sub(n)?;
                if n > 0 {
                    self.stack[start..].rotate_right(by.rem_euclid(n as i32) as usize);
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// `endchar` with four numbers: a letter and an accent over it.
    fn accent(&mut self, depth: u32) -> Option<()> {
        let n = self.stack.len();
        let (dx, dy) = (self.stack[n - 4], self.stack[n - 3]);
        let (base, accent) = (self.stack[n - 2] as u8, self.stack[n - 1] as u8);
        for (code, x, y) in [(base, 0.0, 0.0), (accent, dx, dy)] {
            let glyph = self.cff.glyphs.get(self.cff.standard(code)?)?;
            self.stack.clear();
            (self.x, self.y, self.hints, self.width_read) = (x, y, 0, false);
            self.run(glyph, depth + 1)?;
        }
        Some(())
    }
}
