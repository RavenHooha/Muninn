//! The framebuffer, and a console drawn into it.
//!
//! The bootloader hands us a linear framebuffer and leaves. There is no
//! firmware text mode to fall back on, so drawing glyphs ourselves is the
//! only way to put a character on the screen.

use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use core::fmt::{self, Write};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};
use spin::Mutex;

// Big enough to read from across the room, which is the only way this
// gets read on a machine with no serial port.
const HEIGHT: RasterHeight = RasterHeight::Size24;
const WEIGHT: FontWeight = FontWeight::Regular;
const LINE_GAP: usize = 2;
const MARGIN: usize = 8;

pub struct Screen {
    buf: &'static mut [u8],
    info: FrameBufferInfo,
    x: usize,
    y: usize,
}

impl Screen {
    pub fn new(buf: &'static mut [u8], info: FrameBufferInfo) -> Self {
        let mut s = Self { buf, info, x: MARGIN, y: MARGIN };
        s.clear();
        s
    }

    pub fn clear(&mut self) {
        self.buf.fill(0);
        self.x = MARGIN;
        self.y = MARGIN;
    }

    pub fn size(&self) -> (usize, usize) {
        (self.info.width, self.info.height)
    }

    /// One pixel. `v` is an intensity the glyph rasteriser produced; the
    /// pixel format decides where the bytes go.
    fn pixel(&mut self, x: usize, y: usize, v: u8) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let bpp = self.info.bytes_per_pixel;
        let off = (y * self.info.stride + x) * bpp;
        if off + bpp > self.buf.len() {
            return;
        }
        let px = match self.info.pixel_format {
            // Amber on black. Easier on the eye than white at 3am.
            PixelFormat::Bgr => [v / 3, (v as u16 * 8 / 10) as u8, v, 0],
            PixelFormat::Rgb => [v, (v as u16 * 8 / 10) as u8, v / 3, 0],
            PixelFormat::U8 => [v, 0, 0, 0],
            _ => [v, v, v, 0],
        };
        self.buf[off..off + bpp].copy_from_slice(&px[..bpp]);
    }

    /// Blanks the line being written and returns to its start, so the
    /// same line can be redrawn. There is no cursor control here and no
    /// terminal underneath — we own the pixels, so a countdown that sits
    /// still is a rectangle fill and a reset of x.
    pub fn restart_line(&mut self) {
        let h = HEIGHT.val();
        let row = self.info.stride * self.info.bytes_per_pixel;
        let from = self.y * row;
        let to = ((self.y + h).min(self.info.height)) * row;
        if to <= self.buf.len() && from < to {
            self.buf[from..to].fill(0);
        }
        self.x = MARGIN;
    }

    fn newline(&mut self) {
        self.x = MARGIN;
        self.y += HEIGHT.val() + LINE_GAP;
        if self.y + HEIGHT.val() + MARGIN >= self.info.height {
            self.scroll();
            // Land in the band `scroll` just blanked, which is the last
            // line height of the screen. Stepping back by one line
            // instead only lands there when the previous line happened
            // to end flush with the bottom, and otherwise writes on top
            // of text that is still there — two lines superimposed.
            self.y = self.info.height.saturating_sub(HEIGHT.val() + LINE_GAP);
        }
    }

    /// Moves everything up one line and clears the last.
    ///
    /// Needed before the kernel can run anywhere but QEMU: a laptop has
    /// no serial port, so the screen is the only output there is, and a
    /// console that wipes itself when full loses exactly the results you
    /// booted it to see.
    ///
    /// A memmove of the whole framebuffer, which at 1080p is about eight
    /// megabytes a line. Slow, and it does not matter — this happens at
    /// human reading speed, not in a loop.
    fn scroll(&mut self) {
        let line = HEIGHT.val() + LINE_GAP;
        let row = self.info.stride * self.info.bytes_per_pixel;
        let shift = line * row;
        let used = self.info.height * row;
        if shift >= used {
            self.buf.fill(0);
            return;
        }
        self.buf.copy_within(shift..used, 0);
        self.buf[used - shift..used].fill(0);
    }

    fn glyph(&mut self, c: char) {
        match c {
            '\n' => return self.newline(),
            '\r' => {
                self.x = MARGIN;
                return;
            }
            _ => {}
        }
        let w = get_raster_width(WEIGHT, HEIGHT);
        if self.x + w >= self.info.width {
            self.newline();
        }
        // Anything the font does not cover becomes a block, so a missing
        // glyph is obvious rather than invisible.
        let r = match get_raster(c, WEIGHT, HEIGHT) {
            Some(r) => r,
            None => get_raster('\u{fffd}', WEIGHT, HEIGHT)
                .or_else(|| get_raster('?', WEIGHT, HEIGHT))
                .expect("font has no fallback glyph"),
        };
        for (dy, row) in r.raster().iter().enumerate() {
            for (dx, &v) in row.iter().enumerate() {
                self.pixel(self.x + dx, self.y + dy, v);
            }
        }
        self.x += w;
    }
}

impl Write for Screen {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.glyph(c);
        }
        Ok(())
    }
}

pub static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

pub fn init(buf: &'static mut [u8], info: FrameBufferInfo) {
    *SCREEN.lock() = Some(Screen::new(buf, info));
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    if let Some(s) = SCREEN.lock().as_mut() {
        s.write_fmt(args).ok();
    }
}

/// Redraws the current line in place. Serial gets a carriage return,
/// which is the same idea in a terminal.
pub fn overwrite(args: fmt::Arguments) {
    if let Some(s) = SCREEN.lock().as_mut() {
        s.restart_line();
        s.write_fmt(args).ok();
    }
    crate::serial::_print(format_args!("\r{}", args));
}

/// Writes to the screen and the serial port at once. Serial is the record,
/// the screen is the proof it booted.
#[macro_export]
macro_rules! println {
    () => ($crate::serial::_both(format_args!("\n")));
    ($($arg:tt)*) => (
        $crate::serial::_both(format_args!("{}\n", format_args!($($arg)*)))
    );
}
