//! `gdi32.dll`: getting a bitmap onto a window.
//!
//! The path a software renderer uses, which is the one that matters for
//! anything that draws its own frames: allocate a bitmap with
//! `CreateDIBSection`, write pixels into it, and copy it to the window
//! with `StretchDIBits`, `SetDIBitsToDevice` or `BitBlt`. A game, an
//! emulator and a video player all do exactly that, and none of them
//! touch a brush or a pen.
//!
//! Text is drawn with the kernel's own font - the one the console uses -
//! because a second copy of a font is a second thing to keep in step.
//! There is one font at one size: `CreateFont` returns a handle that
//! means "the font" and selecting it changes nothing.
//!
//! What is not here, said plainly: no pens, no paths, no regions, no
//! font selection, no transforms, no stretching that actually
//! scales - `StretchDIBits` copies and clips rather than resampling, and
//! a program asking for a different size than the source gets the
//! overlapping part. A program that draws through GDI primitives rather
//! than through a bitmap will not get a picture.
//!
//! **A device context here is the address of the pixels, not an opaque
//! handle.** That is unusual and is stated rather than hidden. It means
//! a program can write to a `GetDC` result directly, which is handy and
//! is not what Windows promises; and it means this library has to find
//! out how big a surface is from its address. For a window the kernel
//! knows, and is asked. For a memory context this library made, it
//! remembers.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

type Handle = *mut c_void;

/// The compiler emits a call to this to zero the glyph buffer, and there
/// is no C runtime here to provide one. Volatile so it is not recognised
/// and turned back into a call to itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_window(what: u64, a: u64, b: u64, c: u64) -> u64;
    fn VirtualAlloc(at: *mut c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn muninn_glyph(ch: u32, into: *mut u8, max: u64) -> u64;
}

const BY_BUFFER: u64 = 4;
const PRESENT: u64 = 3;
const REFUSED: u64 = u64::MAX;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_READWRITE: u32 = 0x04;

// ---- surfaces this library made -------------------------------------
//
// A memory context and a DIB section are the same thing here: a run of
// pixels with a size. Kept in a small fixed table because there is no
// allocator for this library's own bookkeeping and eight is more than
// anything has wanted.

const MAX_SURFACES: usize = 8;
static mut SURFACE_AT: [usize; MAX_SURFACES] = [0; MAX_SURFACES];
static mut SURFACE_W: [usize; MAX_SURFACES] = [0; MAX_SURFACES];
static mut SURFACE_H: [usize; MAX_SURFACES] = [0; MAX_SURFACES];
static SURFACE_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe fn remember(at: usize, w: usize, h: usize) {
    unsafe {
        let i = SURFACE_COUNT.load(Ordering::Relaxed);
        if i >= MAX_SURFACES {
            return;
        }
        (&raw mut SURFACE_AT as *mut usize).add(i).write(at);
        (&raw mut SURFACE_W as *mut usize).add(i).write(w);
        (&raw mut SURFACE_H as *mut usize).add(i).write(h);
        SURFACE_COUNT.store(i + 1, Ordering::Relaxed);
    }
}

/// What a device context points at: where its pixels start, how wide and
/// how tall. Asked of this library's own table first and of the kernel
/// second, because a window's buffer is the kernel's to describe.
unsafe fn surface(dc: Handle) -> Option<(*mut u8, usize, usize)> {
    unsafe {
        let at = dc as usize;
        if at == 0 {
            return None;
        }
        for i in 0..SURFACE_COUNT.load(Ordering::Relaxed) {
            let start = (&raw const SURFACE_AT as *const usize).add(i).read();
            let w = (&raw const SURFACE_W as *const usize).add(i).read();
            let h = (&raw const SURFACE_H as *const usize).add(i).read();
            if at >= start && at < start + w * h * 4 {
                return Some((start as *mut u8, w, h));
            }
        }
        let mut size = [0u32; 2];
        let start = muninn_window(BY_BUFFER, at as u64, size.as_mut_ptr() as u64, 0);
        if start == REFUSED {
            return None;
        }
        Some((start as *mut u8, size[0] as usize, size[1] as usize))
    }
}

// ---- bitmaps ---------------------------------------------------------

/// `BITMAPINFOHEADER`, which is how a program says what shape its pixels
/// are. Only the width, height and depth are read: a compression other
/// than none is refused, and the palette fields mean nothing at 32 bits.
#[repr(C)]
pub struct BitmapInfoHeader {
    pub size: u32,
    pub width: i32,
    /// Positive means the rows run bottom to top, which is the default
    /// and the surprising part of this format. Negative means top down.
    pub height: i32,
    pub planes: u16,
    pub bit_count: u16,
    pub compression: u32,
    pub image_size: u32,
    pub x_pixels_per_meter: i32,
    pub y_pixels_per_meter: i32,
    pub colours_used: u32,
    pub colours_important: u32,
}

/// Allocates a bitmap and hands back a pointer to its pixels.
///
/// The one call a software renderer cannot do without: everything else
/// it does is writing to the pointer this returns. Thirty-two bits a
/// pixel only - a program asking for anything else is refused rather
/// than handed a surface of the wrong depth, which would produce a
/// picture that is almost right and hard to recognise as wrong.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDIBSection(
    _dc: Handle,
    info: *const BitmapInfoHeader,
    _usage: u32,
    bits: *mut *mut c_void,
    _section: Handle,
    _offset: u32,
) -> Handle {
    unsafe {
        if info.is_null() || bits.is_null() {
            return core::ptr::null_mut();
        }
        if (*info).bit_count != 32 || (*info).compression > 3 {
            return core::ptr::null_mut();
        }
        let w = (*info).width.unsigned_abs() as usize;
        let h = (*info).height.unsigned_abs() as usize;
        if w == 0 || h == 0 || w * h > 2560 * 1440 {
            return core::ptr::null_mut();
        }
        let at = VirtualAlloc(
            core::ptr::null_mut(), w * h * 4,
            MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE,
        );
        if at.is_null() {
            return core::ptr::null_mut();
        }
        remember(at as usize, w, h);
        *bits = at;
        // The handle is the pixels, which is this system's convention
        // for a device context and is used the same way here.
        at
    }
}

/// A surface the same shape as another, to draw into off-screen.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateCompatibleDC(dc: Handle) -> Handle {
    unsafe {
        let Some((_, w, h)) = surface(dc) else {
            return core::ptr::null_mut();
        };
        let at = VirtualAlloc(
            core::ptr::null_mut(), w * h * 4,
            MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE,
        );
        if at.is_null() {
            return core::ptr::null_mut();
        }
        remember(at as usize, w, h);
        at
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateCompatibleBitmap(dc: Handle, w: i32, h: i32) -> Handle {
    unsafe {
        let _ = dc;
        if w <= 0 || h <= 0 {
            return core::ptr::null_mut();
        }
        let at = VirtualAlloc(
            core::ptr::null_mut(), w as usize * h as usize * 4,
            MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE,
        );
        if at.is_null() {
            return core::ptr::null_mut();
        }
        remember(at as usize, w as usize, h as usize);
        at
    }
}

/// Selecting a bitmap into a context. Both are surfaces here and a
/// context *is* its pixels, so there is nothing to attach - the previous
/// selection is reported and nothing changes.
///
/// A program that creates a memory context, selects a bitmap into it and
/// then draws to the context expects to be drawing into that bitmap. It
/// will be drawing into the memory context's own pixels instead. Stated
/// rather than hidden; the fix is a context that is a record rather than
/// a pointer, which is a larger change than this library.
#[unsafe(no_mangle)]
pub extern "win64" fn SelectObject(_dc: Handle, object: Handle) -> Handle { object }

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteObject(_object: Handle) -> i32 {
    // The pages stay. `VirtualFree` does not release them either, for
    // the same reason: the window they come from is a bump and nothing
    // tracks what is in use.
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteDC(_dc: Handle) -> i32 { 1 }

// ---- copying ---------------------------------------------------------

/// One rectangle of pixels into another.
///
/// Clipped at every edge of both surfaces, because that is where this
/// gets used wrong: a program that works out its own coordinates and is
/// off by one somewhere should see a clipped picture rather than a
/// fault.
unsafe fn copy_rect(
    dst: (*mut u8, usize, usize), dst_x: i32, dst_y: i32,
    src: (*mut u8, usize, usize), src_x: i32, src_y: i32,
    w: i32, h: i32, flip: bool,
) {
    unsafe {
        let (dst_at, dst_w, dst_h) = dst;
        let (src_at, src_w, src_h) = src;
        for row in 0..h.max(0) {
            let into_y = dst_y + row;
            // Bottom-up rows, which is the default for a DIB and the
            // thing that catches everybody: row zero of the data is the
            // *last* row of the picture.
            let from_y = if flip { src_y + h - 1 - row } else { src_y + row };
            if into_y < 0 || from_y < 0 {
                continue;
            }
            let (into_y, from_y) = (into_y as usize, from_y as usize);
            if into_y >= dst_h || from_y >= src_h {
                continue;
            }
            for col in 0..w.max(0) {
                let into_x = dst_x + col;
                let from_x = src_x + col;
                if into_x < 0 || from_x < 0 {
                    continue;
                }
                let (into_x, from_x) = (into_x as usize, from_x as usize);
                if into_x >= dst_w || from_x >= src_w {
                    continue;
                }
                let from = (from_y * src_w + from_x) * 4;
                let into = (into_y * dst_w + into_x) * 4;
                for b in 0..4 {
                    let v = src_at.add(from + b).read_volatile();
                    dst_at.add(into + b).write_volatile(v);
                }
            }
        }
    }
}

/// Shows a surface if it is a window's, which is what makes a copy
/// appear rather than merely happen.
unsafe fn present_if_window(dc: Handle) {
    unsafe {
        let mut size = [0u32; 2];
        if muninn_window(BY_BUFFER, dc as u64, size.as_mut_ptr() as u64, 0) == REFUSED {
            return;
        }
        // The window's handle is not known from its buffer, so every
        // window is drawn again. There are rarely more than one and this
        // is what the compositor does anyway.
        for i in 0..8u64 {
            muninn_window(PRESENT, i, 0, 0);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn BitBlt(
    dst: Handle, dst_x: i32, dst_y: i32, w: i32, h: i32,
    src: Handle, src_x: i32, src_y: i32, _rop: u32,
) -> i32 {
    unsafe {
        // The raster operation is ignored, and only `SRCCOPY` is
        // honoured in effect. A program asking for a pattern or an
        // inversion gets a copy, which is wrong and visible - rather
        // than refused, which stops the program dead.
        let (Some(d), Some(s)) = (surface(dst), surface(src)) else {
            return 0;
        };
        copy_rect(d, dst_x, dst_y, s, src_x, src_y, w, h, false);
        present_if_window(dst);
        1
    }
}

/// A bitmap in memory onto a device context.
///
/// `StretchDIBits` and `SetDIBitsToDevice` are the two calls a software
/// renderer finishes a frame with. Neither stretches here: the source
/// and destination sizes are expected to match, and when they do not the
/// overlapping part is copied. A program scaling a small buffer up to a
/// window gets a small picture in the corner rather than a blurred one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn StretchDIBits(
    dc: Handle,
    dst_x: i32, dst_y: i32, dst_w: i32, dst_h: i32,
    src_x: i32, src_y: i32, src_w: i32, src_h: i32,
    bits: *const c_void, info: *const BitmapInfoHeader,
    _usage: u32, _rop: u32,
) -> i32 {
    unsafe {
        if bits.is_null() || info.is_null() {
            return 0;
        }
        if (*info).bit_count != 32 {
            return 0;
        }
        let Some(d) = surface(dc) else { return 0 };
        let w = (*info).width.unsigned_abs() as usize;
        let h = (*info).height.unsigned_abs() as usize;
        let flip = (*info).height > 0;
        let s = (bits as *mut u8, w, h);
        let take_w = dst_w.min(src_w).max(0);
        let take_h = dst_h.min(src_h).max(0);
        copy_rect(d, dst_x, dst_y, s, src_x, src_y, take_w, take_h, flip);
        present_if_window(dc);
        take_h
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDIBitsToDevice(
    dc: Handle,
    dst_x: i32, dst_y: i32, w: u32, h: u32,
    src_x: i32, src_y: i32, _start_scan: u32, _scan_lines: u32,
    bits: *const c_void, info: *const BitmapInfoHeader, usage: u32,
) -> i32 {
    unsafe {
        StretchDIBits(dc, dst_x, dst_y, w as i32, h as i32,
                      src_x, src_y, w as i32, h as i32,
                      bits, info, usage, 0x00CC_0020)
    }
}

/// Fills a rectangle with one colour.
///
/// Not a GDI call - `PatBlt` takes its colour from the brush selected
/// into the context, and there are no brushes here. This takes the
/// colour directly, which no program will call, and exists because
/// `user32`'s `FillRect` needs it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_fill(
    dc: Handle, x: i32, y: i32, w: i32, h: i32, colour: u32,
) -> i32 {
    unsafe {
        let Some((at, surface_w, surface_h)) = surface(dc) else {
            return 0;
        };
        // A COLORREF is 0x00bbggrr, and the pixels are blue, green, red -
        // so the bytes go in the order they already are.
        let b = (colour & 0xFF) as u8;
        let g = ((colour >> 8) & 0xFF) as u8;
        let r = ((colour >> 16) & 0xFF) as u8;
        for row in 0..h.max(0) {
            let into_y = y + row;
            if into_y < 0 || into_y as usize >= surface_h {
                continue;
            }
            for col in 0..w.max(0) {
                let into_x = x + col;
                if into_x < 0 || into_x as usize >= surface_w {
                    continue;
                }
                let into = ((into_y as usize) * surface_w + into_x as usize) * 4;
                at.add(into).write_volatile(r);
                at.add(into + 1).write_volatile(g);
                at.add(into + 2).write_volatile(b);
                at.add(into + 3).write_volatile(0);
            }
        }
        present_if_window(dc);
        1
    }
}

/// What a program asks about a surface. Only the two sizes and the depth
/// are real; the rest are plausible numbers for fields nothing here acts
/// on.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDeviceCaps(dc: Handle, index: i32) -> i32 {
    unsafe {
        let (w, h) = match surface(dc) {
            Some((_, w, h)) => (w as i32, h as i32),
            None => (0, 0),
        };
        match index {
            8 => w,         // HORZRES
            10 => h,        // VERTRES
            12 => 32,       // BITSPIXEL
            14 => 1,        // PLANES
            88 | 90 => 96,  // LOGPIXELSX / LOGPIXELSY
            _ => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}

// ---- text ------------------------------------------------------------
//
// One font, fixed width, from the kernel - see `muninn_glyph`. No font
// selection, no sizes, no styles: `CreateFont` and `SelectObject` on a
// font do nothing, and a program asking for 24-point bold gets the one
// font at the one size. That is a real limitation and a visible one,
// which is better than a program drawing nothing.

/// How a program's text colour and background are remembered.
///
/// Per device context on Windows, and globally here: a context is a
/// pointer with nowhere to keep them. A program that sets a colour,
/// draws to two contexts and expects them to differ will be
/// disappointed, and nothing here does that.
static TEXT_COLOUR: AtomicUsize = AtomicUsize::new(0x00FF_FFFF);
static BACK_COLOUR: AtomicUsize = AtomicUsize::new(0x0000_0000);
/// `TRANSPARENT` is 1 and `OPAQUE` is 2. Opaque is the default, as on
/// Windows.
static BACK_MODE: AtomicUsize = AtomicUsize::new(2);

#[unsafe(no_mangle)]
pub extern "win64" fn SetTextColor(_dc: Handle, colour: u32) -> u32 {
    TEXT_COLOUR.swap((colour & 0x00FF_FFFF) as usize, Ordering::Relaxed) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetBkColor(_dc: Handle, colour: u32) -> u32 {
    BACK_COLOUR.swap((colour & 0x00FF_FFFF) as usize, Ordering::Relaxed) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetBkMode(_dc: Handle, mode: i32) -> i32 {
    BACK_MODE.swap(mode as usize, Ordering::Relaxed) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTextColor(_dc: Handle) -> u32 {
    TEXT_COLOUR.load(Ordering::Relaxed) as u32
}

/// Draws a string, one glyph at a time, blended against what is there.
///
/// The font is antialiased - an intensity per pixel rather than a bit -
/// so each pixel is a mix of the text colour and whatever it is being
/// drawn over. Rounding that to on-or-off would make it look like a
/// different and worse font, which is most of the reason the kernel
/// hands over intensities rather than a bitmap.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutA(
    dc: Handle, x: i32, y: i32, text: *const u8, count: i32,
) -> i32 {
    unsafe {
        if text.is_null() || count <= 0 {
            return 0;
        }
        let Some((at, surface_w, surface_h)) = surface(dc) else {
            return 0;
        };

        let fg = TEXT_COLOUR.load(Ordering::Relaxed) as u32;
        let bg = BACK_COLOUR.load(Ordering::Relaxed) as u32;
        let opaque = BACK_MODE.load(Ordering::Relaxed) != 1;
        let channel = |c: u32, i: usize| ((c >> (16 - 8 * i)) & 0xFF) as u16;

        let mut shape = [0u8; 1024];
        let mut pen = x;
        for n in 0..count as usize {
            let ch = text.add(n).read_volatile() as u32;
            let size = muninn_glyph(ch, shape.as_mut_ptr(), shape.len() as u64);
            if size == REFUSED {
                return 0;
            }
            let gw = (size & 0xFFFF_FFFF) as usize;
            let gh = (size >> 32) as usize;
            for row in 0..gh {
                let into_y = y + row as i32;
                if into_y < 0 || into_y as usize >= surface_h {
                    continue;
                }
                for col in 0..gw {
                    let into_x = pen + col as i32;
                    if into_x < 0 || into_x as usize >= surface_w {
                        continue;
                    }
                    let weight = shape[row * gw + col] as u16;
                    if weight == 0 && !opaque {
                        continue;
                    }
                    let into = ((into_y as usize) * surface_w + into_x as usize) * 4;
                    for i in 0..3 {
                        // The background is the colour that was set when
                        // the mode is opaque, and whatever is already
                        // there when it is not.
                        let under = if opaque {
                            channel(bg, i)
                        } else {
                            at.add(into + (2 - i)).read_volatile() as u16
                        };
                        let over = channel(fg, i);
                        let mixed = (over * weight + under * (255 - weight)) / 255;
                        // The surface is blue, green, red; the colour is
                        // red, green, blue - so the index runs the other
                        // way.
                        at.add(into + (2 - i)).write_volatile(mixed as u8);
                    }
                    at.add(into + 3).write_volatile(0);
                }
            }
            pen += gw as i32;
        }
        present_if_window(dc);
        1
    }
}

/// How wide a string would be, which is what a program laying text out
/// asks before it draws any.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextExtentPoint32A(
    _dc: Handle, _text: *const u8, count: i32, size: *mut i32,
) -> i32 {
    unsafe {
        if size.is_null() || count < 0 {
            return 0;
        }
        let cell = muninn_glyph('M' as u32, core::ptr::null_mut(), 0);
        let w = (cell & 0xFFFF_FFFF) as i32;
        let h = (cell >> 32) as i32;
        *size = w * count;
        *size.add(1) = h;
        1
    }
}

/// A font. There is one, so this is a handle that means "the font" and
/// selecting it changes nothing.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateFontA(
    _height: i32, _width: i32, _escapement: i32, _orientation: i32,
    _weight: i32, _italic: u32, _underline: u32, _strikeout: u32,
    _charset: u32, _precision: u32, _clip: u32, _quality: u32,
    _pitch: u32, _face: *const u8,
) -> Handle {
    0x0200_0001 as Handle
}
