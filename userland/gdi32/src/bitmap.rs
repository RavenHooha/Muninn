//! Bitmaps: pixels in memory in any of the depths Windows has, and the
//! calls that make them, read them and write them.
//!
//! Two kinds. A device-independent section (`CreateDIBSection`) is memory
//! the program writes to itself, laid out as its header says: rows from
//! the bottom up unless its height was negative, each padded to four
//! bytes. A device-dependent bitmap keeps its pixels to itself, from the
//! top down, and says its rows are padded to two.

use crate::blit;
use crate::object::{fail, handle, number, with, Gdi, Handle, Object, DEFAULT_PALETTE, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VirtualAlloc(at: *mut c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(at: *mut c_void, bytes: usize, kind: u32) -> i32;
    fn MapViewOfFile(section: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
}

/// What a pixel's number means. Colours in here are 0x00RRGGBB, as a
/// bitmap's own table holds them; a program's `COLORREF` is the other way
/// round (`swapped`).
#[derive(Clone, PartialEq)]
pub struct Format {
    pub bits: u32,
    pub colours: Colours,
}

#[derive(Clone, PartialEq)]
pub enum Colours {
    /// Red, green and blue where a 32 or 24-bit pixel has them by custom.
    Plain,
    /// Where each is, by its mask.
    Masks([u32; 3]),
    /// A number in a table.
    Table(Vec<u32>),
    /// One bit, on a bitmap with no colours of its own: ink and paper are
    /// whatever the context says.
    Mono,
}

pub fn swapped(c: u32) -> u32 {
    (c & 0xFF) << 16 | c & 0xFF00 | (c >> 16) & 0xFF
}

/// Five or six bits of a colour made eight, the top ones again below.
fn widened(v: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let v = (v & mask) >> mask.trailing_zeros();
    let n = (mask >> mask.trailing_zeros()).count_ones();
    if n >= 8 {
        return v >> (n - 8);
    }
    let mut out = v << (8 - n);
    let mut have = n;
    while have < 8 {
        out |= out >> have;
        have *= 2;
    }
    out & 0xFF
}

fn narrowed(v: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let n = (mask >> mask.trailing_zeros()).count_ones();
    (if n >= 8 { v << (n - 8) } else { v >> (8 - n) }) << mask.trailing_zeros()
}

const MASKS_555: [u32; 3] = [0x7C00, 0x03E0, 0x001F];
const MASKS_888: [u32; 3] = [0xFF_0000, 0xFF00, 0xFF];

/// The nearest of a table's colours, the first of those equally near.
pub fn nearest(table: &[u32], rgb: u32) -> u32 {
    let mut best = (u32::MAX, 0);
    for (i, &c) in table.iter().enumerate() {
        let part = |s: u32| ((c >> s & 0xFF) as i32 - (rgb >> s & 0xFF) as i32).pow(2) as u32;
        let far = part(0) + part(8) + part(16);
        if far < best.0 {
            best = (far, i as u32);
            if far == 0 {
                break;
            }
        }
    }
    best.1
}

impl Format {
    pub fn rgb(&self, v: u32) -> u32 {
        match &self.colours {
            Colours::Plain => v & 0xFF_FFFF,
            Colours::Masks(m) => widened(v, m[0]) << 16 | widened(v, m[1]) << 8 | widened(v, m[2]),
            Colours::Table(t) => t.get(v as usize).copied().unwrap_or(0) & 0xFF_FFFF,
            Colours::Mono => if v != 0 { 0xFF_FFFF } else { 0 },
        }
    }

    pub fn pixel(&self, rgb: u32) -> u32 {
        match &self.colours {
            Colours::Plain => rgb & 0xFF_FFFF,
            Colours::Masks(m) => narrowed(rgb >> 16 & 0xFF, m[0]) | narrowed(rgb >> 8 & 0xFF, m[1]) | narrowed(rgb & 0xFF, m[2]),
            Colours::Table(t) => nearest(t, rgb),
            Colours::Mono => nearest(&[0, 0xFF_FFFF], rgb),
        }
    }
}

/// Pixels somewhere, seen from the top down whichever way they lie.
#[derive(Clone)]
pub struct Canvas {
    pub at: *mut u8,
    pub stride: isize,
    pub w: i32,
    pub h: i32,
    pub format: Format,
}

impl Canvas {
    /// # Safety
    /// The row is one the canvas has.
    pub unsafe fn row(&self, y: i32) -> *mut u8 {
        unsafe { self.at.offset(y as isize * self.stride) }
    }

    /// `out.len()` pixels from (x, y), as numbers.
    ///
    /// # Safety
    /// They are all on the canvas.
    pub unsafe fn load(&self, x: i32, y: i32, out: &mut [u32]) {
        unsafe {
            let row = self.row(y) as *const u8;
            let x = x as usize;
            match self.format.bits {
                32 => core::ptr::copy_nonoverlapping(row.add(4 * x), out.as_mut_ptr() as *mut u8, 4 * out.len()),
                24 => for (i, o) in out.iter_mut().enumerate() {
                    let p = row.add(3 * (x + i));
                    *o = *p as u32 | (*p.add(1) as u32) << 8 | (*p.add(2) as u32) << 16;
                },
                16 => for (i, o) in out.iter_mut().enumerate() {
                    *o = (row.add(2 * (x + i)) as *const u16).read_unaligned() as u32;
                },
                8 => for (i, o) in out.iter_mut().enumerate() {
                    *o = *row.add(x + i) as u32;
                },
                4 => for (i, o) in out.iter_mut().enumerate() {
                    let n = x + i;
                    *o = (*row.add(n / 2) >> (4 - 4 * (n % 2)) & 15) as u32;
                },
                _ => for (i, o) in out.iter_mut().enumerate() {
                    let n = x + i;
                    *o = (*row.add(n / 8) >> (7 - n % 8) & 1) as u32;
                },
            }
        }
    }

    /// The same, written.
    ///
    /// # Safety
    /// As `load`.
    pub unsafe fn store(&self, x: i32, y: i32, from: &[u32]) {
        unsafe {
            let row = self.row(y);
            let x = x as usize;
            match self.format.bits {
                32 => core::ptr::copy_nonoverlapping(from.as_ptr() as *const u8, row.add(4 * x), 4 * from.len()),
                24 => for (i, &v) in from.iter().enumerate() {
                    let p = row.add(3 * (x + i));
                    *p = v as u8;
                    *p.add(1) = (v >> 8) as u8;
                    *p.add(2) = (v >> 16) as u8;
                },
                16 => for (i, &v) in from.iter().enumerate() {
                    (row.add(2 * (x + i)) as *mut u16).write_unaligned(v as u16);
                },
                8 => for (i, &v) in from.iter().enumerate() {
                    *row.add(x + i) = v as u8;
                },
                4 => for (i, &v) in from.iter().enumerate() {
                    let n = x + i;
                    let (p, s) = (row.add(n / 2), 4 - 4 * (n % 2));
                    *p = *p & !(15 << s) | (v as u8 & 15) << s;
                },
                _ => for (i, &v) in from.iter().enumerate() {
                    let n = x + i;
                    let (p, s) = (row.add(n / 8), 7 - n % 8);
                    *p = *p & !(1 << s) | (v as u8 & 1) << s;
                },
            }
        }
    }
}

/// Where a bitmap's memory came from, and so how it goes back.
enum Memory {
    Heap(#[allow(dead_code)] Vec<u32>),
    Pages(*mut c_void),
    View(*mut c_void),
}

pub struct Bitmap {
    pub w: i32,
    pub h: i32,
    /// Rows from the bottom up.
    up: bool,
    stride: usize,
    pub format: Format,
    /// Where the program reads and writes a section; null for the other
    /// kind.
    pub bits: *mut u8,
    at: *mut u8,
    memory: Memory,
    /// The section it lies in, and where in that, for `DIBSECTION`.
    section: (usize, u32),
    masks: [u32; 3],
    /// The context it is selected into; a bitmap goes into one at a time.
    pub dc: u32,
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        match self.memory {
            Memory::Heap(_) => {}
            Memory::Pages(p) => unsafe {
                VirtualFree(p, 0, 0x8000);
            },
            Memory::View(p) => unsafe {
                UnmapViewOfFile(p);
            },
        }
    }
}

fn row_bytes(w: usize, bits: usize) -> usize {
    (w * bits).div_ceil(32) * 4
}

impl Bitmap {
    /// A device-dependent one, its pixels zero.
    pub fn dependent(w: i32, h: i32, bits: u32) -> Option<Bitmap> {
        let stride = row_bytes(w as usize, bits as usize);
        let words = stride.checked_mul(h as usize)? / 4;
        let mut v: Vec<u32> = Vec::new();
        v.try_reserve_exact(words).ok()?;
        v.resize(words, 0);
        let colours = match bits {
            1 => Colours::Mono,
            4 | 8 => Colours::Table(usual_table(bits)),
            16 => Colours::Masks([0xF800, 0x07E0, 0x1F]),
            _ => Colours::Plain,
        };
        let at = v.as_mut_ptr() as *mut u8;
        Some(Bitmap {
            w, h, up: false, stride, format: Format { bits, colours }, bits: null_mut(), at,
            memory: Memory::Heap(v), section: (0, 0), masks: [0; 3], dc: 0,
        })
    }

    pub fn monochrome(w: i32, h: i32) -> Bitmap {
        match Bitmap::dependent(w, h, 1) {
            Some(b) => b,
            None => Bitmap {
                w: 0, h: 0, up: false, stride: 0, format: Format { bits: 1, colours: Colours::Mono }, bits: null_mut(),
                at: null_mut(), memory: Memory::Heap(Vec::new()), section: (0, 0), masks: [0; 3], dc: 0,
            },
        }
    }

    pub fn section(&self) -> bool {
        !self.bits.is_null()
    }

    pub fn canvas(&self) -> Canvas {
        let (at, stride) = if self.up {
            (unsafe { self.at.add(self.stride * (self.h as usize).saturating_sub(1)) }, -(self.stride as isize))
        } else {
            (self.at, self.stride as isize)
        };
        Canvas { at, stride, w: self.w, h: self.h, format: self.format.clone() }
    }

    /// `BITMAP`, and after it what makes it a `DIBSECTION`.
    pub fn described(&self) -> [u8; 104] {
        let mut o = [0u8; 104];
        let mut put = |at: usize, v: u32| o[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let bytes = if self.section() { self.stride } else { (self.w as usize * self.format.bits as usize).div_ceil(16) * 2 };
        put(4, self.w as u32);
        put(8, self.h as u32);
        put(12, bytes as u32);
        put(16, 1 | self.format.bits << 16);
        put(24, self.bits as usize as u32);
        put(28, (self.bits as usize >> 32) as u32);
        if self.section() {
            let masks = self.masks != [0; 3];
            let colours = match &self.format.colours { Colours::Table(t) => t.len() as u32, _ => 0 };
            let head = [40, self.w as u32, self.h as u32, 1 | self.format.bits << 16, if masks { 3 } else { 0 },
                        (self.stride * self.h as usize) as u32, 0, 0, colours, colours];
            head.iter().enumerate().for_each(|(i, &v)| put(32 + 4 * i, v));
            self.masks.iter().enumerate().for_each(|(i, &v)| put(72 + 4 * i, v));
            put(88, self.section.0 as u32);
            put(92, (self.section.0 >> 32) as u32);
            put(96, self.section.1);
        }
        o
    }
}

/// The twenty colours every Windows palette starts and ends with, as
/// `PALETTEENTRY` numbers: the default palette.
pub fn system_colours() -> Vec<u32> {
    alloc::vec![
        0x00_0000, 0x00_0080, 0x00_8000, 0x00_8080, 0x80_0000, 0x80_0080, 0x80_8000, 0xC0_C0C0, 0xC0_DCC0, 0xF0_CAA6,
        0xF0_FBFF, 0xA4_A0A0, 0x80_8080, 0x00_00FF, 0x00_FF00, 0x00_FFFF, 0xFF_0000, 0xFF_00FF, 0xFF_FF00, 0xFF_FFFF,
    ]
}

/// The table a bitmap has when nobody gave it one. At eight bits: the
/// twenty at the two ends, and between them three bits of red, three of
/// green and two of blue.
pub fn usual_table(bits: u32) -> Vec<u32> {
    let twenty = system_colours();
    match bits {
        1 => alloc::vec![0, 0xFF_FFFF],
        4 => (0..16).map(|i| swapped(match i {
            0..=6 => twenty[i],
            7 => 0x80_8080,
            8 => 0xC0_C0C0,
            _ => twenty[i + 4],
        })).collect(),
        _ => (0..256usize).map(|i| match i {
            0..=9 => swapped(twenty[i]),
            246.. => swapped(twenty[i - 236]),
            _ => (i as u32 & 7) << 21 | (i as u32 >> 3 & 7) << 13 | (i as u32 >> 6) << 6,
        }).collect(),
    }
}

// ---- headers -------------------------------------------------------------

/// What a `BITMAPINFO` says, read: its shape and what its pixels mean.
pub struct Info {
    pub w: i32,
    pub h: i32,
    /// Rows from the bottom up: a positive height.
    pub up: bool,
    pub stride: usize,
    pub format: Format,
    masks: [u32; 3],
    /// Bytes from the start to the first pixel, where they follow at once.
    pub before: usize,
}

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const DIB_PAL_COLORS: u32 = 1;

unsafe fn word(p: *const u8, at: usize) -> u32 {
    unsafe { (p.add(at) as *const u32).read_unaligned() }
}

impl Info {
    /// Reads any of the headers there are, the oldest twelve-byte one
    /// included. None for a shape no bitmap can have, or pixels packed in
    /// a way nothing here unpacks (run lengths, JPEG, PNG).
    ///
    /// # Safety
    /// `p` is a header with the colours it says it has.
    pub unsafe fn read(p: *const u8, usage: u32, palette: Option<&Vec<u32>>) -> Option<Info> {
        unsafe {
            if p.is_null() {
                return None;
            }
            let size = word(p, 0) as usize;
            let (w, h, planes, bits, packed, used) = if size == 12 {
                let v = [word(p, 4), word(p, 8)];
                ((v[0] & 0xFFFF) as i32, (v[0] >> 16) as i32, v[1] & 0xFFFF, v[1] >> 16, BI_RGB, 0)
            } else if (40..=124).contains(&size) {
                let v = word(p, 12);
                (word(p, 4) as i32, word(p, 8) as i32, v & 0xFFFF, v >> 16, word(p, 16), word(p, 32) as usize)
            } else {
                return None;
            };
            if w <= 0 || h == 0 || h == i32::MIN || planes != 1 || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
                return None;
            }
            let stride = (w as usize).checked_mul(bits as usize)?.div_ceil(32) * 4;
            if stride.checked_mul(h.unsigned_abs() as usize)? > i32::MAX as usize {
                return None;
            }
            let mut table_at = size;
            let mut masks = [0; 3];
            match packed {
                BI_RGB => {}
                BI_BITFIELDS if bits == 16 || bits == 32 => {
                    masks = core::array::from_fn(|i| word(p, 40 + 4 * i));
                    if size == 40 {
                        table_at += 12;
                    }
                    if masks.contains(&0) {
                        return None;
                    }
                }
                _ => return None,
            }
            let mut before = table_at;
            let colours = match bits {
                1 | 4 | 8 => {
                    let most = 1usize << bits;
                    let n = if used == 0 || used > most { most } else { used };
                    before += n * if usage == DIB_PAL_COLORS { 2 } else if size == 12 { 3 } else { 4 };
                    Colours::Table((0..n).map(|i| if usage == DIB_PAL_COLORS {
                        // Numbers in the context's palette.
                        let k = (p.add(table_at + 2 * i) as *const u16).read_unaligned() as usize;
                        palette.and_then(|t| t.get(k)).map_or(0, |&c| swapped(c))
                    } else if size == 12 {
                        let c = p.add(table_at + 3 * i);
                        *c as u32 | (*c.add(1) as u32) << 8 | (*c.add(2) as u32) << 16
                    } else {
                        word(p, table_at + 4 * i) & 0xFF_FFFF
                    }).collect())
                }
                _ => {
                    before += 4 * used.min(256);
                    match bits {
                        16 if packed == BI_RGB => Colours::Masks(MASKS_555),
                        16 => Colours::Masks(masks),
                        32 if packed == BI_BITFIELDS && masks != MASKS_888 => Colours::Masks(masks),
                        _ => Colours::Plain,
                    }
                }
            };
            Some(Info { w, h: h.abs(), up: h > 0, stride, format: Format { bits, colours }, masks, before })
        }
    }

    /// The pixels of one, `rows` of them there, as a canvas.
    pub fn canvas(&self, bits: *const u8, rows: i32) -> Canvas {
        let (at, stride) = if self.up {
            (unsafe { (bits as *mut u8).add(self.stride * (rows as usize).saturating_sub(1)) }, -(self.stride as isize))
        } else {
            (bits as *mut u8, self.stride as isize)
        };
        Canvas { at, stride, w: self.w, h: rows, format: self.format.clone() }
    }

    /// Some of the picture's rows, `start` counted from its bottom
    /// whichever way up it lies: those rows, which row of the picture (from
    /// its top) the first is, and how many Windows says there were. It
    /// keeps the number within the picture only for one that lies bottom
    /// up, and believes the program for the others.
    pub unsafe fn part(&self, bits: *const u8, start: u32, lines: u32) -> (Canvas, i32, i32) {
        let start = start.min(i32::MAX as u32) as i32;
        let mut lines = lines.min(i32::MAX as u32) as i32;
        if self.up && start <= self.h {
            lines = lines.min(self.h - start);
        }
        let there = if start < self.h { lines } else { 0 };
        (self.canvas(bits, there), self.h.saturating_sub(start).saturating_sub(there), lines)
    }
}

/// A header read with the palette of a context, for colours that are
/// numbers in it.
pub unsafe fn info_for(g: &Gdi, dc: Handle, p: *const u8, usage: u32) -> Option<Info> {
    let palette = g.dc(dc).map_or(g.stock(DEFAULT_PALETTE), |d| d.now.palette);
    unsafe { Info::read(p, usage, g.palette(palette)) }
}

// ---- making them -----------------------------------------------------------

/// A bitmap the program draws in itself. In a section of its own when it
/// gives one - how a browser's processes hand each other frames - and in
/// new zeroed pages otherwise.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDIBSection(
    dc: Handle, info: *const u8, usage: u32, bits: *mut *mut c_void, section: Handle, offset: u32,
) -> Handle {
    unsafe {
        if !bits.is_null() {
            bits.write_unaligned(null_mut());
        }
        let Some(i) = with(|g| info_for(g, dc, info, usage)) else {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        let bytes = i.stride * i.h as usize;
        let (at, memory) = if section.is_null() {
            let p = VirtualAlloc(null_mut(), bytes, 0x3000, 4);
            (p as *mut u8, Memory::Pages(p))
        } else {
            if offset % 4 != 0 {
                fail(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
            // A view starts on a sixty-four kilobyte boundary.
            let into = offset & 0xFFFF;
            const FILE_MAP_WRITE: u32 = 2;
            let p = MapViewOfFile(section, FILE_MAP_WRITE, 0, offset - into, bytes + into as usize);
            (if p.is_null() { null_mut() } else { (p as *mut u8).add(into as usize) }, Memory::View(p))
        };
        if at.is_null() {
            // The call that found no memory has said why.
            core::mem::forget(memory);
            return null_mut();
        }
        let made = with(|g| g.add(Object::Bitmap(alloc::boxed::Box::new(Bitmap {
            w: i.w, h: i.h, up: i.up, stride: i.stride, format: i.format, bits: at, at, memory,
            section: (section as usize, if section.is_null() { 0 } else { offset }), masks: i.masks, dc: 0,
        }))));
        if !made.is_null() && !bits.is_null() {
            bits.write_unaligned(at as *mut c_void);
        }
        made
    }
}

fn add(b: Option<Bitmap>) -> Handle {
    match b {
        Some(b) => with(|g| g.add(Object::Bitmap(alloc::boxed::Box::new(b)))),
        None => {
            fail(8); // ERROR_NOT_ENOUGH_MEMORY
            null_mut()
        }
    }
}

/// One a context could have selected: of its own bitmap's depth for a
/// context in memory - so of one bit, for a new one - and of the
/// screen's for any other.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateCompatibleBitmap(dc: Handle, w: i32, h: i32) -> Handle {
    enum Like {
        Depth(u32),
        Section(Format),
    }
    let like = with(|g| {
        let d = g.dc(dc)?;
        let b = if d.memory() { g.bitmap(d.now.bitmap) } else { None };
        Some(match b {
            Some(b) if b.section() => Like::Section(b.format.clone()),
            Some(b) => Like::Depth(b.format.bits),
            None => Like::Depth(32),
        })
    });
    let Some(like) = like else { return null_mut() };
    if w < 0 || h < 0 {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if w == 0 || h == 0 {
        // Windows gives out the default bitmap for no size at all.
        return with(|g| handle(g.stock(crate::object::DEFAULT_BITMAP)));
    }
    add(match like {
        Like::Depth(bits) => Bitmap::dependent(w, h, bits),
        // Like a section but no section: its colours are kept.
        Like::Section(format) => Bitmap::dependent(w, h, format.bits).map(|mut b| {
            b.format = format;
            b
        }),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, from: *const u8) -> Handle {
    let (w, h) = (w, h.saturating_abs());
    if w < 0 || planes != 1 || bits == 0 || bits > 32 {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if w == 0 || h == 0 {
        return with(|g| handle(g.stock(crate::object::DEFAULT_BITMAP)));
    }
    let bits = [1, 4, 8, 16, 24, 32].into_iter().find(|&b| b >= bits).unwrap_or(32);
    let mut b = Bitmap::dependent(w, h, bits);
    if let (Some(b), false) = (&mut b, from.is_null()) {
        unsafe { b.fill_from(from, usize::MAX) };
    }
    add(b)
}

impl Bitmap {
    /// Rows padded to two bytes, as a device-dependent bitmap's are given
    /// and taken. How many bytes went.
    unsafe fn rows(&mut self, bytes: usize, mut each: impl FnMut(*mut u8, usize, usize)) -> usize {
        let row = (self.w as usize * self.format.bits as usize).div_ceil(16) * 2;
        let c = self.canvas();
        let mut done = 0;
        for y in 0..self.h {
            let n = row.min(bytes - done);
            if n == 0 {
                break;
            }
            // The last two of the row's padding may not be there to read.
            each(unsafe { c.row(y) }, done, n.min(self.stride));
            done += n;
        }
        done
    }

    unsafe fn fill_from(&mut self, from: *const u8, bytes: usize) -> usize {
        unsafe { self.rows(bytes, |row, at, n| core::ptr::copy_nonoverlapping(from.add(at), row, n)) }
    }
}

/// `BITMAP`, as `GetObject` gives it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateBitmapIndirect(b: *const u8) -> Handle {
    unsafe {
        if b.is_null() {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let v = word(b, 16);
        CreateBitmap(word(b, 4) as i32, word(b, 8) as i32, v & 0xFFFF, v >> 16, (b.add(24) as *const *const u8).read_unaligned())
    }
}

/// A device-dependent bitmap of a header's size, filled from pixels when
/// CBM_INIT (4) says to.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDIBitmap(
    dc: Handle, head: *const u8, flags: u32, bits: *const u8, info: *const u8, usage: u32,
) -> Handle {
    unsafe {
        let Some(i) = with(|g| info_for(g, dc, head, 0)) else {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        let made = CreateCompatibleBitmap(dc, i.w, i.h);
        if !made.is_null() && flags & 4 != 0 && !bits.is_null() && !info.is_null() {
            SetDIBits(dc, made, 0, i.h as u32, bits, info, usage);
        }
        made
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetBitmapBits(h: Handle, room: i32, out: *mut u8) -> i32 {
    with(|g| {
        let b = g.bitmap_mut(number(h))?;
        let all = (b.w as usize * b.format.bits as usize).div_ceil(16) * 2 * b.h as usize;
        if out.is_null() {
            return Some(all as i32);
        }
        let n = all.min(room.max(0) as usize);
        Some(unsafe { b.rows(n, |row, at, n| core::ptr::copy_nonoverlapping(row, out.add(at), n)) } as i32)
    }).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetBitmapBits(h: Handle, bytes: u32, from: *const u8) -> i32 {
    if from.is_null() {
        return 0;
    }
    with(|g| Some(unsafe { g.bitmap_mut(number(h))?.fill_from(from, bytes as usize) } as i32)).unwrap_or(0)
}

// ---- pixels in and out by a header -----------------------------------------

/// Reads a bitmap's rows out in the shape a header asks for.
///
/// With no depth in the header it is a question: the header comes back
/// saying what the bitmap is. Otherwise the picture lies at the top of
/// the header's, whichever way up that is and whatever its size; rows
/// asked for past the bitmap's own come back black.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDIBits(
    dc: Handle, bitmap: Handle, start: u32, lines: u32, out: *mut u8, info: *mut u8, usage: u32,
) -> i32 {
    unsafe {
        with(|g| {
            if g.dc(dc).is_none() || info.is_null() {
                fail(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let Some(b) = g.bitmap(number(bitmap)) else { return 0 };
            let size = word(info, 0);
            let put = |at: usize, v: u32| (info.add(at) as *mut u32).write_unaligned(v);
            if size >= 40 && word(info, 12) >> 16 == 0 {
                let bits = b.format.bits;
                put(4, b.w as u32);
                put(8, b.h as u32);
                put(12, 1 | bits << 16);
                put(16, if bits == 16 || bits == 32 { BI_BITFIELDS } else { BI_RGB });
                put(20, (row_bytes(b.w as usize, bits as usize) * b.h as usize) as u32);
                put(24, 0);
                put(28, 0);
                let used = if bits <= 8 { 1 << bits } else { 0 };
                put(32, used);
                put(36, used);
                return 1;
            }
            // The colours are written, not read: what is there now means
            // nothing.
            let bits = if size == 12 { word(info, 8) >> 16 } else { word(info, 12) >> 16 };
            let packed = if size == 12 { BI_RGB } else { word(info, 16) };
            let table = if bits <= 8 {
                match &b.format.colours {
                    Colours::Table(t) if b.format.bits == bits => t.clone(),
                    _ => usual_table(bits),
                }
            } else {
                Vec::new()
            };
            let masks_at = 40;
            if packed == BI_BITFIELDS {
                let m = match &b.format.colours {
                    Colours::Masks(m) if b.format.bits == bits => *m,
                    _ if bits == 16 => MASKS_555,
                    _ => MASKS_888,
                };
                m.iter().enumerate().for_each(|(i, &v)| put(masks_at + 4 * i, v));
            }
            if size >= 40 {
                put(32, 0);
                put(36, 0);
            }
            for (i, &c) in table.iter().enumerate() {
                if usage == DIB_PAL_COLORS {
                    (info.add(size as usize + 2 * i) as *mut u16).write_unaligned(i as u16);
                } else if size == 12 {
                    core::ptr::copy_nonoverlapping(c.to_le_bytes().as_ptr(), info.add(12 + 3 * i), 3);
                } else {
                    put(size as usize + 4 * i, c);
                }
            }
            let Some(mut i) = Info::read(info, 0, None) else {
                fail(ERROR_INVALID_PARAMETER);
                return 0;
            };
            if bits <= 8 {
                i.format.colours = Colours::Table(table);
            }
            if size >= 40 {
                put(20, (i.stride * i.h as usize) as u32);
            }
            if out.is_null() {
                return 1;
            }
            // Rows are counted from the bottom, whichever way up the header
            // lies; what comes back lies the header's way.
            if start >= i.h as u32 {
                return 1;
            }
            let start = start as i32;
            let n = lines.min((i.h - start) as u32) as i32;
            let src = b.canvas();
            let to = &i.format;
            let mix = blit::Mix::between(&src.format, to, 0, 0xFF_FFFF);
            let mut row: Vec<u32> = alloc::vec![0; i.w as usize];
            let mut had = 0;
            for k in 0..n {
                // Which row of the picture the k-th is, from its top.
                let y = i.h - 1 - start - if i.up { k } else { n - 1 - k };
                row.fill(0);
                if y < src.h {
                    let w = i.w.min(src.w) as usize;
                    src.load(0, y, &mut row[..w]);
                    mix.apply(&mut row[..w]);
                    had += 1;
                }
                let at = out.add(k as usize * i.stride);
                core::ptr::write_bytes(at, 0, i.stride);
                Canvas { at, stride: 0, w: i.w, h: 1, format: to.clone() }.store(0, 0, &row);
            }
            // How many of the bitmap's own were read.
            had
        })
    }
}

/// The other way: rows by a header into a bitmap, whose tops lie together.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDIBits(
    dc: Handle, bitmap: Handle, start: u32, lines: u32, bits: *const u8, info: *const u8, usage: u32,
) -> i32 {
    unsafe {
        with(|g| {
            let Some(i) = info_for(g, dc, info, usage) else {
                fail(ERROR_INVALID_PARAMETER);
                return 0;
            };
            let (text, back) = g.dc(dc).map_or((0, 0xFF_FFFF), |d| (d.now.text, d.now.back));
            let Some(b) = g.bitmap(number(bitmap)) else {
                fail(ERROR_INVALID_HANDLE);
                return 0;
            };
            if bits.is_null() {
                return 0;
            }
            let to = b.canvas();
            let (from, first, n) = i.part(bits, start, lines);
            let mix = blit::Mix::between(&from.format, &to.format, text, back);
            let mut row: Vec<u32> = alloc::vec![0; i.w.min(to.w) as usize];
            for y in first.max(0)..first.saturating_add(from.h).min(i.h).min(to.h) {
                from.load(0, y - first, &mut row);
                mix.apply(&mut row);
                to.store(0, y, &row);
            }
            n
        })
    }
}

/// The colours of the section selected into a context.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDIBColorTable(dc: Handle, start: u32, n: u32, out: *mut u32) -> u32 {
    with(|g| {
        let b = g.bitmap(g.dc(dc)?.now.bitmap)?;
        let Colours::Table(t) = &b.format.colours else { return None };
        let mut done = 0;
        for (i, &c) in t.iter().skip(start as usize).take(n as usize).enumerate() {
            unsafe { out.add(i).write_unaligned(c) };
            done += 1;
        }
        Some(done)
    }).unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        0
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDIBColorTable(dc: Handle, start: u32, n: u32, from: *const u32) -> u32 {
    with(|g| {
        let h = g.dc(dc)?.now.bitmap;
        let b = g.bitmap_mut(h)?;
        let most = 1usize << b.format.bits;
        let Colours::Table(t) = &mut b.format.colours else { return None };
        let end = most.min(start as usize + n as usize);
        if start as usize >= end {
            return Some(0);
        }
        if t.len() < end {
            t.resize(end, 0);
        }
        for (i, c) in t[start as usize..end].iter_mut().enumerate() {
            *c = unsafe { from.add(i).read_unaligned() } & 0xFF_FFFF;
        }
        Some((end - start as usize) as u32)
    }).unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        0
    })
}

// ---- palettes ----------------------------------------------------------------
//
// Every colour here is a true one: a palette is a list a program keeps
// with a context, for the calls that take colours as numbers in it.

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreatePalette(log: *const u8) -> Handle {
    unsafe {
        // LOGPALETTE: a version, a count, and that many entries.
        let n = if log.is_null() { 0 } else { (log.add(2) as *const u16).read_unaligned() as usize };
        if n == 0 || n > 1024 {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let p = (0..n).map(|i| word(log, 4 + 4 * i)).collect();
        with(|g| g.add(Object::Palette(p)))
    }
}

unsafe fn entries(h: Handle, start: u32, n: u32, mut each: impl FnMut(usize, &mut u32)) -> u32 {
    with(|g| {
        let Some(Object::Palette(p)) = g.object_mut(h) else {
            fail(ERROR_INVALID_HANDLE);
            return 0;
        };
        p.iter_mut().skip(start as usize).take(n as usize).enumerate().map(|(i, e)| each(i, e)).count() as u32
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPaletteEntries(h: Handle, start: u32, n: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return with(|g| g.palette(number(h)).map_or(0, |p| p.len() as u32));
    }
    unsafe { entries(h, start, n, |i, e| out.add(i).write_unaligned(*e)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetPaletteEntries(h: Handle, start: u32, n: u32, from: *const u32) -> u32 {
    if from.is_null() || Gdi::is_stock(number(h)) {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe { entries(h, start, n, |i, e| *e = from.add(i).read_unaligned()) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetNearestPaletteIndex(h: Handle, colour: u32) -> u32 {
    match with(|g| g.palette(number(h)).map(|p| nearest(p, colour))) {
        Some(i) => i,
        None => {
            fail(ERROR_INVALID_HANDLE);
            u32::MAX
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SelectPalette(dc: Handle, palette: Handle, _background: i32) -> Handle {
    let new = number(palette);
    with(|g| {
        g.palette(new)?;
        let was = core::mem::replace(&mut g.dc_mut(dc)?.now.palette, new);
        g.hold(new);
        g.release(was);
        Some(handle(was))
    }).unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        null_mut()
    })
}

/// How many of the screen's own colours changed to make room for these:
/// none, for it has them all.
#[unsafe(no_mangle)]
pub extern "win64" fn RealizePalette(_dc: Handle) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn UpdateColors(_dc: Handle) -> i32 {
    1
}

/// The nearest colour a context can show.
#[unsafe(no_mangle)]
pub extern "win64" fn GetNearestColor(dc: Handle, colour: u32) -> u32 {
    with(|g| {
        let d = g.dc(dc)?;
        let rgb = d.rgb(g, colour);
        let b = if d.memory() { g.bitmap(d.now.bitmap) } else { None };
        Some(swapped(match b.map(|b| &b.format) {
            Some(f @ Format { colours: Colours::Table(_) | Colours::Mono, .. }) => f.rgb(f.pixel(rgb)),
            _ => rgb,
        }))
    }).unwrap_or(u32::MAX)
}
