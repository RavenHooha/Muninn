//! Icons and cursors - the same thing but for a hot spot - and pictures
//! loaded from a module, a file or another picture.
//!
//! One is kept as its pixels: which of them let through what is behind,
//! and the colour of each. A bitmap is made of it only when a program asks
//! (`GetIconInfo`) or it is drawn. The kernel's compositor draws the
//! pointer, in a shape of its own; `SetCursor` and `ShowCursor` keep what
//! a program said and answer from it, and change nothing on the glass.
//!
//! The system's own cursors and icons are drawn here from a few lines
//! each; nothing is copied from Windows but their sizes and hot spots.
//! Not read: pictures stored as PNG, which icons of 256 by 256 usually
//! are. Another size of the same icon is taken instead, and where there
//! is none the call fails.

use crate::draw::{self, BitBlt, CreateBitmap, DeleteDC, DeleteObject, FillRect, GetObjectType, GetObjectW,
                  SelectObject, SetBkColor, SetTextColor, SRCCOPY};
use crate::wm::{wide_at, widened};
use crate::{fail, Handle, Rect, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateCompatibleBitmap(dc: Handle, w: i32, h: i32) -> Handle;
    fn CreateDIBSection(dc: Handle, info: *const u8, usage: u32, bits: *mut *mut c_void, section: Handle, offset: u32) -> Handle;
    fn SetDIBits(dc: Handle, bitmap: Handle, start: u32, lines: u32, bits: *const u8, info: *const u8, usage: u32) -> i32;
    fn GetDIBits(dc: Handle, bitmap: Handle, start: u32, lines: u32, bits: *mut u8, info: *mut u8, usage: u32) -> i32;
    fn StretchDIBits(dc: Handle, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32,
                     bits: *const u8, info: *const u8, usage: u32, rop: u32) -> i32;
    fn StretchBlt(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32) -> i32;
    fn SetStretchBltMode(dc: Handle, mode: i32) -> i32;
    fn GdiAlphaBlend(dc: Handle, x: i32, y: i32, w: i32, h: i32, from: Handle, sx: i32, sy: i32, sw: i32, sh: i32, how: u32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn FindResourceW(module: Handle, name: *const u16, kind: *const u16) -> Handle;
    fn EnumResourceNamesW(module: Handle, kind: *const u16,
                          each: extern "win64" fn(Handle, *const u16, *const u16, isize) -> i32, param: isize) -> i32;
    fn LoadResource(module: Handle, resource: Handle) -> Handle;
    fn SizeofResource(module: Handle, resource: Handle) -> u32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void, how: u32, flags: u32, like: Handle) -> Handle;
    fn ReadFile(file: Handle, into: *mut u8, n: u32, got: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetFileSize(file: Handle, high: *mut u32) -> u32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

pub(crate) const SRCAND: u32 = 0x0088_00C6;
pub(crate) const SRCINVERT: u32 = 0x0066_0046;
pub(crate) const ERROR_INVALID_CURSOR_HANDLE: u32 = 1402;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;

/// The size of the system's cursors and icons.
const USUAL: i32 = 32;

// ---- the table --------------------------------------------------------------

#[derive(Clone)]
struct Picture {
    icon: bool,
    hot: (i32, i32),
    w: i32,
    h: i32,
    /// For each pixel, whether what is behind it stays.
    mask: Vec<bool>,
    /// 0xAARRGGBB. In one without colours, white turns what is behind it
    /// over where that stays.
    colour: Vec<u32>,
    mono: bool,
    /// The fourth byte says how solid a pixel is.
    alpha: bool,
}

/// What a shared one was loaded as, to find it again.
#[derive(Clone, PartialEq)]
struct Origin {
    module: usize,
    name: Name,
    icon: bool,
    size: (i32, i32),
}

#[derive(Clone, PartialEq)]
pub(crate) enum Name {
    Number(u16),
    Text(Vec<u16>),
}

struct Slot {
    generation: u16,
    held: Option<(Picture, Option<Origin>)>,
}

struct Table {
    lock: UnsafeCell<usize>,
    slots: UnsafeCell<Vec<Slot>>,
    /// The cursor last set, and how far it is shown or hidden.
    current: UnsafeCell<usize>,
    count: UnsafeCell<i32>,
}
unsafe impl Sync for Table {}
static TABLE: Table = Table {
    lock: UnsafeCell::new(0), slots: UnsafeCell::new(Vec::new()), current: UnsafeCell::new(usize::MAX), count: UnsafeCell::new(0),
};

fn with<R>(f: impl FnOnce(&mut Vec<Slot>) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(TABLE.lock.get());
        let r = f(&mut *TABLE.slots.get());
        ReleaseSRWLockExclusive(TABLE.lock.get());
        r
    }
}

/// A handle is a count of how often its place was used and the place; no
/// window's or menu's looks like it.
fn place(slots: &[Slot], h: Handle) -> Option<usize> {
    let v = h as usize;
    let i = (v & 0xFFFF).checked_sub(3)? / 2;
    let s = slots.get(i)?;
    (s.held.is_some() && v == handle(i, s.generation) as usize).then_some(i)
}

fn handle(i: usize, generation: u16) -> Handle {
    ((generation as usize) << 16 | (i * 2 + 3)) as Handle
}

fn keep(p: Picture, origin: Option<Origin>) -> Handle {
    with(|slots| {
        let i = match slots.iter().position(|s| s.held.is_none()) {
            Some(i) => i,
            None if slots.len() < 10_000 => {
                slots.push(Slot { generation: 0, held: None });
                slots.len() - 1
            }
            None => {
                fail(1158); // ERROR_NO_MORE_USER_HANDLES
                return null_mut();
            }
        };
        let s = &mut slots[i];
        s.generation = s.generation % 0x7FFF + 1;
        s.held = Some((p, origin));
        handle(i, s.generation)
    })
}

/// A copy of one, or none with the error set.
fn picture(h: Handle) -> Option<Picture> {
    let p = with(|s| place(s, h).and_then(|i| s[i].held.as_ref().map(|p| p.0.clone())));
    if p.is_none() {
        fail(ERROR_INVALID_CURSOR_HANDLE);
    }
    p
}

fn loaded(o: &Origin) -> Option<Handle> {
    with(|slots| slots.iter().enumerate()
        .find(|(_, s)| s.held.as_ref().is_some_and(|h| h.1.as_ref() == Some(o)))
        .map(|(i, s)| handle(i, s.generation)))
}

// ---- pixels in and out of gdi32 -------------------------------------------------

const PLAIN: [u32; 2] = [0, 0xFF_FFFF];
const BLACKONWHITE: i32 = 1;
const COLORONCOLOR: i32 = 3;

/// A header for 32-bit pixels from the top down, or for a bit each.
fn header(w: i32, h: i32, bits: u16) -> [u8; 48] {
    let mut v = [0u8; 48];
    v[0] = 40;
    v[4..8].copy_from_slice(&w.to_le_bytes());
    v[8..12].copy_from_slice(&h.to_le_bytes());
    v[12] = 1;
    v[14..16].copy_from_slice(&bits.to_le_bytes());
    v[40..44].copy_from_slice(&PLAIN[0].to_le_bytes());
    v[44..48].copy_from_slice(&PLAIN[1].to_le_bytes());
    v
}

/// A section of 32-bit pixels in a context of its own.
struct Sheet {
    dc: Handle,
    bitmap: Handle,
    was: Handle,
    at: *mut u32,
    n: usize,
}

impl Sheet {
    fn new(w: i32, h: i32) -> Option<Sheet> {
        unsafe {
            let mut at = null_mut();
            let bitmap = CreateDIBSection(null_mut(), header(w, -h, 32).as_ptr(), 0, &mut at, null_mut(), 0);
            if bitmap.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(null_mut());
            let was = SelectObject(dc, bitmap);
            Some(Sheet { dc, bitmap, was, at: at as *mut u32, n: w as usize * h as usize })
        }
    }
    fn of(w: i32, h: i32, pixels: impl Iterator<Item = u32>) -> Option<Sheet> {
        let mut s = Sheet::new(w, h)?;
        s.pixels().iter_mut().zip(pixels).for_each(|(o, v)| *o = v);
        Some(s)
    }
    fn pixels(&mut self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.at, self.n) }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.was);
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
        }
    }
}

/// How wide, high and deep a bitmap is, and its section's compression.
fn measured(bitmap: Handle) -> Option<(i32, i32, u32)> {
    let mut b = [0u8; 32];
    if unsafe { GetObjectType(bitmap) } != 7 || unsafe { GetObjectW(bitmap, 32, b.as_mut_ptr()) } == 0 {
        return None;
    }
    let at = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Some((at(4), at(8), at(16) as u32 >> 16))
}

/// A bitmap's pixels as 0xAARRGGBB, from the top down.
fn read_bitmap(bitmap: Handle, w: i32, h: i32) -> Option<Vec<u32>> {
    let mut v: Vec<u32> = alloc::vec![0; w as usize * h as usize];
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let got = GetDIBits(dc, bitmap, 0, h as u32, v.as_mut_ptr() as *mut u8, header(w, -h, 32).as_mut_ptr(), 0);
        DeleteDC(dc);
        (got == h).then_some(v)
    }
}

/// A picture as a program or a file has it, its rows as its header says,
/// read into pixels.
fn read_dib(info: *const u8, bits: *const u8, w: i32, h: i32) -> Option<Vec<u32>> {
    let mut s = Sheet::new(w, h)?;
    unsafe {
        // Not selected anywhere while it is written to.
        SelectObject(s.dc, s.was);
        let got = SetDIBits(s.dc, s.bitmap, 0, h as u32, bits, info, 0);
        SelectObject(s.dc, s.bitmap);
        if got == 0 {
            return None;
        }
    }
    Some(s.pixels().to_vec())
}

// ---- a picture from its bytes ------------------------------------------------------

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}

fn i32_at(b: &[u8], i: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// The header and colours a packed DIB begins with: how long they are.
fn head_of(b: &[u8]) -> Option<usize> {
    let size = i32_at(b, 0)? as usize;
    if size < 40 {
        // The oldest header, with three bytes a colour.
        let bits = u16_at(b, 10)?;
        return (size == 12).then(|| 12 + if bits <= 8 { 3usize << bits } else { 0 });
    }
    let bits = u16_at(b, 14)?;
    let used = i32_at(b, 32)? as usize;
    let colours = if bits <= 8 { if used == 0 || used > 1 << bits { 1 << bits } else { used } } else { used.min(256) };
    let masks = if size == 40 && i32_at(b, 16)? == 3 { 12 } else { 0 };
    Some(size + masks + colours * 4)
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G'];

/// An icon's image: a DIB twice as high as the icon, its colours above -
/// that is, first - and then which pixels let through what is behind.
fn image(b: &[u8], icon: bool, hot: (i32, i32)) -> Option<Picture> {
    if b.starts_with(PNG) || i32_at(b, 0)? < 40 {
        return None;
    }
    let (w, h2) = (i32_at(b, 4)?, i32_at(b, 8)?);
    let h = h2 / 2;
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return None;
    }
    let bits = u16_at(b, 14)?;
    if !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let head = head_of(b)?;
    let stride = |bits: usize| (w as usize * bits + 31) / 32 * 4;
    let mask_at = head + stride(bits) * h as usize;
    if b.len() < mask_at {
        return None;
    }
    let mut info = b[..head].to_vec();
    info[8..12].copy_from_slice(&h.to_le_bytes());
    let mut colour = read_dib(info.as_ptr(), b[head..].as_ptr(), w, h)?;
    let alpha = bits == 32 && colour.iter().any(|v| v >> 24 != 0);
    // Some with a fourth byte leave the mask out.
    let mask = match b.get(mask_at..mask_at + stride(1) * h as usize) {
        Some(m) => read_dib(header(w, h, 1).as_ptr(), m.as_ptr(), w, h)?.iter().map(|v| v & 1 != 0).collect(),
        None if alpha => colour.iter().map(|v| v >> 24 == 0).collect(),
        None => return None,
    };
    // Two colours, black and white, turn what is behind them over.
    let mono = bits == 1 && info.get(head - 8..) == Some(&header(1, 1, 1)[40..48]);
    if !alpha {
        colour.iter_mut().for_each(|v| *v &= 0xFF_FFFF);
    }
    Some(Picture { icon, hot, w, h, mask, colour, mono, alpha })
}

/// One of the images a group has.
#[derive(Clone, Copy)]
struct Entry {
    w: i32,
    h: i32,
    bits: i32,
    /// Its number as a resource, or where it is in the file.
    at: usize,
    len: usize,
    hot: (i32, i32),
}

/// The images of a directory: a resource's, or a file's, whose entries
/// are two bytes longer.
fn directory(b: &[u8], icon: bool, file: bool) -> Option<Vec<Entry>> {
    let n = u16_at(b, 4)?;
    if u16_at(b, 0)? != 0 || u16_at(b, 2)? != if icon { 1 } else { 2 } {
        return None;
    }
    let step = if file { 16 } else { 14 };
    (0..n).map(|i| {
        let e = b.get(6 + i * step..6 + (i + 1) * step)?;
        let whole = |v: u8| if v == 0 { 256 } else { v as i32 };
        let (a, c) = (u16_at(e, 4)? as i32, u16_at(e, 6)? as i32);
        let mut v = Entry {
            w: whole(e[0]), h: whole(e[1]), bits: a.max(1) * c, at: 0, len: i32_at(e, 8)? as usize, hot: (0, 0),
        };
        v.at = if file { i32_at(e, 12)? as usize } else { u16_at(e, 12)? };
        if !icon {
            if file {
                // A file's says where the hot spot is there, and leaves
                // the depth to the image.
                v.hot = (a, c);
                v.bits = 1;
            } else {
                // A resource's has its size in words, for both halves.
                (v.w, v.h) = (u16_at(e, 0)? as i32, u16_at(e, 2)? as i32 / 2);
            }
        }
        if v.bits == 0 {
            v.bits = match e[2] { 0 => 8, n if n <= 2 => 1, n if n <= 16 => 4, _ => 8 };
        }
        Some(v)
    }).collect()
}

/// Which of them is nearest to a size: the least difference, then the most
/// colours.
fn nearest(all: &[Entry], w: i32, h: i32, mono: bool) -> Option<usize> {
    let far = |e: &Entry| (e.w - w).abs() + (e.h - h).abs();
    let best = all.iter().map(far).min()?;
    let depth = |e: &Entry| if mono { -(e.bits - 1).abs() } else { e.bits };
    let mut found: Option<usize> = None;
    for (i, e) in all.iter().enumerate().filter(|(_, e)| far(e) == best) {
        if found.is_none_or(|f| depth(e) > depth(&all[f])) {
            found = Some(i);
        }
    }
    found
}

/// Pixels made to fill another size. Of those that fall together, black
/// ones win in a mask, and in a picture one of them is taken.
fn stretched(from: impl Iterator<Item = u32>, was: (i32, i32), is: (i32, i32), mask: bool) -> Option<Vec<u32>> {
    let from = Sheet::of(was.0, was.1, from)?;
    let mut to = Sheet::new(is.0, is.1)?;
    unsafe {
        SetStretchBltMode(to.dc, if mask { BLACKONWHITE } else { COLORONCOLOR });
        StretchBlt(to.dc, 0, 0, is.0, is.1, from.dc, 0, 0, was.0, was.1, SRCCOPY);
    }
    Some(to.pixels().to_vec())
}

impl Picture {
    fn sized(self, w: i32, h: i32) -> Option<Picture> {
        let (was, is) = ((self.w, self.h), (w, h));
        if was == is {
            return Some(self);
        }
        let mask = stretched(self.mask.iter().map(|&m| if m { PLAIN[1] } else { 0 }), was, is, true)?;
        // A whole number of halves goes up.
        let hot = |at: i32, from: i32, to: i32| (2 * at as i64 * to as i64 + from as i64).div_euclid(2 * from as i64) as i32;
        Some(Picture {
            mask: mask.iter().map(|&v| v & 1 != 0).collect(),
            colour: stretched(self.colour.iter().copied(), was, is, self.mono)?,
            hot: (hot(self.hot.0, self.w, w), hot(self.hot.1, self.h, h)),
            w, h, ..self
        })
    }
}

// ---- where pictures come from ----------------------------------------------------------

const RT_CURSOR: u16 = 1;
const RT_BITMAP: u16 = 2;
const RT_ICON: u16 = 3;
const RT_GROUP_CURSOR: u16 = 12;
const RT_GROUP_ICON: u16 = 14;

extern "win64" fn one_is_enough(_: Handle, _: *const u16, _: *const u16, seen: isize) -> i32 {
    unsafe { *(seen as *mut bool) = true };
    0
}

/// Whether a module has any resources: its header says where they are.
unsafe fn has_resources(module: Handle) -> bool {
    unsafe {
        let module = if module.is_null() { GetModuleHandleW(core::ptr::null()) } else { module };
        // One loaded as data has its lowest bits set.
        let at = (module as usize & !3) as *const u8;
        let header = (at.add(0x3C) as *const u32).read_unaligned() as usize;
        // The third directory of a 64-bit image's optional header.
        (at.add(header + 0x88 + 2 * 8) as *const u32).read_unaligned() != 0
    }
}

/// A resource's bytes. The error says whether it is the name, the whole
/// kind or any resource at all that a module does not have.
fn resource(module: Handle, name: &Name, kind: u16) -> Option<&'static [u8]> {
    let kind = kind as usize as *const u16;
    let mut text;
    let name = match name {
        Name::Number(n) => *n as usize as *const u16,
        Name::Text(t) => {
            text = t.clone();
            text.push(0);
            text.as_ptr()
        }
    };
    unsafe {
        let found = FindResourceW(module, name, kind);
        if found.is_null() {
            let mut any = false;
            EnumResourceNamesW(module, kind, one_is_enough, &raw mut any as isize);
            fail(match any {
                true => ERROR_RESOURCE_NAME_NOT_FOUND,
                false if has_resources(module) => ERROR_RESOURCE_TYPE_NOT_FOUND,
                false => ERROR_RESOURCE_DATA_NOT_FOUND,
            });
            return None;
        }
        let at = LoadResource(module, found) as *const u8;
        (!at.is_null()).then(|| core::slice::from_raw_parts(at, SizeofResource(module, found) as usize))
    }
}

fn file(name: &[u16]) -> Option<Vec<u8>> {
    let mut name = name.to_vec();
    name.push(0);
    unsafe {
        // GENERIC_READ, shared for reading, and it must be there.
        let f = CreateFileW(name.as_ptr(), 0x8000_0000, 1, core::ptr::null(), 3, 0, null_mut());
        if f as isize == -1 {
            return None;
        }
        let n = GetFileSize(f, null_mut());
        let mut v = Vec::new();
        // Nothing this reads is anywhere near as long.
        if n < 1 << 28 && v.try_reserve_exact(n as usize).is_ok() {
            v.resize(n as usize, 0);
            let mut got = 0;
            if ReadFile(f, v.as_mut_ptr(), n, &mut got, null_mut()) == 0 {
                got = 0;
            }
            v.truncate(got as usize);
        }
        CloseHandle(f);
        Some(v)
    }
}

/// What a load wants the picture to be: a size, or the first one's own.
fn wanted(all: &[Entry], cx: i32, cy: i32, usual: bool) -> Option<(i32, i32)> {
    let one = |given: i32, own: i32| if given != 0 { given.saturating_abs() } else if usual { USUAL } else { own };
    let first = all.first()?;
    Some((one(cx, first.w), one(cy, first.h)))
}

const LR_MONOCHROME: u32 = 0x1;
const LR_LOADFROMFILE: u32 = 0x10;
const LR_DEFAULTSIZE: u32 = 0x40;
const LR_CREATEDIBSECTION: u32 = 0x2000;
const LR_SHARED: u32 = 0x8000;

/// The icon or cursor nearest to a size, of those `read` can get at.
fn pick(mut all: Vec<Entry>, cx: i32, cy: i32, flags: u32, read: impl Fn(&Entry) -> Option<Picture>) -> Option<Picture> {
    let (w, h) = wanted(&all, cx, cy, flags & LR_DEFAULTSIZE != 0)?;
    while let Some(i) = nearest(&all, w, h, flags & LR_MONOCHROME != 0) {
        let e = all.swap_remove(i);
        if let Some(p) = read(&e) {
            return p.sized(w, h);
        }
    }
    None
}

fn load_icon(module: Handle, name: &Name, icon: bool, cx: i32, cy: i32, flags: u32) -> Option<Picture> {
    if flags & LR_LOADFROMFILE != 0 {
        let Name::Text(name) = name else {
            fail(ERROR_INVALID_PARAMETER);
            return None;
        };
        let b = file(name)?;
        // Either kind of file will do for either.
        let is_icon = u16_at(&b, 2) == Some(1);
        fail(0);
        return pick(directory(&b, is_icon, true)?, cx, cy, flags, |e| {
            let hot = if is_icon { (e.w / 2, e.h / 2) } else { e.hot };
            image(b.get(e.at..e.at.checked_add(e.len)?)?, icon, hot)
        });
    }
    let group = resource(module, name, if icon { RT_GROUP_ICON } else { RT_GROUP_CURSOR })?;
    let one = if icon { RT_ICON } else { RT_CURSOR };
    let p = pick(directory(group, icon, false)?, cx, cy, flags, |e| {
        let b = resource(module, &Name::Number(e.at as u16), one)?;
        resource_image(b, icon)
    });
    if p.is_none() {
        fail(ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    p
}

/// A cursor's image as a resource begins with its hot spot; an icon's is
/// its middle.
fn resource_image(b: &[u8], icon: bool) -> Option<Picture> {
    if icon {
        let mut p = image(b, true, (0, 0))?;
        p.hot = (p.w / 2, p.h / 2);
        return Some(p);
    }
    image(b.get(4..)?, false, (u16_at(b, 0)? as i32, u16_at(b, 2)? as i32))
}

/// A bitmap from a packed DIB, its pixels where `bits` is.
fn load_bitmap(b: &[u8], bits: usize, cx: i32, cy: i32, flags: u32) -> Option<Handle> {
    let short = i32_at(b, 0)? == 12;
    let (w, h, depth) = if short { (u16_at(b, 4)? as i32, u16_at(b, 6)? as i32, u16_at(b, 10)?) }
        else { (i32_at(b, 4)?, i32_at(b, 8)?, u16_at(b, 14)?) };
    let head = head_of(b)?;
    let high = h.checked_abs()?;
    let stride = (w as usize).checked_mul(depth)?.div_ceil(32) * 4;
    if w <= 0 || h == 0 || w > 0xFFFF || high > 0xFFFF || b.len() < head || b.len().saturating_sub(bits) < stride * high as usize {
        return None;
    }
    let usual = |given: i32, own: i32| if given == 0 { own } else { given.saturating_abs() };
    let (cx, cy) = (usual(cx, w), usual(cy, high));
    unsafe {
        let mut at = null_mut();
        let two = depth == 1 && !short && b.get(head - 8..head) == Some(&header(1, 1, 1)[40..48]);
        let made = if flags & LR_CREATEDIBSECTION != 0 {
            let mut info = b[..head].to_vec();
            if !short {
                info[4..8].copy_from_slice(&cx.to_le_bytes());
                info[8..12].copy_from_slice(&(if h < 0 { -cy } else { cy }).to_le_bytes());
            }
            CreateDIBSection(null_mut(), info.as_ptr(), 0, &mut at, null_mut(), 0)
        } else if two || flags & LR_MONOCHROME != 0 {
            CreateBitmap(cx, cy, 1, 1, core::ptr::null())
        } else {
            of_the_screen(cx, cy)
        };
        if made.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        if (cx, cy) == (w, high) {
            SetDIBits(dc, made, 0, high as u32, b[bits..].as_ptr(), b.as_ptr(), 0);
        } else {
            let was = SelectObject(dc, made);
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(dc, 0, 0, cx, cy, 0, 0, w, high, b[bits..].as_ptr(), b.as_ptr(), 0, SRCCOPY);
            SelectObject(dc, was);
        }
        DeleteDC(dc);
        Some(made)
    }
}

/// A bitmap like the screen's.
fn of_the_screen(w: i32, h: i32) -> Handle {
    unsafe {
        let screen = draw::GetDC(null_mut());
        let b = CreateCompatibleBitmap(screen, w, h);
        draw::ReleaseDC(null_mut(), screen);
        b
    }
}

fn load(module: Handle, name: Name, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle {
    let icon = match kind {
        0 => {
            if flags & LR_LOADFROMFILE != 0 {
                let Name::Text(t) = &name else {
                    fail(ERROR_INVALID_PARAMETER);
                    return null_mut();
                };
                let Some(b) = file(t) else { return null_mut() };
                fail(0);
                if !b.starts_with(b"BM") {
                    return null_mut();
                }
                let at = i32_at(&b, 10).unwrap_or(0) as usize;
                return b.get(14..).filter(|_| at >= 14).and_then(|d| load_bitmap(d, at - 14, cx, cy, flags)).unwrap_or(null_mut());
            }
            let Some(b) = resource(module, &name, RT_BITMAP) else { return null_mut() };
            return head_of(b).and_then(|bits| load_bitmap(b, bits, cx, cy, flags)).unwrap_or(null_mut());
        }
        1 => true,
        2 => false,
        _ => {
            fail(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
    };
    if module.is_null() && flags & LR_LOADFROMFILE == 0 {
        // The system's own, which are shared however they are asked for.
        let Name::Number(id) = name else {
            fail(if icon { ERROR_RESOURCE_TYPE_NOT_FOUND } else { ERROR_RESOURCE_NAME_NOT_FOUND });
            return null_mut();
        };
        let Some(h) = system(id, icon) else {
            fail(if icon { ERROR_RESOURCE_TYPE_NOT_FOUND } else { ERROR_RESOURCE_NAME_NOT_FOUND });
            return null_mut();
        };
        if flags & LR_SHARED != 0 || h.is_null() {
            return h;
        }
        let Some(p) = picture(h) else { return null_mut() };
        let size = |given: i32| if given == 0 { USUAL } else { given.saturating_abs() };
        return p.sized(size(cx), size(cy)).map_or(null_mut(), |p| keep(p, None));
    }
    let shared = flags & LR_SHARED != 0 && flags & LR_LOADFROMFILE == 0;
    let origin = shared.then(|| Origin { module: module as usize, name: name.clone(), icon, size: (cx, cy) });
    if let Some(h) = origin.as_ref().and_then(loaded) {
        return h;
    }
    match load_icon(module, &name, icon, cx, cy, flags) {
        Some(p) => keep(p, origin),
        None => null_mut(),
    }
}

unsafe fn wide_name(name: *const u16) -> Name {
    if (name as usize) < 0x1_0000 { Name::Number(name as usize as u16) } else { Name::Text(unsafe { wide_at(name) }) }
}

unsafe fn narrow_name(name: *const u8) -> Name {
    if (name as usize) < 0x1_0000 { Name::Number(name as usize as u16) } else { Name::Text(unsafe { widened(name) }) }
}

macro_rules! loads {
    ($($call:ident $char:ty, $name:ident, $kind:expr, $flags:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $call(module: Handle, name: *const $char) -> Handle {
            load(module, unsafe { $name(name) }, $kind, 0, 0, $flags)
        }
    )*};
}
loads! {
    LoadCursorW u16, wide_name, 2, LR_SHARED | LR_DEFAULTSIZE;
    LoadCursorA u8, narrow_name, 2, LR_SHARED | LR_DEFAULTSIZE;
    LoadIconW u16, wide_name, 1, LR_SHARED | LR_DEFAULTSIZE;
    LoadIconA u8, narrow_name, 1, LR_SHARED | LR_DEFAULTSIZE;
    LoadBitmapW u16, wide_name, 0, 0;
    LoadBitmapA u8, narrow_name, 0, 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadImageW(module: Handle, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle {
    load(module, unsafe { wide_name(name) }, kind, cx, cy, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadImageA(module: Handle, name: *const u8, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle {
    load(module, unsafe { narrow_name(name) }, kind, cx, cy, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadCursorFromFileW(name: *const u16) -> Handle {
    load(null_mut(), Name::Text(unsafe { wide_at(name) }), 2, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadCursorFromFileA(name: *const u8) -> Handle {
    load(null_mut(), Name::Text(unsafe { widened(name) }), 2, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE)
}

/// How long a directory in memory is, which nobody says.
unsafe fn directory_at<'a>(at: *const u8) -> &'a [u8] {
    unsafe {
        let n = (at.add(4) as *const u16).read_unaligned() as usize;
        core::slice::from_raw_parts(at, 6 + 14 * n)
    }
}

/// The number of the image in a group that suits a size best.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LookupIconIdFromDirectoryEx(at: *const u8, icon: i32, cx: i32, cy: i32, flags: u32) -> i32 {
    if at.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(all) = directory(unsafe { directory_at(at) }, icon != 0, false) else { return 0 };
    wanted(&all, cx, cy, flags & LR_DEFAULTSIZE != 0)
        .and_then(|(w, h)| nearest(&all, w, h, flags & LR_MONOCHROME != 0)).map_or(0, |i| all[i].at as i32)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LookupIconIdFromDirectory(at: *const u8, icon: i32) -> i32 {
    unsafe { LookupIconIdFromDirectoryEx(at, icon, 0, 0, LR_DEFAULTSIZE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateIconFromResourceEx(b: *const u8, n: u32, icon: i32, version: u32, cx: i32, cy: i32, flags: u32) -> Handle {
    if b.is_null() || !(0x2_0000..=0x3_0000).contains(&version) {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some(p) = resource_image(unsafe { core::slice::from_raw_parts(b, n as usize) }, icon != 0) else { return null_mut() };
    let one = |given: i32, own: i32| if given != 0 { given.saturating_abs() } else if flags & LR_DEFAULTSIZE != 0 { USUAL } else { own };
    let (w, h) = (one(cx, p.w), one(cy, p.h));
    p.sized(w, h).map_or(null_mut(), |p| keep(p, None))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateIconFromResource(b: *const u8, n: u32, icon: i32, version: u32) -> Handle {
    unsafe { CreateIconFromResourceEx(b, n, icon, version, 0, 0, LR_DEFAULTSIZE) }
}

// ---- made by a program, and taken apart again -----------------------------------------------

/// `ICONINFO`.
#[repr(C)]
pub struct IconInfo {
    icon: i32,
    hot: [u32; 2],
    mask: Handle,
    colour: Handle,
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateIconIndirect(info: *const IconInfo) -> Handle {
    if info.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let i = unsafe { info.read_unaligned() };
    let made = (|| {
        let (mw, mh, _) = measured(i.mask)?;
        let (w, h, bits) = if i.colour.is_null() { (mw, mh / 2, 1) } else { measured(i.colour)? };
        let mono = i.colour.is_null();
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
            return None;
        }
        let first = read_bitmap(i.mask, mw, mh)?;
        let bit = |x: i32, y: i32| if x < mw && y < mh { first[(y * mw + x) as usize] & 1 } else { 0 };
        let all = || (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        let mask = all().map(|(x, y)| bit(x, y) != 0).collect();
        // One without colours has them below its mask.
        let mut colour: Vec<u32> = if mono { all().map(|(x, y)| bit(x, y + h) * 0xFF_FFFF).collect() }
            else { read_bitmap(i.colour, w, h)? };
        let alpha = bits == 32 && colour.iter().any(|v| v >> 24 != 0);
        if !alpha {
            colour.iter_mut().for_each(|v| *v &= 0xFF_FFFF);
        }
        let hot = if i.icon != 0 { (w / 2, h / 2) } else { (i.hot[0] as i32, i.hot[1] as i32) };
        Some(Picture { icon: i.icon != 0, hot, w, h, mask, colour, mono, alpha })
    })();
    match made {
        Some(p) => keep(p, None),
        None => null_mut(),
    }
}

/// A picture of one bit a pixel each for the mask and the colours, the
/// rows as `CreateBitmap` has them.
unsafe fn made_of_bits(icon: bool, hot: (i32, i32), w: i32, h: i32, planes: u32, bits: u32, mask: *const u8, colour: *const u8) -> Handle {
    if w <= 0 || h <= 0 || mask.is_null() || colour.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    unsafe {
        let (m, c) = if planes * bits == 1 {
            // Both in one, the mask above.
            let bytes = (w as usize).div_ceil(16) * 2 * h as usize;
            let mut both = core::slice::from_raw_parts(mask, bytes).to_vec();
            both.extend_from_slice(core::slice::from_raw_parts(colour, bytes));
            (CreateBitmap(w, 2 * h, 1, 1, both.as_ptr()), null_mut())
        } else {
            (CreateBitmap(w, h, 1, 1, mask), CreateBitmap(w, h, planes, bits, colour))
        };
        let made = CreateIconIndirect(&IconInfo { icon: icon as i32, hot: [hot.0 as u32, hot.1 as u32], mask: m, colour: c });
        DeleteObject(m);
        if !c.is_null() {
            DeleteObject(c);
        }
        made
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateCursor(_module: Handle, x: i32, y: i32, w: i32, h: i32, mask: *const u8, colour: *const u8) -> Handle {
    unsafe { made_of_bits(false, (x, y), w, h, 1, 1, mask, colour) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateIcon(_module: Handle, w: i32, h: i32, planes: u8, bits: u8, mask: *const u8, colour: *const u8) -> Handle {
    unsafe { made_of_bits(true, (0, 0), w, h, planes as u32, bits as u32, mask, colour) }
}

/// The two bitmaps are the program's own, made for it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetIconInfo(h: Handle, into: *mut IconInfo) -> i32 {
    let Some(p) = picture(h) else { return 0 };
    if into.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let stride = (p.w as usize).div_ceil(16) * 2;
    let rows = p.h as usize * if p.mono { 2 } else { 1 };
    let mut bits = alloc::vec![0u8; stride * rows];
    let below = p.colour.iter().map(|&c| c != 0).filter(|_| p.mono);
    for (i, on) in p.mask.iter().copied().chain(below).enumerate() {
        let (x, y) = (i % p.w as usize, i / p.w as usize);
        if on {
            bits[y * stride + x / 8] |= 0x80 >> (x % 8);
        }
    }
    unsafe {
        let mask = CreateBitmap(p.w, rows as i32, 1, 1, bits.as_ptr());
        let colour = if p.mono { null_mut() } else {
            let b = of_the_screen(p.w, p.h);
            let dc = CreateCompatibleDC(null_mut());
            SetDIBits(dc, b, 0, p.h as u32, p.colour.as_ptr() as *const u8, header(p.w, -p.h, 32).as_ptr(), 0);
            DeleteDC(dc);
            b
        };
        into.write_unaligned(IconInfo { icon: p.icon as i32, hot: [p.hot.0 as u32, p.hot.1 as u32], mask, colour });
    }
    1
}

/// One loaded to be shared stays, and that is no failure.
fn destroy(h: Handle) -> i32 {
    let gone = with(|slots| {
        let i = place(slots, h)?;
        if slots[i].held.as_ref().is_some_and(|p| p.1.is_none()) {
            slots[i].held = None;
        }
        Some(())
    });
    if gone.is_none() {
        fail(ERROR_INVALID_CURSOR_HANDLE);
    }
    gone.is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn DestroyIcon(h: Handle) -> i32 { destroy(h) }
#[unsafe(no_mangle)]
pub extern "win64" fn DestroyCursor(h: Handle) -> i32 { destroy(h) }

#[unsafe(no_mangle)]
pub extern "win64" fn CopyIcon(h: Handle) -> Handle {
    picture(h).map_or(null_mut(), |p| keep(p, None))
}

const LR_COPYRETURNORG: u32 = 0x4;
const LR_COPYDELETEORG: u32 = 0x8;

#[unsafe(no_mangle)]
pub extern "win64" fn CopyImage(h: Handle, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle {
    let one = |given: i32, own: i32| if given != 0 { given.saturating_abs() } else if flags & LR_DEFAULTSIZE != 0 { USUAL } else { own };
    match kind {
        0 => {
            let Some((w, high, bits)) = measured(h) else {
                fail(ERROR_INVALID_HANDLE);
                return null_mut();
            };
            let usual = |given: i32, own: i32| if given == 0 { own } else { given.saturating_abs() };
            let (tw, th) = (usual(cx, w), usual(cy, high));
            if flags & LR_COPYRETURNORG != 0 && (tw, th) == (w, high) {
                return h;
            }
            unsafe {
                let mut at = null_mut();
                let made = if flags & LR_CREATEDIBSECTION != 0 {
                    CreateDIBSection(null_mut(), header(tw, th, bits as u16).as_ptr(), 0, &mut at, null_mut(), 0)
                } else if bits == 1 || flags & LR_MONOCHROME != 0 {
                    CreateBitmap(tw, th, 1, 1, core::ptr::null())
                } else {
                    of_the_screen(tw, th)
                };
                let Some(mut from) = read_bitmap(h, w, high).filter(|_| !made.is_null()) else { return null_mut() };
                let dc = CreateCompatibleDC(null_mut());
                let head = header(w, -high, 32);
                if (tw, th) == (w, high) {
                    SetDIBits(dc, made, 0, high as u32, from.as_mut_ptr() as *const u8, head.as_ptr(), 0);
                } else {
                    let was = SelectObject(dc, made);
                    SetStretchBltMode(dc, COLORONCOLOR);
                    StretchDIBits(dc, 0, 0, tw, th, 0, 0, w, high, from.as_ptr() as *const u8, head.as_ptr(), 0, SRCCOPY);
                    SelectObject(dc, was);
                }
                DeleteDC(dc);
                if flags & LR_COPYDELETEORG != 0 {
                    DeleteObject(h);
                }
                made
            }
        }
        1 | 2 => {
            let Some(p) = picture(h) else { return null_mut() };
            let (w, high) = (one(cx, p.w), one(cy, p.h));
            if flags & LR_COPYRETURNORG != 0 && (w, high) == (p.w, p.h) {
                return h;
            }
            // It stays the icon or the cursor it was.
            let made = p.sized(w, high).map_or(null_mut(), |p| keep(p, None));
            if flags & LR_COPYDELETEORG != 0 && !made.is_null() {
                destroy(h);
            }
            made
        }
        _ => {
            fail(ERROR_INVALID_PARAMETER);
            null_mut()
        }
    }
}

// ---- drawing one ---------------------------------------------------------------------------------

const DI_MASK: u32 = 1;
const DI_IMAGE: u32 = 2;
const DI_DEFAULTSIZE: u32 = 8;

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawIconEx(
    dc: Handle, x: i32, y: i32, icon: Handle, cx: i32, cy: i32, _step: u32, brush: Handle, flags: u32,
) -> i32 {
    let Some(p) = picture(icon) else { return 0 };
    let one = |given: i32, own: i32| if given != 0 { given } else if flags & DI_DEFAULTSIZE != 0 { USUAL } else { own };
    let (w, h) = (one(cx, p.w), one(cy, p.h));
    unsafe {
        if draw::kind(dc) == 0 {
            fail(ERROR_INVALID_HANDLE);
            return 0;
        }
        // On a ground of its own, all of it comes at once.
        if !brush.is_null() && flags & (DI_MASK | DI_IMAGE) != 0 && w > 0 && h > 0 {
            if let Some(s) = Sheet::new(w, h) {
                FillRect(s.dc, &Rect { left: 0, top: 0, right: w, bottom: h }, brush);
                lay(s.dc, 0, 0, w, h, &p, flags);
                return BitBlt(dc, x, y, w, h, s.dc, 0, 0, SRCCOPY);
            }
        }
        lay(dc, x, y, w, h, &p, flags)
    }
}

fn lay(dc: Handle, x: i32, y: i32, w: i32, h: i32, p: &Picture, flags: u32) -> i32 {
    let both = flags & (DI_MASK | DI_IMAGE);
    if both == 0 {
        return 1;
    }
    unsafe {
        if both == DI_MASK | DI_IMAGE && p.alpha {
            let solid = p.colour.iter().map(|&v| {
                let a = v >> 24;
                let part = |c: u32| (v >> c & 0xFF) * a / 255 << c;
                a << 24 | part(16) | part(8) | part(0)
            });
            let Some(s) = Sheet::of(p.w, p.h, solid) else { return 0 };
            return GdiAlphaBlend(dc, x, y, w, h, s.dc, 0, 0, p.w, p.h, 0x01FF_0000);
        }
        // The pixels are colours already, whatever the context's own say.
        let (text, back) = (SetTextColor(dc, 0), SetBkColor(dc, 0xFF_FFFF));
        let mode = SetStretchBltMode(dc, if p.mono { BLACKONWHITE } else { COLORONCOLOR });
        let mut done = 1;
        if both & DI_MASK != 0 {
            let Some(s) = Sheet::of(p.w, p.h, p.mask.iter().map(|&m| if m { 0xFF_FFFF } else { 0 })) else { return 0 };
            done &= StretchBlt(dc, x, y, w, h, s.dc, 0, 0, p.w, p.h, if both & DI_IMAGE != 0 { SRCAND } else { SRCCOPY });
        }
        if both & DI_IMAGE != 0 {
            let Some(s) = Sheet::of(p.w, p.h, p.colour.iter().copied()) else { return 0 };
            done &= StretchBlt(dc, x, y, w, h, s.dc, 0, 0, p.w, p.h, if both & DI_MASK != 0 { SRCINVERT } else { SRCCOPY });
        }
        SetStretchBltMode(dc, mode);
        SetTextColor(dc, text);
        SetBkColor(dc, back);
        done
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DrawIcon(dc: Handle, x: i32, y: i32, icon: Handle) -> i32 {
    unsafe { DrawIconEx(dc, x, y, icon, 0, 0, 0, null_mut(), DI_MASK | DI_IMAGE | DI_DEFAULTSIZE) }
}

// ---- the pointer's ----------------------------------------------------------------------------------

/// The arrow, until a program says otherwise.
fn current() -> Handle {
    let v = with(|_| unsafe { *TABLE.current.get() });
    if v == usize::MAX { system(32512, false).unwrap_or(null_mut()) } else { v as Handle }
}

/// Says which cursor the pointer is over this program's windows; none for
/// no pointer at all. The one it was.
#[unsafe(no_mangle)]
pub extern "win64" fn SetCursor(h: Handle) -> Handle {
    let was = current();
    let good = with(|slots| {
        let good = h.is_null() || place(slots, h).is_some();
        if good {
            unsafe { *TABLE.current.get() = h as usize };
        }
        good
    });
    if !good {
        fail(ERROR_INVALID_CURSOR_HANDLE);
        return null_mut();
    }
    was
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCursor() -> Handle {
    current()
}

/// The pointer is shown while the count is not below zero: below it,
/// the kernel does not draw the pointer while this program is in front.
#[unsafe(no_mangle)]
pub extern "win64" fn ShowCursor(show: i32) -> i32 {
    let n = with(|_| unsafe {
        let n = &mut *TABLE.count.get();
        *n = n.saturating_add(if show != 0 { 1 } else { -1 });
        *n
    });
    crate::events::hide(n < 0);
    n
}

/// `CURSORINFO`.
#[repr(C)]
pub struct CursorInfo {
    size: u32,
    flags: u32,
    cursor: Handle,
    at: [i32; 2],
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCursorInfo(into: *mut CursorInfo) -> i32 {
    unsafe {
        if into.is_null() || (into as *const u32).read_unaligned() != 24 {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let mut at = [0i32; 2];
        crate::input::GetCursorPos(at.as_mut_ptr());
        let shown = with(|_| *TABLE.count.get()) >= 0;
        into.write_unaligned(CursorInfo { size: 24, flags: shown as u32, cursor: current(), at });
        1
    }
}

// ---- the system's own ----------------------------------------------------------------------------------

/// The numbers of the system's cursors and where each points.
const CURSORS: [(u16, i32, i32); 15] = [
    (32512, 0, 0), (32513, 8, 9), (32514, 16, 16), (32515, 16, 16), (32516, 4, 0), (32642, 8, 8), (32643, 8, 8), (32644, 11, 4),
    (32645, 4, 11), (32646, 11, 11), (32648, 8, 8), (32649, 6, 0), (32650, 0, 8), (32651, 0, 0), (32671, 6, 0),
];
const ICONS: core::ops::RangeInclusive<u16> = 32512..=32518;

/// One of the system's, made when it is first asked for. The cursors are
/// made together, in the order Windows numbers them.
fn system(id: u16, icon: bool) -> Option<Handle> {
    let origin = |id: u16, icon: bool| Origin { module: 0, name: Name::Number(id), icon, size: (0, 0) };
    if let Some(h) = loaded(&origin(id, icon)) {
        return Some(h);
    }
    if icon {
        return ICONS.contains(&id).then(|| keep(system_icon(id), Some(origin(id, true))));
    }
    // OCR_SIZE, which has no picture and is no error.
    if id == 32640 {
        fail(0);
        return Some(null_mut());
    }
    if !CURSORS.iter().any(|c| c.0 == id) {
        return None;
    }
    for &(id, x, y) in &CURSORS {
        if loaded(&origin(id, false)).is_none() {
            keep(system_cursor(id, (x, y)), Some(origin(id, false)));
        }
    }
    loaded(&origin(id, false))
}

/// Shapes laid on a square of 32 pixels: what is drawn, and in what.
struct Drawing {
    pixels: Vec<Option<u32>>,
}

const SIDE: i32 = USUAL;

impl Drawing {
    fn new() -> Drawing {
        Drawing { pixels: alloc::vec![None; (SIDE * SIDE) as usize] }
    }

    fn put(&mut self, colour: u32, inside: impl Fn(i32, i32) -> bool) {
        for (i, p) in self.pixels.iter_mut().enumerate() {
            if inside(i as i32 % SIDE, i as i32 / SIDE) {
                *p = Some(colour);
            }
        }
    }

    /// The inside of an outline, with its edge.
    fn shape(&mut self, colour: u32, outline: &[(i32, i32)]) {
        self.put(colour, |x, y| {
            let mut within = false;
            for (i, &(ax, ay)) in outline.iter().enumerate() {
                let (bx, by) = outline[(i + 1) % outline.len()];
                let turn = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
                if turn == 0 && x >= ax.min(bx) && x <= ax.max(bx) && y >= ay.min(by) && y <= ay.max(by) {
                    return true;
                }
                if (ay > y) != (by > y) && (turn > 0) == (by > ay) {
                    within = !within;
                }
            }
            within
        });
    }

    /// Twice the middle and twice how far, so that halves can be said.
    fn disc(&mut self, colour: u32, cx: i32, cy: i32, r: i32) {
        self.put(colour, |x, y| (2 * x - cx).pow(2) + (2 * y - cy).pow(2) <= r * r);
    }

    /// A line round everything drawn so far.
    fn edged(&mut self, colour: u32) {
        let was: Vec<bool> = self.pixels.iter().map(|p| p.is_some()).collect();
        let on = |x: i32, y: i32| (0..SIDE).contains(&x) && (0..SIDE).contains(&y) && was[(y * SIDE + x) as usize];
        self.put(colour, |x, y| !on(x, y) && (on(x - 1, y) || on(x + 1, y) || on(x, y - 1) || on(x, y + 1)));
    }

    fn coloured(self, icon: bool, hot: (i32, i32)) -> Picture {
        Picture {
            icon, hot, w: SIDE, h: SIDE, mono: false, alpha: true,
            mask: self.pixels.iter().map(|p| p.is_none()).collect(),
            colour: self.pixels.iter().map(|p| p.map_or(0, |c| 0xFF00_0000 | c)).collect(),
        }
    }

    /// What is drawn turns over what is behind it.
    fn turning(self, hot: (i32, i32)) -> Picture {
        Picture {
            icon: false, hot, w: SIDE, h: SIDE, mono: true, alpha: false,
            mask: alloc::vec![true; self.pixels.len()],
            colour: self.pixels.iter().map(|p| if p.is_some() { 0xFF_FFFF } else { 0 }).collect(),
        }
    }
}

const WHITE: u32 = 0xFF_FFFF;
const BLACK: u32 = 0;
const BLUE: u32 = 0x2B_6CC4;

/// A line with a head at each end, `long` to either side of a middle,
/// going (dx, dy) a step.
fn double_arrow(d: &mut Drawing, (cx, cy): (i32, i32), (dx, dy): (i32, i32), long: i32) {
    for way in [-1, 1] {
        let at = |along: i32, across: i32| (cx + way * along * dx - across * dy, cy + way * along * dy + across * dx);
        d.shape(BLACK, &[at(0, 0), at(long, 0)]);
        d.shape(BLACK, &[at(long, 0), at(long - 3, 3), at(long - 3, -3)]);
    }
}

fn system_cursor(id: u16, hot: (i32, i32)) -> Picture {
    let mut d = Drawing::new();
    let arrow = |d: &mut Drawing, x: i32, y: i32| {
        let outline = [(0, 0), (0, 15), (3, 12), (6, 18), (8, 17), (6, 11), (10, 10)].map(|p| (x + p.0, y + p.1));
        d.shape(BLACK, &outline);
        d.shape(WHITE, &[(x + 1, y + 2), (x + 1, y + 13), (x + 3, y + 11), (x + 6, y + 16), (x + 5, y + 10), (x + 8, y + 9)]);
    };
    let ring = |d: &mut Drawing, x: i32, y: i32, r: i32| {
        d.disc(BLUE, 2 * x, 2 * y, 2 * r);
        let (cx, cy) = (2 * x, 2 * y);
        d.pixels.iter_mut().enumerate().for_each(|(i, p)| {
            let (px, py) = (i as i32 % SIDE, i as i32 / SIDE);
            if (2 * px - cx).pow(2) + (2 * py - cy).pow(2) <= (2 * r - 6).pow(2) {
                *p = None;
            }
        });
    };
    match id {
        // The line between letters.
        32513 => {
            d.shape(WHITE, &[(8, 2), (8, 16)]);
            for y in [1, 17] {
                d.shape(WHITE, &[(5, y), (7, y)]);
                d.shape(WHITE, &[(9, y), (11, y)]);
            }
            return d.turning(hot);
        }
        32515 => {
            d.shape(WHITE, &[(16, 5), (16, 27)]);
            d.shape(WHITE, &[(5, 16), (27, 16)]);
            return d.turning(hot);
        }
        32514 => ring(&mut d, 16, 16, 10),
        32516 => {
            d.shape(BLACK, &[(4, 0), (8, 5), (0, 5)]);
            d.shape(BLACK, &[(3, 5), (5, 5), (5, 18), (3, 18)]);
        }
        32642 => double_arrow(&mut d, hot, (1, 1), 6),
        32643 => double_arrow(&mut d, hot, (1, -1), 6),
        32644 => double_arrow(&mut d, hot, (1, 0), 10),
        32645 => double_arrow(&mut d, hot, (0, 1), 10),
        32646 => {
            double_arrow(&mut d, hot, (1, 0), 10);
            double_arrow(&mut d, hot, (0, 1), 10);
        }
        32648 => {
            d.disc(0xC4_2B1C, 16, 16, 16);
            d.disc(WHITE, 16, 16, 10);
            d.shape(0xC4_2B1C, &[(4, 5), (5, 4), (12, 11), (11, 12)]);
        }
        // A finger, and three beside it.
        32649 => {
            d.shape(WHITE, &[(5, 1), (7, 1), (7, 9), (15, 11), (15, 17), (13, 21), (6, 21), (1, 14), (2, 12), (5, 14)]);
            for x in [8, 11] {
                d.shape(BLACK, &[(x, 10), (x, 13)]);
            }
        }
        32650 => {
            ring(&mut d, 19, 16, 7);
            arrow(&mut d, 0, 8);
        }
        32651 => {
            d.shape(BLUE, &[(14, 3), (16, 1), (19, 1), (21, 3), (21, 5), (18, 8), (18, 10), (16, 10), (16, 7), (19, 4), (18, 3), (16, 4)]);
            d.shape(BLUE, &[(16, 12), (18, 12), (18, 14), (16, 14)]);
            arrow(&mut d, 0, 0);
        }
        // A place on a map, held by the hand's point.
        32671 => {
            d.disc(BLUE, 40, 28, 12);
            d.shape(BLUE, &[(15, 16), (25, 16), (20, 24)]);
            d.disc(WHITE, 40, 28, 5);
            d.shape(WHITE, &[(5, 1), (7, 1), (7, 9), (13, 11), (13, 17), (11, 21), (6, 21), (1, 14), (2, 12), (5, 14)]);
        }
        _ => arrow(&mut d, 0, 0),
    }
    if matches!(id, 32516 | 32642..=32646) {
        d.edged(WHITE);
    } else if matches!(id, 32649 | 32671) {
        d.edged(BLACK);
    }
    d.coloured(false, hot)
}

fn system_icon(id: u16) -> Picture {
    let mut d = Drawing::new();
    let middle = (SIDE / 2, SIDE / 2);
    match id {
        32513 => {
            d.disc(0xC4_2B1C, 31, 31, 30);
            d.shape(WHITE, &[(9, 11), (11, 9), (22, 20), (20, 22)]);
            d.shape(WHITE, &[(20, 9), (22, 11), (11, 22), (9, 20)]);
        }
        32514 => {
            d.disc(BLUE, 31, 31, 30);
            d.shape(WHITE, &[(10, 12), (11, 8), (14, 6), (18, 6), (21, 9), (21, 13), (17, 16), (17, 19), (14, 19), (14, 15), (18, 11), (17, 9), (14, 9), (13, 12)]);
            d.shape(WHITE, &[(14, 22), (17, 22), (17, 25), (14, 25)]);
        }
        32515 => {
            d.shape(0xFF_B900, &[(15, 2), (16, 2), (30, 29), (1, 29)]);
            d.shape(BLACK, &[(14, 10), (17, 10), (16, 20), (15, 20)]);
            d.shape(BLACK, &[(14, 23), (17, 23), (17, 26), (14, 26)]);
        }
        32516 => {
            d.disc(BLUE, 31, 31, 30);
            d.shape(WHITE, &[(14, 7), (17, 7), (17, 10), (14, 10)]);
            d.shape(WHITE, &[(14, 13), (17, 13), (17, 25), (14, 25)]);
        }
        32518 => {
            d.shape(BLUE, &[(15, 1), (16, 1), (28, 5), (28, 16), (16, 30), (15, 30), (3, 16), (3, 5)]);
            d.shape(0xFF_B900, &[(16, 3), (26, 7), (26, 15), (16, 15)]);
            d.shape(0xFF_B900, &[(15, 16), (5, 16), (15, 28)]);
        }
        // A program's window.
        _ => {
            d.shape(0x60_6060, &[(2, 4), (29, 4), (29, 27), (2, 27)]);
            d.shape(WHITE, &[(3, 9), (28, 9), (28, 26), (3, 26)]);
            d.shape(BLUE, &[(3, 5), (28, 5), (28, 8), (3, 8)]);
        }
    }
    d.coloured(true, middle)
}
