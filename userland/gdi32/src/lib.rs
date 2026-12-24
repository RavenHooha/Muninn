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
    fn muninn_log(text: *const u8, len: u64);
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(
        file: Handle, buf: *const u8, len: u32, wrote: *mut u32,
        overlapped: *mut core::ffi::c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

const BY_BUFFER: u64 = 4;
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
pub extern "win64" fn SelectObject(_dc: Handle, object: Handle) -> Handle {
    // A pen or a brush is remembered, because the primitives below
    // draw with whatever was selected last - that is what selecting
    // one means. Everything else passes straight through as it always
    // did: a bitmap going into a memory context is not something this
    // library has to track, and its handle carries no tag.
    let h = object as usize;
    match h & TAG_MASK {
        TAG_BRUSH | TAG_NULL_BRUSH =>
            CURRENT_BRUSH.swap(h, Ordering::Relaxed) as Handle,
        TAG_PEN | TAG_NULL_PEN =>
            CURRENT_PEN.swap(h, Ordering::Relaxed) as Handle,
        _ => object,
    }
}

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

// Nothing here presents. A primitive draws into the window's surface
// and the pixels stay there; they reach the screen when the window is
// presented, which `user32` does where Win32 makes drawing visible -
// `EndPaint`, `ReleaseDC`, `UpdateWindow`, `ShowWindow`. It used to
// be otherwise: every fill and every string presented every window,
// and a present is a repaint and a flush of the whole screen. A
// dialog with six controls took hundreds of them, which in an
// emulator looked exactly like a hang.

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
        // Clipped first, so that a rectangle far larger than the
        // surface - the usual way to say "all of it" - costs the
        // surface and not the request.
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x as i64 + w.max(0) as i64).clamp(0, surface_w as i64) as usize;
        let y1 = (y as i64 + h.max(0) as i64).clamp(0, surface_h as i64) as usize;
        if x0 < x1 {
            for into_y in y0..y1 {
                for into_x in x0..x1 {
                    let into = (into_y * surface_w + into_x) * 4;
                    at.add(into).write_volatile(r);
                    at.add(into + 1).write_volatile(g);
                    at.add(into + 2).write_volatile(b);
                    at.add(into + 3).write_volatile(0);
                }
            }
        }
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
fn panic(info: &core::panic::PanicInfo) -> ! {
    // A library that panics has no caller to tell. Spinning here would
    // hang the program that loaded it with nothing to say why - the
    // dialog manager did exactly that once, and it took a run with
    // narration on both sides to find. So it says where, on the log,
    // and ends the program with a number no program uses for itself.
    let mut line = [0u8; 512];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() {
                line[n] = c;
                n += 1;
            }
        }
    };
    put(b"gdi32 panicked");
    if let Some(at) = info.location() {
        put(b" at ");
        put(at.file().as_bytes());
        put(b":");
        let mut digits = [0u8; 10];
        let mut v = at.line();
        let mut k = digits.len();
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 { break; }
        }
        put(&digits[k..]);
    }
    unsafe {
        muninn_log(line.as_ptr(), n as u64);
        ExitProcess(101)
    }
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
/// The first few text calls of a run, to the log: which call, where, how
/// many characters and the first of them. For finding out whether a
/// program that shows nothing is drawing nothing or drawing somewhere
/// else - PuTTY's terminal window, black where a line of text belonged.
static TRACED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[allow(clippy::too_many_arguments)]
unsafe fn trace_text(what: &[u8], dc: Handle, x: i32, y: i32, options: u32,
                     text: *const u8, count: u32, wide: bool) {
    // Blank runs are a terminal clearing itself; only text is news.
    let blank = unsafe {
        (0..count as usize).all(|i| {
            let c = if wide { (text as *const u16).add(i).read_unaligned() } else { text.add(i).read() as u16 };
            c == b' ' as u16
        })
    };
    if blank || TRACED.fetch_add(1, core::sync::atomic::Ordering::Relaxed) >= 40 {
        return;
    }
    let mut line = [0u8; 200];
    let mut n = 0;
    let mut put = |b: &[u8]| {
        for &c in b {
            if n < line.len() { line[n] = c; n += 1; }
        }
    };
    let mut num = |v: i64, put: &mut dyn FnMut(&[u8])| {
        let mut d = [0u8; 21];
        let mut k = d.len();
        let mut u = v.unsigned_abs();
        loop { k -= 1; d[k] = b'0' + (u % 10) as u8; u /= 10; if u == 0 { break; } }
        if v < 0 { k -= 1; d[k] = b'-'; }
        put(&d[k..]);
    };
    put(b"gdi32: ");
    put(what);
    put(b" at ");
    num(x as i64, &mut put);
    put(b",");
    num(y as i64, &mut put);
    put(b" options ");
    num(options as i64, &mut put);
    put(b" count ");
    num(count as i64, &mut put);
    put(if surface(dc).is_some() { b" onto a surface: \"" } else { b" onto NO SURFACE: \"" });
    unsafe {
        for i in 0..(count as usize).min(40) {
            let c = if wide { (text as *const u16).add(i).read_unaligned() } else { text.add(i).read() as u16 };
            put(&[if (32..127).contains(&c) { c as u8 } else { b'.' }]);
        }
        put(b"\"");
        muninn_log(line.as_ptr(), n as u64);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TextOutA(
    dc: Handle, x: i32, y: i32, text: *const u8, count: i32,
) -> i32 {
    unsafe {
        trace_text(b"TextOutA", dc, x, y, 0, text, count.max(0) as u32, false);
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

// ---- the text layer -------------------------------------------------
//
// Everything above draws bitmaps; a real Windows program also measures
// text before it draws it, and asks the device what its font is like.
// PuTTY's import table named thirty-eight of these and the answer to
// most of them is the same answer: there is one font, it is monospaced,
// and here are its true measurements.
//
// That is not a fudge. A terminal wants a fixed-pitch font and gets
// one; what would be a fudge is claiming a size that was asked for and
// drawing another, so `CreateFont` keeps returning the one font and
// every measurement describes the font that is really there.

/// The linker wants this from any object that touches a float, as
/// proof the floating-point library was meant to be there. There is
/// no such library here and only one call uses a float at all -
/// `GetCharABCWidthsFloatA`, because that is the shape Windows
/// defined - so the symbol exists and says zero.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// The one font's cell, asked of the kernel rather than assumed.
fn cell() -> (i32, i32) {
    let c = unsafe { muninn_glyph('M' as u32, core::ptr::null_mut(), 0) };
    ((c & 0xFFFF_FFFF) as i32, (c >> 32) as i32)
}

/// Handles carry their own meaning rather than indexing a table: a
/// brush is its colour, a pen is its colour, and the tag in the top
/// byte says which. It means `SelectObject` can be told what it was
/// given without keeping a registry of every object ever made, and a
/// program that invents a handle gets a refusal rather than somebody
/// else's object.
const TAG_FONT: usize = 0x0200_0000;
const TAG_BRUSH: usize = 0x0400_0000;
const TAG_PEN: usize = 0x0500_0000;
const TAG_NULL_BRUSH: usize = 0x0600_0000;
const TAG_NULL_PEN: usize = 0x0800_0000;
const TAG_PALETTE: usize = 0x0700_0000;
const TAG_MASK: usize = 0xFF00_0000;

static CURRENT_BRUSH: AtomicUsize = AtomicUsize::new(TAG_BRUSH | 0xFFFFFF);
static CURRENT_PEN: AtomicUsize = AtomicUsize::new(TAG_PEN);
static TEXT_ALIGN: AtomicUsize = AtomicUsize::new(0);
static PEN_X: AtomicUsize = AtomicUsize::new(0);
static PEN_Y: AtomicUsize = AtomicUsize::new(0);

/// A colour in a handle is stored the way `COLORREF` holds it - blue
/// highest - and the surface wants blue first, so the two orders meet
/// here once rather than at every call site.
unsafe fn put(at: *mut u8, w: usize, h: usize, x: i32, y: i32, colour: u32) {
    unsafe {
        if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
            return;
        }
        let off = (y as usize * w + x as usize) * 4;
        at.add(off).write_volatile((colour >> 16) as u8);
        at.add(off + 1).write_volatile((colour >> 8) as u8);
        at.add(off + 2).write_volatile(colour as u8);
    }
}

unsafe fn fill(at: *mut u8, w: usize, h: usize,
               l: i32, t: i32, r: i32, b: i32, colour: u32) {
    unsafe {
        let mut y = t.max(0);
        while y < b.min(h as i32) {
            let mut x = l.max(0);
            while x < r.min(w as i32) {
                put(at, w, h, x, y, colour);
                x += 1;
            }
            y += 1;
        }
    }
}

/// One glyph onto a surface, blended by its own coverage. Shared by
/// `TextOutA` and `ExtTextOutA` so the two cannot drift.
unsafe fn glyph_at(at: *mut u8, sw: usize, sh: usize, x: i32, y: i32,
                   ch: u32, fg: u32, bg: u32, opaque: bool) -> i32 {
    unsafe {
        let mut shape = [0u8; 1024];
        let size = muninn_glyph(ch, shape.as_mut_ptr(), shape.len() as u64);
        if size == REFUSED {
            return 0;
        }
        let gw = (size & 0xFFFF_FFFF) as usize;
        let gh = (size >> 32) as usize;
        let channel = |c: u32, i: usize| ((c >> (16 - 8 * i)) & 0xFF) as u16;
        for row in 0..gh {
            let iy = y + row as i32;
            if iy < 0 || iy as usize >= sh {
                continue;
            }
            for col in 0..gw {
                let ix = x + col as i32;
                if ix < 0 || ix as usize >= sw {
                    continue;
                }
                let weight = shape[row * gw + col] as u16;
                if weight == 0 && !opaque {
                    continue;
                }
                let off = (iy as usize * sw + ix as usize) * 4;
                for i in 0..3 {
                    let under = if opaque {
                        channel(bg, i)
                    } else {
                        at.add(off + (2 - i)).read_volatile() as u16
                    };
                    let over = channel(fg, i);
                    let mixed = (over * weight + under * (255 - weight)) / 255;
                    at.add(off + (2 - i)).write_volatile(mixed as u8);
                }
            }
        }
        gw as i32
    }
}

// ---- fonts, and what they measure -----------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn CreateFontIndirectA(_lf: *const u8) -> Handle {
    (TAG_FONT | 1) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateFontIndirectW(_lf: *const u8) -> Handle {
    (TAG_FONT | 1) as Handle
}

/// `TEXTMETRICA`, filled from the font that is actually there.
///
/// The ascent and descent are split four to one, which is where this
/// font's baseline sits; everything else follows from the cell. A
/// program that lays out a terminal on these numbers gets a layout
/// that matches what will be drawn, which is the only promise that
/// matters here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextMetricsA(_dc: Handle, tm: *mut u8) -> i32 {
    unsafe {
        if tm.is_null() {
            return 0;
        }
        let (cw, ch) = cell();
        let put32 = |off: usize, v: i32| {
            (tm.add(off) as *mut i32).write_unaligned(v)
        };
        put32(0, ch);            // tmHeight
        put32(4, ch * 4 / 5);    // tmAscent
        put32(8, ch - ch * 4 / 5); // tmDescent
        put32(12, 0);            // tmInternalLeading
        put32(16, 0);            // tmExternalLeading
        put32(20, cw);           // tmAveCharWidth
        put32(24, cw);           // tmMaxCharWidth
        put32(28, 400);          // tmWeight - normal
        put32(32, 0);            // tmOverhang
        put32(36, 96);           // tmDigitizedAspectX
        put32(40, 96);           // tmDigitizedAspectY
        tm.add(44).write(32);    // tmFirstChar
        tm.add(45).write(255);   // tmLastChar
        tm.add(46).write(b'?');  // tmDefaultChar
        tm.add(47).write(b' ');  // tmBreakChar
        tm.add(48).write(0);     // tmItalic
        tm.add(49).write(0);     // tmUnderlined
        tm.add(50).write(0);     // tmStruckOut
        // FIXED_PITCH is not set, which in this one field means fixed:
        // the low bit is "variable pitch", and this font is not.
        tm.add(51).write(0x30);  // tmPitchAndFamily - modern, fixed
        tm.add(52).write(0);     // tmCharSet - ANSI
        1
    }
}

/// There is no outline font here, and saying so is the honest answer:
/// a program that asks gets zero and falls back to `TEXTMETRIC`, which
/// is a path it already has.
#[unsafe(no_mangle)]
pub extern "win64" fn GetOutlineTextMetricsA(
    _dc: Handle, _size: u32, _otm: *mut u8,
) -> u32 {
    0
}

unsafe fn widths_into(first: u32, last: u32, buf: *mut i32) -> i32 {
    unsafe {
        if buf.is_null() || last < first {
            return 0;
        }
        let (cw, _) = cell();
        for i in 0..=(last - first) {
            buf.add(i as usize).write_unaligned(cw);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharWidth32A(
    _dc: Handle, first: u32, last: u32, buf: *mut i32,
) -> i32 {
    unsafe { widths_into(first, last, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharWidth32W(
    _dc: Handle, first: u32, last: u32, buf: *mut i32,
) -> i32 {
    unsafe { widths_into(first, last, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharWidthA(
    _dc: Handle, first: u32, last: u32, buf: *mut i32,
) -> i32 {
    unsafe { widths_into(first, last, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharWidthW(
    _dc: Handle, first: u32, last: u32, buf: *mut i32,
) -> i32 {
    unsafe { widths_into(first, last, buf) }
}

/// A, B and C widths: nothing hangs left or right of a cell in a
/// monospaced bitmap font, so the whole advance is B.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCharABCWidthsFloatA(
    _dc: Handle, first: u32, last: u32, abc: *mut f32,
) -> i32 {
    unsafe {
        if abc.is_null() || last < first {
            return 0;
        }
        let (cw, _) = cell();
        for i in 0..=(last - first) {
            let at = abc.add(i as usize * 3);
            at.write_unaligned(0.0);
            at.add(1).write_unaligned(cw as f32);
            at.add(2).write_unaligned(0.0);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextExtentPointA(
    dc: Handle, text: *const u8, count: i32, size: *mut i32,
) -> i32 {
    unsafe { GetTextExtentPoint32A(dc, text, count, size) }
}

/// How much of a string fits in a given width, and where each
/// character lands - what a terminal uses to decide where to break.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTextExtentExPointA(
    _dc: Handle, _text: *const u8, count: i32, max: i32,
    fit: *mut i32, dx: *mut i32, size: *mut i32,
) -> i32 {
    unsafe {
        if count < 0 {
            return 0;
        }
        let (cw, ch) = cell();
        let mut fits = count;
        for n in 0..count {
            let upto = cw * (n + 1);
            if !dx.is_null() {
                dx.add(n as usize).write_unaligned(upto);
            }
            if max > 0 && upto > max && fits == count {
                fits = n;
            }
        }
        if !fit.is_null() {
            fit.write_unaligned(fits);
        }
        if !size.is_null() {
            size.write_unaligned(cw * count);
            size.add(1).write_unaligned(ch);
        }
        1
    }
}

/// Not supported, and said so rather than answered wrongly: a program
/// asking where a script reorders its glyphs is asking something this
/// font cannot answer, and zero sends it down its simple path.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCharacterPlacementW(
    _dc: Handle, _text: *const u16, _count: i32, _max: i32,
    _results: *mut u8, _flags: u32,
) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn TranslateCharsetInfo(
    _src: *mut u32, _info: *mut u8, _flags: u32,
) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetTextAlign(_dc: Handle, align: u32) -> u32 {
    TEXT_ALIGN.swap(align as usize, Ordering::Relaxed) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetTextAlign(_dc: Handle) -> u32 {
    TEXT_ALIGN.load(Ordering::Relaxed) as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetBkMode(_dc: Handle) -> i32 {
    BACK_MODE.load(Ordering::Relaxed) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetBkColor(_dc: Handle) -> u32 {
    BACK_COLOUR.load(Ordering::Relaxed) as u32
}

/// The call a terminal actually draws with.
///
/// Honours the opaque rectangle, per-character spacing and the
/// alignment flags that decide what the given point means; the
/// clipping rectangle is taken as advice, because every surface here
/// is already clipped to itself.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutA(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const i32,
    text: *const u8, count: u32, dx: *const i32,
) -> i32 {
    unsafe {
        trace_text(b"ExtTextOutA", dc, x, y, options, text, count, false);
        let Some((at, sw, sh)) = surface(dc) else { return 0 };
        let fg = TEXT_COLOUR.load(Ordering::Relaxed) as u32;
        let bg = BACK_COLOUR.load(Ordering::Relaxed) as u32;
        let opaque = BACK_MODE.load(Ordering::Relaxed) != 1;
        let (cw, ch) = cell();

        // ETO_OPAQUE: the rectangle is filled with the background
        // before anything is drawn, which is how a terminal erases
        // the cell it is about to write.
        const ETO_OPAQUE: u32 = 0x0002;
        if options & ETO_OPAQUE != 0 && !rect.is_null() {
            let l = rect.read_unaligned();
            let t = rect.add(1).read_unaligned();
            let r = rect.add(2).read_unaligned();
            let b = rect.add(3).read_unaligned();
            fill(at, sw, sh, l, t, r, b, bg);
        }
        if text.is_null() || count == 0 {
            return 1;
        }

        // Where the given point is on the text: its left edge by
        // default, its right or its centre when asked, and its
        // baseline rather than its top when TA_BASELINE is set.
        const TA_RIGHT: u32 = 2;
        const TA_CENTER: u32 = 6;
        const TA_BASELINE: u32 = 24;
        let align = TEXT_ALIGN.load(Ordering::Relaxed) as u32;
        let total: i32 = if dx.is_null() {
            cw * count as i32
        } else {
            let mut sum = 0;
            for n in 0..count as usize {
                sum += dx.add(n).read_unaligned();
            }
            sum
        };
        let mut pen = match align & 6 {
            TA_RIGHT => x - total,
            TA_CENTER => x - total / 2,
            _ => x,
        };
        let top = if align & TA_BASELINE != 0 {
            y - ch * 4 / 5
        } else {
            y
        };

        for n in 0..count as usize {
            let c = text.add(n).read_volatile() as u32;
            let drawn = glyph_at(at, sw, sh, pen, top, c, fg, bg,
                                 opaque && options & ETO_OPAQUE == 0);
            pen += if dx.is_null() {
                if drawn > 0 { drawn } else { cw }
            } else {
                dx.add(n).read_unaligned()
            };
        }
        1
    }
}

/// The wide version, for the characters that fit in one: anything
/// outside the basic plane is drawn as the font's own replacement
/// rather than silently skipped.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtTextOutW(
    dc: Handle, x: i32, y: i32, options: u32, rect: *const i32,
    text: *const u16, count: u32, dx: *const i32,
) -> i32 {
    unsafe {
        trace_text(b"ExtTextOutW", dc, x, y, options, text as *const u8, count, true);
        let Some((at, sw, sh)) = surface(dc) else { return 0 };
        let fg = TEXT_COLOUR.load(Ordering::Relaxed) as u32;
        let bg = BACK_COLOUR.load(Ordering::Relaxed) as u32;
        let opaque = BACK_MODE.load(Ordering::Relaxed) != 1;
        let (cw, _) = cell();
        const ETO_OPAQUE: u32 = 0x0002;
        if options & ETO_OPAQUE != 0 && !rect.is_null() {
            let l = rect.read_unaligned();
            let t = rect.add(1).read_unaligned();
            let r = rect.add(2).read_unaligned();
            let b = rect.add(3).read_unaligned();
            fill(at, sw, sh, l, t, r, b, bg);
        }
        if text.is_null() || count == 0 {
            return 1;
        }
        let mut pen = x;
        for n in 0..count as usize {
            let c = text.add(n).read_volatile() as u32;
            let drawn = glyph_at(at, sw, sh, pen, y, c, fg, bg,
                                 opaque && options & ETO_OPAQUE == 0);
            pen += if dx.is_null() {
                if drawn > 0 { drawn } else { cw }
            } else {
                dx.add(n).read_unaligned()
            };
        }
        1
    }
}

// ---- objects, and the primitives that use them ----------------------

/// The stock objects, by the numbers Windows gives them. Brushes and
/// pens carry their colour in the handle, so a stock white brush and
/// one a program made are the same kind of thing.
#[unsafe(no_mangle)]
pub extern "win64" fn GetStockObject(which: i32) -> Handle {
    let h = match which {
        0 => TAG_BRUSH | 0xFFFFFF,  // WHITE_BRUSH
        1 => TAG_BRUSH | 0xC0C0C0,  // LTGRAY_BRUSH
        2 => TAG_BRUSH | 0x808080,  // GRAY_BRUSH
        3 => TAG_BRUSH | 0x404040,  // DKGRAY_BRUSH
        4 => TAG_BRUSH,             // BLACK_BRUSH
        5 => TAG_NULL_BRUSH,        // NULL_BRUSH
        6 => TAG_PEN | 0xFFFFFF,    // WHITE_PEN
        7 => TAG_PEN,               // BLACK_PEN
        8 => TAG_NULL_PEN,          // NULL_PEN
        10..=14 | 16 | 17 => TAG_FONT | 1,  // every stock font is the font
        15 => TAG_PALETTE,          // DEFAULT_PALETTE
        _ => return core::ptr::null_mut(),
    };
    h as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateSolidBrush(colour: u32) -> Handle {
    (TAG_BRUSH | (colour as usize & 0xFF_FFFF)) as Handle
}

/// A pen's width and style are not kept: every line here is one pixel
/// and solid. Said plainly rather than pretended - a program drawing
/// a four-pixel dashed border gets a one-pixel solid one.
#[unsafe(no_mangle)]
pub extern "win64" fn CreatePen(style: i32, _width: i32, colour: u32) -> Handle {
    // PS_NULL draws nothing, which is a distinction worth keeping.
    if style == 5 {
        return TAG_NULL_PEN as Handle;
    }
    (TAG_PEN | (colour as usize & 0xFF_FFFF)) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreatePalette(_log: *const u8) -> Handle {
    TAG_PALETTE as Handle
}

/// What a `LOGFONT` or a `LOGBRUSH` looks like from here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetObjectA(
    object: Handle, size: i32, out: *mut u8,
) -> i32 {
    unsafe {
        let h = object as usize;
        if out.is_null() || size <= 0 {
            return 0;
        }
        match h & TAG_MASK {
            TAG_FONT if size >= 60 => {
                let (cw, ch) = cell();
                let put32 = |off: usize, v: i32| {
                    (out.add(off) as *mut i32).write_unaligned(v)
                };
                put32(0, ch);      // lfHeight
                put32(4, cw);      // lfWidth
                put32(8, 0);
                put32(12, 0);
                put32(16, 400);    // lfWeight
                for i in 20..28 {
                    out.add(i).write(0);
                }
                out.add(27).write(0x31);  // FIXED_PITCH | FF_MODERN
                let name = b"Muninn Mono\0";
                for (i, b) in name.iter().enumerate() {
                    out.add(28 + i).write(*b);
                }
                60
            }
            TAG_BRUSH if size >= 16 => {
                (out as *mut u32).write_unaligned(0);  // BS_SOLID
                (out.add(4) as *mut u32)
                    .write_unaligned((h & 0xFF_FFFF) as u32);
                (out.add(8) as *mut u64).write_unaligned(0);
                16
            }
            _ => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentObject(_dc: Handle, kind: u32) -> Handle {
    match kind {
        1 => CURRENT_PEN.load(Ordering::Relaxed) as Handle,   // OBJ_PEN
        2 => CURRENT_BRUSH.load(Ordering::Relaxed) as Handle, // OBJ_BRUSH
        6 => (TAG_FONT | 1) as Handle,                        // OBJ_FONT
        _ => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MoveToEx(
    _dc: Handle, x: i32, y: i32, old: *mut i32,
) -> i32 {
    unsafe {
        if !old.is_null() {
            old.write_unaligned(PEN_X.load(Ordering::Relaxed) as i32);
            old.add(1).write_unaligned(PEN_Y.load(Ordering::Relaxed) as i32);
        }
        PEN_X.store(x as usize, Ordering::Relaxed);
        PEN_Y.store(y as usize, Ordering::Relaxed);
        1
    }
}

/// A line, by the oldest method there is: step along the long axis and
/// let the error term decide when to step the short one.
unsafe fn line(at: *mut u8, w: usize, h: usize,
               x0: i32, y0: i32, x1: i32, y1: i32, colour: u32) {
    unsafe {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 },
                        if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y) = (x0, y0);
        let mut err = dx + dy;
        loop {
            put(at, w, h, x, y, colour);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = err * 2;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LineTo(dc: Handle, x: i32, y: i32) -> i32 {
    unsafe {
        let pen = CURRENT_PEN.load(Ordering::Relaxed);
        let (x0, y0) = (PEN_X.load(Ordering::Relaxed) as i32,
                        PEN_Y.load(Ordering::Relaxed) as i32);
        PEN_X.store(x as usize, Ordering::Relaxed);
        PEN_Y.store(y as usize, Ordering::Relaxed);
        if pen & TAG_MASK != TAG_PEN {
            return 1;
        }
        let Some((at, w, h)) = surface(dc) else { return 0 };
        line(at, w, h, x0, y0, x, y, (pen & 0xFF_FFFF) as u32);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn Polyline(
    dc: Handle, points: *const i32, count: i32,
) -> i32 {
    unsafe {
        if points.is_null() || count < 2 {
            return 0;
        }
        let pen = CURRENT_PEN.load(Ordering::Relaxed);
        if pen & TAG_MASK != TAG_PEN {
            return 1;
        }
        let Some((at, w, h)) = surface(dc) else { return 0 };
        let colour = (pen & 0xFF_FFFF) as u32;
        for n in 0..count as usize - 1 {
            let p = points.add(n * 2);
            line(at, w, h,
                 p.read_unaligned(), p.add(1).read_unaligned(),
                 p.add(2).read_unaligned(), p.add(3).read_unaligned(),
                 colour);
        }
        1
    }
}

/// Filled with the brush, outlined with the pen, which is what the
/// call means - and the reason a program gets a box rather than two
/// of the four sides.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn Rectangle(
    dc: Handle, l: i32, t: i32, r: i32, b: i32,
) -> i32 {
    unsafe {
        let Some((at, w, h)) = surface(dc) else { return 0 };
        let brush = CURRENT_BRUSH.load(Ordering::Relaxed);
        if brush & TAG_MASK == TAG_BRUSH {
            fill(at, w, h, l, t, r, b, (brush & 0xFF_FFFF) as u32);
        }
        let pen = CURRENT_PEN.load(Ordering::Relaxed);
        if pen & TAG_MASK == TAG_PEN {
            let c = (pen & 0xFF_FFFF) as u32;
            line(at, w, h, l, t, r - 1, t, c);
            line(at, w, h, r - 1, t, r - 1, b - 1, c);
            line(at, w, h, r - 1, b - 1, l, b - 1, c);
            line(at, w, h, l, b - 1, l, t, c);
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetPixel(
    dc: Handle, x: i32, y: i32, colour: u32,
) -> u32 {
    unsafe {
        let Some((at, w, h)) = surface(dc) else { return u32::MAX };
        put(at, w, h, x, y, colour);
        colour
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPixel(dc: Handle, x: i32, y: i32) -> u32 {
    unsafe {
        let Some((at, w, h)) = surface(dc) else { return u32::MAX };
        if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
            return u32::MAX;
        }
        let off = (y as usize * w + x as usize) * 4;
        let b = at.add(off).read_volatile() as u32;
        let g = at.add(off + 1).read_volatile() as u32;
        let r = at.add(off + 2).read_volatile() as u32;
        r | (g << 8) | (b << 16)
    }
}

/// A bitmap with its own pixels, which is a memory surface by another
/// name. The bits a caller hands over are copied in when given.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateBitmap(
    width: i32, height: i32, _planes: u32, _bpp: u32, bits: *const u8,
) -> Handle {
    unsafe {
        let made = CreateCompatibleBitmap(core::ptr::null_mut(),
                                          width, height);
        if made.is_null() || bits.is_null() {
            return made;
        }
        let n = (width.max(0) as usize) * (height.max(0) as usize) * 4;
        let at = made as *mut u8;
        for i in 0..n {
            at.add(i).write_volatile(bits.add(i).read_volatile());
        }
        made
    }
}

/// Reading pixels back out of a surface. Only the shape this library
/// keeps - 32 bits, top down - and a refusal for anything else,
/// because a wrong answer here is a program drawing from garbage.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDIBits(
    _dc: Handle, bitmap: Handle, start: u32, lines: u32,
    out: *mut u8, info: *mut u8, _usage: u32,
) -> i32 {
    unsafe {
        let Some((at, w, h)) = surface(bitmap) else { return 0 };
        if !info.is_null() {
            // Fill in the header for a caller asking what it is.
            let put32 = |off: usize, v: i32| {
                (info.add(off) as *mut i32).write_unaligned(v)
            };
            put32(0, 40);
            put32(4, w as i32);
            put32(8, h as i32);
            (info.add(12) as *mut u16).write_unaligned(1);
            (info.add(14) as *mut u16).write_unaligned(32);
            put32(16, 0);
            put32(20, (w * h * 4) as i32);
        }
        if out.is_null() {
            return h as i32;
        }
        let first = start as usize;
        let count = (lines as usize).min(h.saturating_sub(first));
        for row in 0..count {
            let from = (first + row) * w * 4;
            let to = row * w * 4;
            for i in 0..w * 4 {
                out.add(to + i).write_volatile(
                    at.add(from + i).read_volatile());
            }
        }
        count as i32
    }
}

// ---- the parts that have nothing to do here -------------------------
//
// Clipping, palettes and mapping modes all describe a device this one
// is not. Every surface is already clipped to itself, every colour is
// already true, and the only mapping mode is one pixel to one pixel.
// Each returns the answer that means "done, and nothing changed",
// which is true rather than merely convenient.

#[unsafe(no_mangle)]
pub extern "win64" fn IntersectClipRect(
    _dc: Handle, _l: i32, _t: i32, _r: i32, _b: i32,
) -> i32 {
    2  // SIMPLEREGION
}

#[unsafe(no_mangle)]
pub extern "win64" fn ExcludeClipRect(
    _dc: Handle, _l: i32, _t: i32, _r: i32, _b: i32,
) -> i32 {
    2
}

#[unsafe(no_mangle)]
pub extern "win64" fn SelectPalette(
    _dc: Handle, _palette: Handle, _background: i32,
) -> Handle {
    TAG_PALETTE as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn RealizePalette(_dc: Handle) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetPaletteEntries(
    _palette: Handle, _start: u32, _count: u32, _entries: *const u8,
) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnrealizeObject(_object: Handle) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn UpdateColors(_dc: Handle) -> i32 {
    1
}

/// Only one mapping mode is real here, and it is the default.
#[unsafe(no_mangle)]
pub extern "win64" fn SetMapMode(_dc: Handle, mode: i32) -> i32 {
    let _ = mode;
    1  // MM_TEXT
}

// ---- the kernel-mode display thunks ----------------------------------
//
// `D3DKMT*` are the user-mode doors into the Windows display driver's
// kernel half: opening an adapter by LUID or GDI name, making a kernel
// device, and sharing allocations, keyed mutexes and sync objects
// between processes and APIs by NT handle. Each takes one pointer to a
// structure of arguments and returns an NTSTATUS.
//
// There is no WDDM kernel here, and no adapter handle to give out, so
// every one answers STATUS_NOT_SUPPORTED. That is a true answer and a
// safe one: DXVK reaches for these only for interop - D3D9/D3D11
// shared resources, keyed mutexes, the D3DKMT adapter handle a
// shared-resource path needs - and treats failure as "this resource
// cannot be shared", carrying on with the Vulkan device it already has.
// Nothing it needs to draw goes through them.

/// STATUS_NOT_SUPPORTED, 0xC00000BB, as the signed NTSTATUS it is.
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BB_u32 as i32;

macro_rules! not_supported {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "win64" fn $name(_args: *mut c_void) -> i32 {
            STATUS_NOT_SUPPORTED
        }
    )*};
}

not_supported! {
    D3DKMTCloseAdapter
    D3DKMTCreateDCFromMemory
    D3DKMTCreateDevice
    D3DKMTCreateKeyedMutex2
    D3DKMTDestroyAllocation
    D3DKMTDestroyDCFromMemory
    D3DKMTDestroyDevice
    D3DKMTDestroyKeyedMutex
    D3DKMTDestroySynchronizationObject
    D3DKMTEnumAdapters2
    D3DKMTEscape
    D3DKMTOpenAdapterFromGdiDisplayName
    D3DKMTOpenAdapterFromHdc
    D3DKMTOpenAdapterFromLuid
    D3DKMTOpenKeyedMutex
    D3DKMTOpenResource2
    D3DKMTOpenResourceFromNtHandle
    D3DKMTOpenSyncObjectFromNtHandle
    D3DKMTOpenSynchronizationObject
    D3DKMTQueryAdapterInfo
    D3DKMTQueryResourceInfo
    D3DKMTQueryResourceInfoFromNtHandle
    D3DKMTShareObjects
}

// ---- OpenGL's pixel formats --------------------------------------------
//
// The three calls GDI makes on OpenGL's behalf: pick a pixel format for
// a device context, set it, and present the back buffer. On Windows they
// reach the OpenGL driver (the ICD) a graphics card installs. There is
// no OpenGL here at all - the GPU is driven through Vulkan, which is
// what DXVK turns Direct3D into - so there is no pixel format to choose
// and none can be set or presented. A program that asks is one trying
// OpenGL, and refusing at the first call sends it to its other renderer
// (for a Unity player, Direct3D 11) before it has built anything on top.

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PIXEL_FORMAT: u32 = 2000;

/// 0, the "no format matched" answer, with ERROR_NOT_SUPPORTED: there
/// are no formats to match against.
#[unsafe(no_mangle)]
pub extern "win64" fn ChoosePixelFormat(_dc: Handle, _wanted: *const c_void) -> i32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
}

/// FALSE with ERROR_INVALID_PIXEL_FORMAT: whatever number was passed,
/// ChoosePixelFormat never gave it out, so it names no format.
#[unsafe(no_mangle)]
pub extern "win64" fn SetPixelFormat(_dc: Handle, _format: i32, _wanted: *const c_void) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_PIXEL_FORMAT) };
    0
}

/// FALSE with ERROR_INVALID_PIXEL_FORMAT: no device context here has a
/// pixel format, so none has a back buffer to swap.
#[unsafe(no_mangle)]
pub extern "win64" fn SwapBuffers(_dc: Handle) -> i32 {
    unsafe { SetLastError(ERROR_INVALID_PIXEL_FORMAT) };
    0
}
