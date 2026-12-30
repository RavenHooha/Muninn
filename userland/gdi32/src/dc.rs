//! Device contexts: where drawing goes, and everything it is done with.
//!
//! A context is a record: what is selected into it, its colours and
//! modes, where its coordinates fall, what it is clipped to, and its
//! saved states. What it draws on is found when it is drawn on: a memory
//! context's bitmap, or a window's surface as the kernel has it that
//! moment - a window made another size has its pixels somewhere else, and
//! a context kept across that follows it.
//!
//! The screen itself can be asked about and measured by, not drawn on:
//! it is the kernel's. Drawing on such a context fails with
//! ERROR_NOT_SUPPORTED, reading its pixels too.

use crate::bitmap::{swapped, Canvas, Colours, Format};
use crate::heap::round;
use crate::object::{self, fail, handle, number, with, Gdi, Handle, Object, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::region::{Rect, Region, COMPLEXREGION, ERROR, RGN_AND, RGN_COPY, RGN_DIFF};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64;
}

/// Where a window's pixels are and its size; putting them on the glass;
/// what the display is.
const LOCATE: u64 = 1;
const PRESENT: u64 = 3;
const DISPLAY: u64 = 7;
const REFUSED: u64 = u64::MAX;

// ---- coordinates ---------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Xform {
    pub m11: f32,
    pub m12: f32,
    pub m21: f32,
    pub m22: f32,
    pub dx: f32,
    pub dy: f32,
}

const SAME: Xform = Xform { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, dx: 0.0, dy: 0.0 };

/// The same six numbers, wider: x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy)]
pub struct Map {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl From<Xform> for Map {
    fn from(x: Xform) -> Map {
        Map { a: x.m11 as f64, b: x.m12 as f64, c: x.m21 as f64, d: x.m22 as f64, e: x.dx as f64, f: x.dy as f64 }
    }
}

/// To the nearest whole number, a half going away from nothing.
fn away(v: f64) -> i32 {
    if v < 0.0 { -round(-v) } else { round(v) }
}

impl Map {
    /// This one and then the other.
    pub fn then(&self, o: &Map) -> Map {
        Map {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            e: self.e * o.a + self.f * o.c + o.e,
            f: self.e * o.b + self.f * o.d + o.f,
        }
    }

    pub fn at(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// A point given in whole units, to the pixel.
    pub fn point(&self, x: i32, y: i32) -> (i32, i32) {
        let p = self.fine(x, y);
        (round(p.0), round(p.1))
    }

    /// The same to a sixteenth of a pixel, which is all Windows keeps.
    pub fn fine(&self, x: i32, y: i32) -> (f64, f64) {
        let p = self.at(x as f64, y as f64);
        (round(p.0 * 16.0) as f64 / 16.0, round(p.1 * 16.0) as f64 / 16.0)
    }

    /// From pixels to the program's units, for `unpoint`. Windows is less
    /// exact this way: single floats, moved by whole units.
    pub fn back(&self) -> Option<Map> {
        let m = self.inverse()?;
        let f = |v: f64| v as f32 as f64;
        Some(Map { a: f(m.a), b: f(m.b), c: f(m.c), d: f(m.d), e: away(m.e) as f64, f: away(m.f) as f64 })
    }

    pub fn unpoint(&self, x: i32, y: i32) -> (i32, i32) {
        let p = self.at(x as f64, y as f64);
        (away(p.0), away(p.1))
    }

    /// Moves things and nothing more.
    pub fn plain(&self) -> bool {
        self.a == 1.0 && self.d == 1.0 && self.straight()
    }

    /// Upright rectangles stay so.
    pub fn straight(&self) -> bool {
        self.b == 0.0 && self.c == 0.0
    }

    pub fn inverse(&self) -> Option<Map> {
        let k = self.a * self.d - self.b * self.c;
        if k == 0.0 {
            return None;
        }
        Some(Map {
            a: self.d / k, b: -self.b / k, c: -self.c / k, d: self.a / k,
            e: (self.c * self.f - self.d * self.e) / k,
            f: (self.b * self.e - self.a * self.f) / k,
        })
    }

    /// Where an upright rectangle's corners go; its sides may change
    /// places.
    pub fn corners(&self, r: &Rect) -> Rect {
        let (l, t) = self.point(r.left, r.top);
        let (r, b) = self.point(r.right, r.bottom);
        Rect::new(l, t, r, b)
    }

    /// The pixels a rectangle covers.
    pub fn region(&self, r: &Rect) -> Region {
        if self.straight() {
            return Region::rect(self.corners(r));
        }
        let p = |x: i32, y: i32| {
            let p = self.point(x, y);
            (p.0 as f64, p.1 as f64)
        };
        Region::of_outlines(&[alloc::vec![p(r.left, r.top), p(r.right, r.top), p(r.right, r.bottom), p(r.left, r.bottom)]], true)
    }
}

// ---- the record ------------------------------------------------------------

/// What `SaveDC` keeps and `RestoreDC` brings back: everything but what
/// the context draws on.
#[derive(Clone)]
pub struct State {
    pub brush: u32,
    pub pen: u32,
    pub font: u32,
    pub palette: u32,
    pub bitmap: u32,
    pub text: u32,
    pub back: u32,
    pub back_mode: i32,
    pub rop2: i32,
    pub stretch: i32,
    pub fill_mode: i32,
    pub graphics: i32,
    pub align: u32,
    pub arc: i32,
    pub dc_brush: u32,
    pub dc_pen: u32,
    pub brush_org: (i32, i32),
    pub at: (i32, i32),
    map_mode: i32,
    /// MM_ISOTROPIC's extents are yet to be made even.
    uneven: bool,
    window_org: (i32, i32),
    window_ext: (i32, i32),
    view_org: (i32, i32),
    view_ext: (i32, i32),
    world: Xform,
    clip: Option<Region>,
    /// What is being drawn into a path, or was (path.rs).
    pub path: crate::path::Path,
    pub miter: f32,
}

impl State {
    pub fn selected(&self) -> [u32; 5] {
        [self.brush, self.pen, self.font, self.palette, self.bitmap]
    }

    pub fn map(&self) -> Map {
        if self.uneven {
            let mut s = self.clone();
            even(&mut s);
            return s.map();
        }
        let (sx, sy) = (self.view_ext.0 as f64 / self.window_ext.0 as f64, self.view_ext.1 as f64 / self.window_ext.1 as f64);
        let page = Map {
            a: sx, b: 0.0, c: 0.0, d: sy,
            e: self.view_org.0 as f64 - self.window_org.0 as f64 * sx,
            f: self.view_org.1 as f64 - self.window_org.1 as f64 * sy,
        };
        if self.world == SAME { page } else { Map::from(self.world).then(&page) }
    }
}

/// A window, for its context.
pub struct OnWindow {
    pub window: Handle,
    /// The kernel's number for the window whose surface it is, or none
    /// where nothing drawn is ever seen: a window only for messages.
    glass: Option<u64>,
    /// Where the window is on that surface; none for all of it, whatever
    /// size it becomes.
    place: Option<Rect>,
    /// What `SetWindowRgn` cut it to.
    shape: Option<Region>,
}

pub enum Kind {
    Memory,
    Screen,
    Window(OnWindow),
}

pub struct Dc {
    pub kind: Kind,
    pub now: State,
    pub saved: Vec<State>,
}

/// What a context draws on: the pixels, its own (0, 0) at the canvas's,
/// and which of them it may touch - all of them there to be touched.
pub struct Target {
    pub canvas: Canvas,
    pub clip: Region,
}

/// Windows drawn on and not shown since, a bit each.
static DRAWN: AtomicU32 = AtomicU32::new(0);

pub fn shown() {
    let drawn = DRAWN.swap(0, Ordering::Relaxed);
    for g in 0..32 {
        if drawn & 1 << g != 0 {
            unsafe { muninn_window(PRESENT, g, 0, 0) };
        }
    }
}

/// The panel's width, height and refresh in millihertz.
fn screen() -> [u32; 5] {
    let mut v = [0u32; 5];
    if unsafe { muninn_window(DISPLAY, v.as_mut_ptr() as u64, 0, 0) } == REFUSED {
        v = [0; 5];
    }
    v
}

fn screen_rect() -> Rect {
    let v = screen();
    Rect::new(0, 0, v[0] as i32, v[1] as i32)
}

impl Dc {
    pub fn memory(&self) -> bool {
        matches!(self.kind, Kind::Memory)
    }

    /// The pixels, and which of them are this context's.
    pub fn canvas(&self, g: &Gdi) -> Option<(Canvas, Region)> {
        match &self.kind {
            Kind::Memory => {
                let c = g.bitmap(self.now.bitmap)?.canvas();
                let all = Region::rect(Rect::new(0, 0, c.w, c.h));
                Some((c, all))
            }
            Kind::Screen => None,
            Kind::Window(on) => {
                let format = Format { bits: 32, colours: Colours::Plain };
                let mut size = [0u32; 2];
                let at = on.glass.map_or(REFUSED, |n| unsafe { muninn_window(LOCATE, n, size.as_mut_ptr() as u64, 0) });
                if at == REFUSED {
                    return Some((Canvas { at: null_mut(), stride: 0, w: 0, h: 0, format }, Region::default()));
                }
                let (w, h) = (size[0] as i32, size[1] as i32);
                let whole = Rect::new(0, 0, w, h);
                let place = on.place.unwrap_or(whole);
                let mut mine = Region::rect(place.and(&whole).moved(-place.left, -place.top));
                if place.empty() {
                    mine = Region::default();
                }
                if let Some(s) = &on.shape {
                    mine = mine.combined(s, RGN_AND);
                }
                let stride = w as isize * 4;
                let at = (at as *mut u8).wrapping_offset(place.top as isize * stride + place.left as isize * 4);
                Some((Canvas { at, stride, w: place.right - place.left, h: place.bottom - place.top, format }, mine))
            }
        }
    }

    /// What it may draw on, its clipping done.
    pub fn target(&self, g: &Gdi) -> Option<Target> {
        let (canvas, mine) = self.canvas(g)?;
        if let Kind::Window(OnWindow { glass: Some(n), .. }) = self.kind {
            DRAWN.fetch_or(1 << (n & 31), Ordering::Relaxed);
        }
        let clip = match &self.now.clip {
            Some(c) => mine.combined(c, RGN_AND),
            None => mine,
        };
        Some(Target { canvas, clip })
    }

    /// Everything it could reach with nothing clipped.
    fn reach(&self, g: &Gdi) -> Region {
        match self.kind {
            Kind::Screen => Region::rect(screen_rect()),
            _ => self.canvas(g).map_or(Region::default(), |c| c.1),
        }
    }

    fn visible(&self, g: &Gdi) -> Region {
        match &self.now.clip {
            Some(c) => self.reach(g).combined(c, RGN_AND),
            None => self.reach(g),
        }
    }

    /// A `COLORREF` as 0x00RRGGBB. With its top byte one it is a number
    /// in the palette.
    pub fn rgb(&self, g: &Gdi, c: u32) -> u32 {
        if c >> 24 & 1 != 0 {
            let p = g.palette(self.now.palette);
            return swapped(p.and_then(|p| p.get((c & 0xFFFF) as usize).or(p.first())).copied().unwrap_or(0));
        }
        swapped(c)
    }
}

/// Looks a context up and gives it to `f`; says ERROR_INVALID_HANDLE for
/// one there is not, and ERROR_NOT_SUPPORTED for one nothing can draw on.
pub fn drawing<R>(dc: Handle, f: impl FnOnce(&mut Gdi, &Target, State) -> R) -> Option<R> {
    with(|g| {
        let Some(d) = g.dc(dc) else {
            fail(ERROR_INVALID_HANDLE);
            return None;
        };
        let Some(t) = d.target(g) else {
            fail(ERROR_NOT_SUPPORTED);
            return None;
        };
        let now = d.now.clone();
        Some(f(g, &t, now))
    })
}

fn new(g: &mut Gdi, kind: Kind) -> Handle {
    let now = State {
        brush: g.stock(object::WHITE_BRUSH),
        pen: g.stock(object::BLACK_PEN),
        font: g.stock(object::SYSTEM_FONT),
        palette: g.stock(object::DEFAULT_PALETTE),
        bitmap: g.stock(object::DEFAULT_BITMAP),
        text: 0, back: 0xFF_FFFF, back_mode: 2, rop2: 13, stretch: 1, fill_mode: 1, graphics: 1, align: 0, arc: 1,
        dc_brush: 0xFF_FFFF, dc_pen: 0, brush_org: (0, 0), at: (0, 0),
        map_mode: 1, uneven: false, window_org: (0, 0), window_ext: (1, 1), view_org: (0, 0), view_ext: (1, 1), world: SAME, clip: None,
        path: crate::path::Path::default(), miter: 10.0,
    };
    g.add(Object::Dc(Box::new(Dc { kind, now, saved: Vec::new() })))
}

// ---- making and ending -------------------------------------------------------

/// A context in memory. It takes nothing from the one it is like but the
/// wish to be: a new one has the one-pixel monochrome bitmap.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateCompatibleDC(dc: Handle) -> Handle {
    with(|g| {
        if !dc.is_null() && g.dc(dc).is_none() {
            fail(ERROR_INVALID_HANDLE);
            return null_mut();
        }
        new(g, Kind::Memory)
    })
}

const ERROR_INVALID_PRINTER_NAME: u32 = 1801;

/// The display, by its driver's name or by its own. Any other device is a
/// printer, and there are none.
fn device(driver: &[u16], name: &[u16]) -> Handle {
    let is = |s: &[u16], want: &[u8]| s.len() == want.len()
        && s.iter().zip(want).all(|(&c, &w)| c < 128 && (c as u8).eq_ignore_ascii_case(&w));
    let display = |s: &[u16]| s.len() > 11 && is(&s[..11], b"\\\\.\\DISPLAY");
    if is(driver, b"DISPLAY") || display(driver) || display(name) {
        return with(|g| new(g, Kind::Screen));
    }
    if !name.is_empty() {
        fail(ERROR_INVALID_PRINTER_NAME);
    }
    null_mut()
}

macro_rules! devices {
    ($($name:ident $t:ty, $text:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $name(driver: *const $t, device_: *const $t, _output: *const $t, _mode: *const u8) -> Handle {
            unsafe { device(&crate::text::$text(driver, None), &crate::text::$text(device_, None)) }
        }
    )*};
}
devices! {
    CreateDCW u16, wide_from;
    CreateICW u16, wide_from;
    CreateDCA u8, wide_of;
    CreateICA u8, wide_of;
}

/// For user32: a context for a window. `glass` is the kernel's number for
/// the surface it is on, or `u64::MAX` for a window nothing shows;
/// `place` where it is on that, or null for all of it; `shape` a region
/// it is cut to, or null.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_window_dc(window: Handle, glass: u64, place: *const Rect, shape: Handle) -> Handle {
    with(|g| {
        let place = if place.is_null() { None } else { Some(unsafe { place.read_unaligned() }) };
        let shape = g.region(shape).cloned();
        let glass = if glass == REFUSED { None } else { Some(glass) };
        new(g, Kind::Window(OnWindow { window, glass, place, shape }))
    })
}

/// For user32: a window's lasting context, told where the window is now.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_window_dc_moved(dc: Handle, glass: u64, place: *const Rect, shape: Handle) -> i32 {
    with(|g| {
        let new_place = if place.is_null() { None } else { Some(unsafe { place.read_unaligned() }) };
        let new_shape = g.region(shape).cloned();
        let Some(Dc { kind: Kind::Window(on), .. }) = g.dc_mut(dc) else { return 0 };
        (on.glass, on.place, on.shape) = (if glass == REFUSED { None } else { Some(glass) }, new_place, new_shape);
        1
    })
}

/// For user32: whose context it is. Null for one that is no window's.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_dc_window(dc: Handle) -> Handle {
    with(|g| match g.dc(dc) {
        Some(Dc { kind: Kind::Window(on), .. }) => on.window,
        _ => null_mut(),
    })
}

/// For user32: a context of the screen.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_screen_dc() -> Handle {
    with(|g| new(g, Kind::Screen))
}

/// 1 for the screen's own context, 2 for a window's, 3 for one in memory;
/// 0 for no context.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_dc_kind(dc: Handle) -> i32 {
    with(|g| g.dc(dc).map_or(0, |d| match d.kind {
        Kind::Screen => 1,
        Kind::Window(_) => 2,
        Kind::Memory => 3,
    }))
}

impl Gdi {
    /// An object let go of by a context; a bitmap can go into another
    /// once nothing holds it.
    pub fn let_go(&mut self, h: u32) {
        if self.held(h) == 1 {
            if let Some(b) = self.bitmap_mut(h) {
                b.dc = 0;
            }
        }
        self.release(h);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn SaveDC(dc: Handle) -> i32 {
    with(|g| {
        let d = g.dc_mut(dc)?;
        let s = d.now.clone();
        let held = s.selected();
        d.saved.push(s);
        let n = d.saved.len() as i32;
        held.into_iter().for_each(|h| g.hold(h));
        Some(n)
    }).unwrap_or_else(|| {
        fail(ERROR_INVALID_HANDLE);
        0
    })
}

/// Back to a saved state: the n-th saved, or the n-th from the last for a
/// number below zero. Those after it are gone.
#[unsafe(no_mangle)]
pub extern "win64" fn RestoreDC(dc: Handle, which: i32) -> i32 {
    let r = with(|g| {
        let Some(d) = g.dc_mut(dc) else { return Err(ERROR_INVALID_HANDLE) };
        let n = d.saved.len() as i32;
        let i = if which > 0 { which - 1 } else { n + which };
        if which == 0 || i < 0 || i >= n {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut gone: Vec<State> = d.saved.drain(i as usize..).collect();
        let back = gone.remove(0);
        gone.push(core::mem::replace(&mut d.now, back));
        for s in gone {
            s.selected().into_iter().for_each(|h| g.let_go(h));
        }
        Ok(())
    });
    match r {
        Ok(()) => 1,
        Err(code) => {
            fail(code);
            0
        }
    }
}

// ---- selecting ---------------------------------------------------------------

/// What was selected before. A region is copied to be the clipping, and
/// the answer is what kind it was.
#[unsafe(no_mangle)]
pub extern "win64" fn SelectObject(dc: Handle, object: Handle) -> Handle {
    let new = number(object);
    let me = number(dc);
    with(|g| {
        let Some(d) = g.dc(dc) else {
            fail(if g.object(object).is_some() { ERROR_INVALID_HANDLE } else { 0 });
            return null_mut();
        };
        let memory = d.memory();
        if let Some(Object::Region(r)) = g.object(object) {
            let r = r.clone();
            let kind = r.kind();
            if let Some(d) = g.dc_mut(dc) {
                d.now.clip = Some(r);
            }
            return kind as usize as Handle;
        }
        let taken = g.bitmap(new).is_some_and(|b| b.dc != 0 && b.dc != me);
        let slot: fn(&mut State) -> *mut u32 = match g.object(object) {
            Some(Object::Brush(_)) => |s: &mut State| &mut s.brush as *mut u32,
            Some(Object::Pen(_)) => |s: &mut State| &mut s.pen as *mut u32,
            Some(Object::Font(_)) => |s: &mut State| &mut s.font as *mut u32,
            // Into a memory context, and one at a time.
            Some(Object::Bitmap(_)) if memory && !taken => |s: &mut State| &mut s.bitmap as *mut u32,
            Some(Object::Palette(_)) => {
                fail(1); // ERROR_INVALID_FUNCTION: SelectPalette's to do
                return null_mut();
            }
            _ => return null_mut(),
        };
        let Some(d) = g.dc_mut(dc) else { return null_mut() };
        let was = unsafe { core::mem::replace(&mut *slot(&mut d.now), new) };
        g.hold(new);
        if !Gdi::is_stock(new) {
            if let Some(b) = g.bitmap_mut(new) {
                b.dc = me;
            }
        }
        g.let_go(was);
        handle(was)
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentObject(dc: Handle, kind: u32) -> Handle {
    let r = with(|g| {
        let s = &g.dc(dc).ok_or(ERROR_INVALID_HANDLE)?.now;
        Ok(match kind {
            1 | 11 => s.pen,
            2 => s.brush,
            5 => s.palette,
            6 => s.font,
            7 => s.bitmap,
            _ => return Err(ERROR_INVALID_PARAMETER),
        })
    });
    match r {
        Ok(h) => handle(h),
        Err(code) => {
            fail(code);
            null_mut()
        }
    }
}

// ---- its settings --------------------------------------------------------------

/// One of a context's words: read, and changed if asked. `bad` for a
/// context there is not.
fn setting<T: Copy>(dc: Handle, bad: T, f: impl FnOnce(&mut State) -> T) -> T {
    match with(|g| g.dc_mut(dc).map(|d| f(&mut d.now))) {
        Some(v) => v,
        None => {
            fail(ERROR_INVALID_HANDLE);
            bad
        }
    }
}

macro_rules! settings {
    ($($get:ident $set:ident $field:ident $t:ty, $bad:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "win64" fn $get(dc: Handle) -> $t {
            setting(dc, $bad, |s| s.$field)
        }
        #[unsafe(no_mangle)]
        pub extern "win64" fn $set(dc: Handle, v: $t) -> $t {
            setting(dc, $bad, |s| core::mem::replace(&mut s.$field, v))
        }
    )*};
}
// Windows takes any number for these and gives it back; what is not one
// of a mode's values does what the default does.
settings! {
    GetTextColor SetTextColor text u32, u32::MAX;
    GetBkColor SetBkColor back u32, u32::MAX;
    GetBkMode SetBkMode back_mode i32, 0;
    GetROP2 SetROP2 rop2 i32, 0;
    GetStretchBltMode SetStretchBltMode stretch i32, 0;
    GetPolyFillMode SetPolyFillMode fill_mode i32, 0;
    GetTextAlign SetTextAlign align u32, u32::MAX;
    GetDCBrushColor SetDCBrushColor dc_brush u32, u32::MAX;
    GetDCPenColor SetDCPenColor dc_pen u32, u32::MAX;
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetArcDirection(dc: Handle) -> i32 {
    setting(dc, 0, |s| s.arc)
}

/// AD_COUNTERCLOCKWISE 1 or AD_CLOCKWISE 2.
#[unsafe(no_mangle)]
pub extern "win64" fn SetArcDirection(dc: Handle, v: i32) -> i32 {
    if v != 1 && v != 2 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    setting(dc, 0, |s| core::mem::replace(&mut s.arc, v))
}

fn pair(dc: Handle, out: *mut (i32, i32), f: impl FnOnce(&mut State) -> (i32, i32)) -> i32 {
    let Some(v) = setting(dc, None, |s| Some(f(s))) else { return 0 };
    if !out.is_null() {
        unsafe { out.write_unaligned(v) };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetBrushOrgEx(dc: Handle, x: i32, y: i32, was: *mut (i32, i32)) -> i32 {
    pair(dc, was, |s| core::mem::replace(&mut s.brush_org, (x, y)))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetBrushOrgEx(dc: Handle, out: *mut (i32, i32)) -> i32 {
    pair(dc, out, |s| s.brush_org)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MoveToEx(dc: Handle, x: i32, y: i32, was: *mut (i32, i32)) -> i32 {
    pair(dc, was, |s| core::mem::replace(&mut s.at, (x, y)))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentPositionEx(dc: Handle, out: *mut (i32, i32)) -> i32 {
    pair(dc, out, |s| s.at)
}

// ---- mapping ---------------------------------------------------------------------

/// GM_COMPATIBLE 1, GM_ADVANCED 2. Going back keeps a transform that was
/// set, as Windows does; only setting another needs the advanced mode.
#[unsafe(no_mangle)]
pub extern "win64" fn SetGraphicsMode(dc: Handle, mode: i32) -> i32 {
    if mode != 1 && mode != 2 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    setting(dc, 0, |s| core::mem::replace(&mut s.graphics, mode))
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetGraphicsMode(dc: Handle) -> i32 {
    setting(dc, 0, |s| s.graphics)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWorldTransform(dc: Handle, out: *mut Xform) -> i32 {
    if out.is_null() {
        return 0;
    }
    match setting(dc, None, |s| Some(s.world)) {
        Some(x) => {
            unsafe { out.write_unaligned(x) };
            1
        }
        None => 0,
    }
}

/// MWT_IDENTITY 1, MWT_LEFTMULTIPLY 2 (the new one first), MWT_RIGHTMULTIPLY
/// 3 (the new one last), and 4, the new one alone.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ModifyWorldTransform(dc: Handle, x: *const Xform, how: u32) -> i32 {
    let given = if how == 1 { Some(SAME) } else if x.is_null() { None } else { Some(unsafe { x.read_unaligned() }) };
    let Some(given) = given.filter(|_| (1..=4).contains(&how)) else { return 0 };
    setting(dc, 0, |s| {
        if s.graphics != 2 {
            return 0;
        }
        let (new, is) = (Map::from(given), Map::from(s.world));
        let m = match how {
            2 => new.then(&is),
            3 => is.then(&new),
            _ => new,
        };
        // One that flattens everything cannot be undone and is not taken.
        if m.inverse().is_none() {
            return 0;
        }
        s.world = Xform { m11: m.a as f32, m12: m.b as f32, m21: m.c as f32, m22: m.d as f32, dx: m.e as f32, dy: m.f as f32 };
        1
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetWorldTransform(dc: Handle, x: *const Xform) -> i32 {
    unsafe { ModifyWorldTransform(dc, x, 4) }
}

/// The panel's size in tenths of a millimetre, at the ninety-six dots an
/// inch every program here is told.
fn tenths() -> (i32, i32) {
    let v = screen();
    let mm = |px: u32| (px as i32 * 254 + 480) / 960;
    (mm(v[0]) * 10, mm(v[1]) * 10)
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetMapMode(dc: Handle, mode: i32) -> i32 {
    if !(1..=8).contains(&mode) {
        return setting(dc, 0, |_| 0);
    }
    let v = screen();
    let (w, h) = tenths();
    setting(dc, 0, |s| {
        let of = |n: i32, d: i32| {
            let part = |v: i32| (v as i64 * n as i64 + d as i64 / 2) / d as i64;
            (part(w) as i32, part(h) as i32)
        };
        let window = match mode {
            1 => Some((1, 1)),
            2 | 7 => Some(of(1, 1)),
            3 => Some(of(10, 1)),
            4 => Some(of(100, 254)),
            5 => Some(of(1000, 254)),
            6 => Some(of(1440, 254)),
            _ => None,
        };
        if let Some(e) = window.filter(|e| e.0 != 0 && e.1 != 0) {
            s.window_ext = e;
            s.view_ext = if mode == 1 { (1, 1) } else { (v[0] as i32, -(v[1] as i32)) };
        }
        let was = core::mem::replace(&mut s.map_mode, mode);
        s.uneven = mode == 7;
        was
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetMapMode(dc: Handle) -> i32 {
    setting(dc, 0, |s| s.map_mode)
}

/// MM_ISOTROPIC keeps a unit as long across as down, making the viewport
/// smaller where it has to be: when somebody asks, not when it is set.
fn even(s: &mut State) {
    if !core::mem::take(&mut s.uneven) {
        return;
    }
    let (wx, wy) = (s.window_ext.0.abs() as f64, s.window_ext.1.abs() as f64);
    let (sx, sy) = (s.view_ext.0.abs() as f64 / wx, s.view_ext.1.abs() as f64 / wy);
    if sx > sy {
        s.view_ext.0 = round(wx * sy) * s.view_ext.0.signum();
    } else if sy > sx {
        s.view_ext.1 = round(wy * sx) * s.view_ext.1.signum();
    }
}

macro_rules! extents {
    ($($get:ident $set:ident $field:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $get(dc: Handle, out: *mut (i32, i32)) -> i32 {
            pair(dc, out, |s| {
                even(s);
                s.$field
            })
        }
        /// Only the two mappings without a scale of their own take one;
        /// for the rest it changes nothing.
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $set(dc: Handle, x: i32, y: i32, was: *mut (i32, i32)) -> i32 {
            pair(dc, was, |s| {
                let was = s.$field;
                if s.map_mode >= 7 && x != 0 && y != 0 {
                    s.$field = (x, y);
                    s.uneven = s.map_mode == 7;
                }
                was
            })
        }
    )*};
}
extents! {
    GetWindowExtEx SetWindowExtEx window_ext;
    GetViewportExtEx SetViewportExtEx view_ext;
}

macro_rules! origins {
    ($($get:ident $set:ident $offset:ident $field:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $get(dc: Handle, out: *mut (i32, i32)) -> i32 {
            pair(dc, out, |s| s.$field)
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $set(dc: Handle, x: i32, y: i32, was: *mut (i32, i32)) -> i32 {
            pair(dc, was, |s| core::mem::replace(&mut s.$field, (x, y)))
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "win64" fn $offset(dc: Handle, x: i32, y: i32, was: *mut (i32, i32)) -> i32 {
            pair(dc, was, |s| {
                let v = s.$field;
                s.$field = (v.0.saturating_add(x), v.1.saturating_add(y));
                v
            })
        }
    )*};
}
origins! {
    GetWindowOrgEx SetWindowOrgEx OffsetWindowOrgEx window_org;
    GetViewportOrgEx SetViewportOrgEx OffsetViewportOrgEx view_org;
}

unsafe fn converted(dc: Handle, points: *mut (i32, i32), n: i32, back: bool) -> i32 {
    let Some(m) = setting(dc, None, |s| {
        even(s);
        Some(s.map())
    }) else { return 0 };
    let Some(m) = (if back { m.back() } else { Some(m) }) else { return 0 };
    for i in 0..n.max(0) as usize {
        unsafe {
            let p = points.add(i);
            let v = p.read_unaligned();
            p.write_unaligned(if back { m.unpoint(v.0, v.1) } else { m.point(v.0, v.1) });
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LPtoDP(dc: Handle, points: *mut (i32, i32), n: i32) -> i32 {
    unsafe { converted(dc, points, n, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DPtoLP(dc: Handle, points: *mut (i32, i32), n: i32) -> i32 {
    unsafe { converted(dc, points, n, true) }
}

// ---- clipping ------------------------------------------------------------------------

/// Changes the clipping to `f` of it. What kind of region is left to draw
/// on.
pub(crate) fn clipped(dc: Handle, f: impl FnOnce(&Gdi, &Dc, Option<&Region>) -> Option<Option<Region>>) -> i32 {
    with(|g| {
        let Some(d) = g.dc(dc) else {
            fail(ERROR_INVALID_HANDLE);
            return ERROR;
        };
        let Some(new) = f(g, d, d.now.clip.as_ref()) else { return ERROR };
        if let Some(d) = g.dc_mut(dc) {
            d.now.clip = new;
        }
        g.dc(dc).map_or(ERROR, |d| d.visible(g).kind())
    })
}

/// The clipping put together with a region; with none set, everything the
/// context can reach stands for it - or the region alone, where only what
/// is in both is wanted.
pub(crate) fn joined(g: &Gdi, d: &Dc, c: Option<&Region>, r: &Region, mode: i32) -> Region {
    match c {
        Some(c) => c.combined(r, mode),
        None if mode == RGN_AND => r.clone(),
        None => d.reach(g).combined(r, mode),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn ExtSelectClipRgn(dc: Handle, region: Handle, mode: i32) -> i32 {
    clipped(dc, |g, d, c| {
        if region.is_null() {
            // No region at all takes the clipping away, and means nothing
            // put together with it.
            return if mode == RGN_COPY { Some(None) } else { None };
        }
        let r = g.region(region)?;
        if mode == RGN_COPY {
            return Some(Some(r.clone()));
        }
        (RGN_AND..=RGN_DIFF).contains(&mode).then(|| Some(joined(g, d, c, r, mode)))
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn SelectClipRgn(dc: Handle, region: Handle) -> i32 {
    ExtSelectClipRgn(dc, region, RGN_COPY)
}

/// Cuts the clipping to a rectangle, or a rectangle out of it. Windows
/// answers COMPLEXREGION to both, whatever came of them.
fn cut(dc: Handle, r: Rect, mode: i32) -> i32 {
    let k = clipped(dc, |g, d, c| Some(Some(joined(g, d, c, &d.now.map().region(&r), mode))));
    if k == ERROR { ERROR } else { COMPLEXREGION }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IntersectClipRect(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32 {
    cut(dc, Rect::new(l, t, r, b), RGN_AND)
}

#[unsafe(no_mangle)]
pub extern "win64" fn ExcludeClipRect(dc: Handle, l: i32, t: i32, r: i32, b: i32) -> i32 {
    cut(dc, Rect::new(l, t, r, b), RGN_DIFF)
}

#[unsafe(no_mangle)]
pub extern "win64" fn OffsetClipRgn(dc: Handle, x: i32, y: i32) -> i32 {
    // The kind it is itself, seen or not.
    let mut own = 0;
    let seen = clipped(dc, |_, d, c| {
        let m = d.now.map();
        let (o, p) = (m.at(0.0, 0.0), m.at(x as f64, y as f64));
        own = c.map_or(0, |c| c.kind());
        Some(c.map(|c| c.clone().moved(round(p.0 - o.0), round(p.1 - o.1))))
    });
    if seen != ERROR && own != 0 { own } else { seen }
}

/// 1 and a copy of the clipping a program set; 0 when it set none.
#[unsafe(no_mangle)]
pub extern "win64" fn GetClipRgn(dc: Handle, into: Handle) -> i32 {
    with(|g| {
        let Some(d) = g.dc(dc) else {
            fail(ERROR_INVALID_HANDLE);
            return -1;
        };
        let Some(c) = d.now.clip.clone() else { return 0 };
        match g.region_mut(into) {
            Some(r) => {
                *r = c;
                1
            }
            None => {
                fail(ERROR_INVALID_HANDLE);
                -1
            }
        }
    })
}

/// The bounds of what can be drawn on, in the program's own units.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClipBox(dc: Handle, into: *mut Rect) -> i32 {
    let r = with(|g| g.dc(dc).map(|d| (d.visible(g), d.now.map())));
    let Some((r, m)) = r else {
        fail(ERROR_INVALID_HANDLE);
        return ERROR;
    };
    if into.is_null() {
        return ERROR;
    }
    let mut b = r.bounds();
    if !b.empty() {
        if let Some(back) = m.back() {
            let p = [(b.left, b.top), (b.right, b.top), (b.right, b.bottom), (b.left, b.bottom)].map(|p| back.unpoint(p.0, p.1));
            b = if m.straight() {
                // A mirrored one comes back mirrored.
                Rect::new(p[0].0, p[0].1, p[2].0, p[2].1)
            } else {
                let (xs, ys) = (p.map(|p| p.0), p.map(|p| p.1));
                let least = |v: [i32; 4]| v.into_iter().fold(i32::MAX, i32::min);
                let most = |v: [i32; 4]| v.into_iter().fold(i32::MIN, i32::max);
                Rect::new(least(xs), least(ys), most(xs), most(ys))
            };
        }
    }
    unsafe { into.write_unaligned(b) };
    // Seen turned, even one rectangle is not one.
    if m.straight() || b.empty() { r.kind() } else { COMPLEXREGION }
}

#[unsafe(no_mangle)]
pub extern "win64" fn PtVisible(dc: Handle, x: i32, y: i32) -> i32 {
    with(|g| g.dc(dc).map_or(0, |d| {
        let p = d.now.map().point(x, y);
        d.visible(g).has(p.0, p.1) as i32
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RectVisible(dc: Handle, r: *const Rect) -> i32 {
    if r.is_null() {
        return 0;
    }
    let r = unsafe { r.read_unaligned() };
    with(|g| g.dc(dc).map_or(0, |d| {
        (!d.visible(g).combined(&d.now.map().region(&r), RGN_AND).rects.is_empty()) as i32
    }))
}

/// Where a context's (0, 0) is on the screen: a window's own origin.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDCOrgEx(dc: Handle, out: *mut (i32, i32)) -> i32 {
    let Some(p) = with(|g| g.dc(dc).map(|d| match &d.kind {
        Kind::Window(OnWindow { place: Some(p), .. }) => (p.left, p.top),
        _ => (0, 0),
    })) else {
        fail(ERROR_INVALID_HANDLE);
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    unsafe { out.write_unaligned(p) };
    1
}

// ---- what the device is ------------------------------------------------------------

/// About the display, for every context: a memory context answers for the
/// screen it is like, and not for its bitmap.
#[unsafe(no_mangle)]
pub extern "win64" fn GetDeviceCaps(dc: Handle, index: i32) -> i32 {
    if with(|g| g.dc(dc).is_none()) {
        fail(ERROR_INVALID_HANDLE);
        return 0;
    }
    let v = screen();
    let (w, h) = (v[0] as i32, v[1] as i32);
    let (tw, th) = tenths();
    match index {
        0 => 0x4000,         // DRIVERVERSION
        2 => 1,              // TECHNOLOGY: a raster display
        4 => tw / 10,        // HORZSIZE, in millimetres
        6 => th / 10,
        8 | 118 => w,        // HORZRES, DESKTOPHORZRES
        10 | 117 => h,
        12 => 32,            // BITSPIXEL
        14 => 1,             // PLANES
        16 | 18 | 24 => -1,  // NUMBRUSHES, NUMPENS, NUMCOLORS
        28 => 511,           // CURVECAPS
        30 => 254,           // LINECAPS
        32 => 255,           // POLYGONALCAPS
        34 => 0x7807,        // TEXTCAPS
        36 => 1,             // CLIPCAPS
        38 => 0x6E99,        // RASTERCAPS: all Windows' display has but FloodFill
        40 | 42 => 36,       // ASPECTX, ASPECTY
        44 => 51,            // ASPECTXY
        88 | 90 => 96,       // LOGPIXELSX, LOGPIXELSY
        106 => 20,           // NUMRESERVED
        108 => 24,           // COLORRES
        116 => (v[2] as i32 + 500) / 1000, // VREFRESH, in hertz
        119 => 1,            // BLTALIGNMENT
        121 => 2,            // COLORMGMTCAPS
        _ => 0,
    }
}
