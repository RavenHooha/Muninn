//! GDI's objects and the handles that name them.
//!
//! A handle is a number the size Windows makes its: a place in a table,
//! what kind of thing is there, and a count that changes each time the
//! place is used again - so a handle kept past its object's end is
//! refused rather than naming whatever came next. The stock objects have
//! a bit of their own and no end.
//!
//! An object selected into a device context is held by it. Deleting one
//! that is held says yes, as Windows does, and it goes when the last
//! context lets go of it.
//!
//! One lock guards the table and everything in it. A call takes it once,
//! and never while the program's own code runs.

use crate::bitmap::Bitmap;
use crate::dc::Dc;
use crate::paint::{Brush, Pen};
use crate::region::Region;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;

pub type Handle = *mut c_void;

pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_INVALID_PARAMETER: u32 = 87;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

pub fn fail(code: u32) {
    unsafe { SetLastError(code) }
}

/// What a font was asked to be: `LOGFONTW`, given back when asked. What
/// it comes to when it is drawn is settled then (text.rs).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LogFont {
    /// Height, width, escapement, orientation, weight.
    pub n: [i32; 5],
    /// Italic, underline, struck out, charset, three precisions, pitch.
    pub b: [u8; 8],
    pub face: [u16; 32],
}

pub enum Object {
    Dc(Box<Dc>),
    Region(Region),
    Bitmap(Box<Bitmap>),
    /// Entries as `PALETTEENTRY`: red lowest, the flags on top.
    Palette(Vec<u32>),
    Font(Box<LogFont>),
    Brush(Box<Brush>),
    Pen(Pen),
}

impl Object {
    /// The kind's own bits in a handle, the ones Windows uses.
    fn bits(&self) -> u32 {
        match self {
            Object::Dc(_) => 0x01,
            Object::Region(_) => 0x04,
            Object::Bitmap(_) => 0x05,
            Object::Palette(_) => 0x08,
            Object::Font(_) => 0x0A,
            Object::Brush(_) => 0x10,
            Object::Pen(p) => if p.more.is_some() { 0x50 } else { 0x30 },
        }
    }
}

struct Slot {
    handle: u32,
    object: Option<Object>,
    /// How many times it is selected.
    held: u32,
    /// Deleted, and still selected somewhere.
    ended: bool,
}

const STOCK: u32 = 0x0080_0000;
/// How many a process may have, as on Windows.
const MOST: usize = 10_000;

pub struct Gdi {
    slots: Vec<Slot>,
    free: VecDeque<u16>,
    stock: [u32; 22],
    /// How many there are that a program made, and the most there were.
    live: u32,
    peak: u32,
    /// The machine's fonts, and each as it has been asked for.
    pub fonts: crate::fonts::Fonts,
}

struct Global {
    lock: UnsafeCell<usize>,
    gdi: UnsafeCell<Gdi>,
}
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    lock: UnsafeCell::new(0),
    gdi: UnsafeCell::new(Gdi { slots: Vec::new(), free: VecDeque::new(), stock: [0; 22], live: 0, peak: 0, fonts: crate::fonts::Fonts::new() }),
};

/// The table and all in it, for as long as `f` runs.
pub fn with<R>(f: impl FnOnce(&mut Gdi) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(GLOBAL.lock.get());
        let g = &mut *GLOBAL.gdi.get();
        if g.slots.is_empty() {
            g.stock_made();
        }
        let r = f(g);
        ReleaseSRWLockExclusive(GLOBAL.lock.get());
        r
    }
}

pub fn handle(h: u32) -> Handle {
    h as usize as Handle
}

/// The number in a handle. Windows' handles are thirty-two bits, and come
/// back from a program widened with their sign or without.
pub fn number(h: Handle) -> u32 {
    let v = h as usize;
    if v >> 32 == 0 || v as i32 as isize as usize == v { v as u32 } else { 0 }
}

pub const WHITE_BRUSH: usize = 0;
pub const BLACK_PEN: usize = 7;
pub const SYSTEM_FONT: usize = 13;
pub const DEFAULT_PALETTE: usize = 15;
pub const DC_BRUSH: usize = 18;
pub const DC_PEN: usize = 19;
/// The one-by-one monochrome bitmap every new memory context has.
/// `GetStockObject` gives it out too, by this number.
pub const DEFAULT_BITMAP: usize = 21;

impl Gdi {
    fn stock_made(&mut self) {
        self.slots.push(Slot { handle: 0, object: None, held: 0, ended: false });
        let solid = |c: u32| Object::Brush(Box::new(Brush::solid(c)));
        let pen = |style: u32, c: u32| Object::Pen(Pen { style, width: 0, colour: c, more: None });
        for i in 0..22 {
            let o = match i {
                0 => solid(0xFF_FFFF),
                1 => solid(0xC0_C0C0),
                2 => solid(0x80_8080),
                3 => solid(0x40_4040),
                4 => solid(0),
                5 => Object::Brush(Box::new(Brush::none())),
                6 => pen(0, 0xFF_FFFF),
                7 => pen(0, 0),
                8 => pen(5, 0),
                10..=14 | 16 | 17 => Object::Font(Box::new(crate::text::stock_font(i))),
                DEFAULT_PALETTE => Object::Palette(crate::bitmap::system_colours()),
                DC_BRUSH => Object::Brush(Box::new(Brush::of_dc())),
                DC_PEN => Object::Pen(Pen { style: crate::paint::PEN_OF_DC, width: 0, colour: 0, more: None }),
                DEFAULT_BITMAP => Object::Bitmap(Box::new(Bitmap::monochrome(1, 1))),
                // 9 is no object, and 20 nobody's.
                _ => continue,
            };
            let h = STOCK | o.bits() << 16 | self.slots.len() as u32;
            self.stock[i] = h;
            self.slots.push(Slot { handle: h, object: Some(o), held: 0, ended: false });
        }
    }

    pub fn stock(&self, which: usize) -> u32 {
        self.stock.get(which).copied().unwrap_or(0)
    }

    /// Puts an object in the table: its handle, or none when there is no
    /// room.
    pub fn add(&mut self, o: Object) -> Handle {
        // A place rests until others have been used, and its count goes
        // round after a hundred and twenty-seven.
        let i = if self.slots.len() < 256 || self.free.is_empty() {
            if self.slots.len() >= MOST {
                match self.free.pop_front() {
                    Some(i) => i as usize,
                    None => return null_mut(),
                }
            } else {
                self.slots.push(Slot { handle: 0, object: None, held: 0, ended: false });
                self.slots.len() - 1
            }
        } else {
            self.free.pop_front().map_or(0, |i| i as usize)
        };
        let s = &mut self.slots[i];
        let count = (s.handle >> 24) % 127 + 1;
        s.handle = count << 24 | o.bits() << 16 | i as u32;
        s.object = Some(o);
        s.held = 0;
        s.ended = false;
        let h = s.handle;
        self.live += 1;
        self.peak = self.peak.max(self.live);
        handle(h)
    }

    /// A stock object that is not one of Windows' twenty-two: a system
    /// colour's brush, which nobody can delete.
    pub fn add_lasting(&mut self, o: Object) -> Handle {
        let h = STOCK | o.bits() << 16 | self.slots.len() as u32;
        self.slots.push(Slot { handle: h, object: Some(o), held: 0, ended: false });
        handle(h)
    }

    fn slot(&mut self, h: u32) -> Option<&mut Slot> {
        self.slots.get_mut((h & 0xFFFF) as usize).filter(|s| h != 0 && s.handle == h && s.object.is_some())
    }

    pub fn object(&self, h: Handle) -> Option<&Object> {
        self.get(number(h))
    }

    pub fn get(&self, h: u32) -> Option<&Object> {
        self.slots.get((h & 0xFFFF) as usize).filter(|s| h != 0 && s.handle == h)?.object.as_ref()
    }

    pub fn object_mut(&mut self, h: Handle) -> Option<&mut Object> {
        self.slot(number(h))?.object.as_mut()
    }

    pub fn region(&self, h: Handle) -> Option<&Region> {
        match self.object(h)? {
            Object::Region(r) => Some(r),
            _ => None,
        }
    }

    pub fn region_mut(&mut self, h: Handle) -> Option<&mut Region> {
        match self.object_mut(h)? {
            Object::Region(r) => Some(r),
            _ => None,
        }
    }

    pub fn bitmap(&self, h: u32) -> Option<&Bitmap> {
        match self.get(h)? {
            Object::Bitmap(b) => Some(b),
            _ => None,
        }
    }

    pub fn bitmap_mut(&mut self, h: u32) -> Option<&mut Bitmap> {
        match self.slot(h)?.object.as_mut()? {
            Object::Bitmap(b) => Some(b),
            _ => None,
        }
    }

    pub fn palette(&self, h: u32) -> Option<&Vec<u32>> {
        match self.get(h)? {
            Object::Palette(p) => Some(p),
            _ => None,
        }
    }

    pub fn dc(&self, h: Handle) -> Option<&Dc> {
        match self.object(h)? {
            Object::Dc(d) => Some(d),
            _ => None,
        }
    }

    pub fn dc_mut(&mut self, h: Handle) -> Option<&mut Dc> {
        match self.object_mut(h)? {
            Object::Dc(d) => Some(d),
            _ => None,
        }
    }

    pub fn is_stock(h: u32) -> bool {
        h & STOCK != 0
    }

    /// Selected once more.
    pub fn hold(&mut self, h: u32) {
        if let Some(s) = self.slot(h) {
            s.held += 1;
        }
    }

    pub fn held(&mut self, h: u32) -> u32 {
        self.slot(h).map_or(0, |s| s.held)
    }

    /// Selected once less; gone, if it was only waiting for that.
    pub fn release(&mut self, h: u32) {
        let gone = self.slot(h).is_some_and(|s| {
            s.held = s.held.saturating_sub(1);
            s.held == 0 && s.ended
        });
        if gone {
            self.take(h);
        }
    }

    fn take(&mut self, h: u32) -> Option<Object> {
        let o = self.slot(h)?.object.take();
        self.free.push_back((h & 0xFFFF) as u16);
        self.live -= o.is_some() as u32;
        o
    }

    /// `DeleteObject`, for every kind.
    fn delete(&mut self, h: u32) -> bool {
        if h & STOCK != 0 {
            return self.get(h).is_some();
        }
        let Some(s) = self.slot(h) else { return false };
        if s.held > 0 {
            s.ended = true;
            return true;
        }
        match self.take(h) {
            Some(Object::Dc(d)) => {
                for s in core::iter::once(&d.now).chain(&d.saved) {
                    for o in s.selected() {
                        self.let_go(o);
                    }
                }
            }
            // What its pattern was made from is its own.
            Some(_) => {}
            None => return false,
        }
        true
    }
}

// ---- the calls every kind shares ----------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteObject(h: Handle) -> i32 {
    with(|g| g.delete(number(h))) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteDC(h: Handle) -> i32 {
    with(|g| match g.object(h) {
        Some(Object::Dc(_)) => g.delete(number(h)),
        // An old context's handle is quietly nothing; another kind of
        // object's, or none at all, is an error.
        o => {
            if o.is_some() || h.is_null() {
                fail(ERROR_INVALID_HANDLE);
            }
            false
        }
    }) as i32
}

/// Recordings of drawing. None can be made here, so no handle is one, and
/// Windows says that of any handle that is not.
#[unsafe(no_mangle)]
pub extern "win64" fn DeleteMetaFile(_: Handle) -> i32 {
    fail(ERROR_INVALID_HANDLE);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteEnhMetaFile(_: Handle) -> i32 {
    fail(ERROR_INVALID_HANDLE);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetStockObject(which: i32) -> Handle {
    with(|g| handle(g.stock(which as usize)))
}

/// OBJ_PEN 1, OBJ_BRUSH 2, OBJ_DC 3, OBJ_PAL 5, OBJ_FONT 6, OBJ_BITMAP 7,
/// OBJ_REGION 8, OBJ_MEMDC 10.
#[unsafe(no_mangle)]
pub extern "win64" fn GetObjectType(h: Handle) -> u32 {
    let kind = with(|g| Some(match g.object(h)? {
        Object::Pen(p) => if p.more.is_some() { 11 } else { 1 },
        Object::Brush(_) => 2,
        Object::Dc(d) => if d.memory() { 10 } else { 3 },
        Object::Palette(_) => 5,
        Object::Font(_) => 6,
        Object::Bitmap(_) => 7,
        Object::Region(_) => 8,
    }));
    kind.unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        0
    })
}

/// What an object is, as the structure it was made from. The size it
/// needs, when there is nowhere to put it.
unsafe fn describe(h: Handle, room: i32, out: *mut u8, wide: bool) -> i32 {
    let mut said = [0u8; 104];
    let r = with(|g| {
        // A stock font is Windows' own by name where there are font files
        // to draw one from, and where there are none it is the cell font,
        // which is then what it is described as.
        let cell = matches!(g.object(h), Some(Object::Font(_))) && Gdi::is_stock(number(h)) && !g.fonts.any();
        let mut put = |bytes: &[u8]| {
            said[..bytes.len()].copy_from_slice(bytes);
            bytes.len() as i32
        };
        Some(match g.object(h)? {
            Object::Font(f) => {
                let f = if cell { crate::text::own_font() } else { **f };
                let whole = unsafe { core::slice::from_raw_parts(&raw const f as *const u8, 92) };
                let n = if wide {
                    put(whole)
                } else {
                    let mut narrow = [0u8; 60];
                    narrow[..28].copy_from_slice(&whole[..28]);
                    crate::text::narrow_face(&f.face, &mut narrow[28..]);
                    put(&narrow)
                };
                // As much of it as there is room for.
                if out.is_null() { (n, n) } else { (n.min(room.max(0)), 0) }
            }
            Object::Brush(b) => (put(&b.described()), 0),
            Object::Pen(p) => match &p.more {
                None => (put(&p.described()), 16),
                Some(more) => {
                    let (bytes, n) = p.described_whole(more);
                    (put(&bytes[..n]), n as i32)
                }
            },
            Object::Palette(p) => (put(&(p.len() as u16).to_le_bytes()), 2),
            Object::Bitmap(b) => {
                let v = b.described();
                let n = if b.section() && room >= 104 { 104 } else { 32 };
                put(&v);
                (n, n)
            }
            Object::Region(_) | Object::Dc(_) => {
                fail(ERROR_INVALID_HANDLE);
                (0, 0)
            }
        })
    });
    let Some((n, need)) = r else { return 0 };
    if out.is_null() {
        return n;
    }
    // A pen or a bitmap is described whole or not at all; a brush's size
    // is not looked at closely, but no more is written than there is room
    // for.
    if room < need {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(said.as_ptr(), out, n.min(room.max(0)) as usize) };
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetObjectW(h: Handle, room: i32, out: *mut u8) -> i32 {
    unsafe { describe(h, room, out, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetObjectA(h: Handle, room: i32, out: *mut u8) -> i32 {
    unsafe { describe(h, room, out, false) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnrealizeObject(_object: Handle) -> i32 {
    1
}

/// Shows what has been drawn on windows and not yet shown. Drawing here
/// is done when its call returns; what waits is the glass.
#[unsafe(no_mangle)]
pub extern "win64" fn GdiFlush() -> i32 {
    crate::dc::shown();
    1
}

/// How many objects the program has, for user32's `GetGuiResources`, or the
/// most it had at once. The stock ones are not its own.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_gdi_objects(most: i32) -> u32 {
    with(|g| if most != 0 { g.peak } else { g.live })
}
