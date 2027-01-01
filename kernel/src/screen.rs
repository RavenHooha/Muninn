//! The framebuffer, and a console drawn into it.
//!
//! The bootloader hands us a linear framebuffer and leaves. There is no
//! firmware text mode to fall back on, so drawing glyphs ourselves is the
//! only way to put a character on the screen.

use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use core::fmt::{self, Write};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};
use crate::lock::Mutex;

// Big enough to read from across the room, which is the only way this
// gets read on a machine with no serial port.
const HEIGHT: RasterHeight = RasterHeight::Size24;
const WEIGHT: FontWeight = FontWeight::Regular;
const LINE_GAP: usize = 2;

/// How many text lines the screen moves at once, decided at boot from
/// what a full-screen redraw actually costs on this machine.
///
/// Starts at eight so that the boot output before the measurement is
/// taken is not the slow case.
static SCROLL_BATCH: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(8);

/// Picks the batch size from a measured redraw, in microseconds.
///
/// The reasoning that matters here, and which I had backwards at first:
/// batching does not make a scroll shorter, it makes scrolls rarer. The
/// stall is one whole redraw either way. So there is no batch size that
/// turns an expensive redraw into smooth scrolling - it only turns a
/// crawl into fewer, larger jumps, which is what moving eight lines at a
/// time looked like.
///
/// Which means the only way to scroll smoothly is for a redraw to be
/// cheap, and whether it is cheap is a property of the machine, not
/// something to guess at. Under about three milliseconds, move one line
/// and let it scroll properly. Above that, batch, because fewer jumps is
/// the best that is available.
pub fn tune_scrolling(redraw_micros: u64) -> usize {
    if redraw_micros <= 3_000 {
        PAGE_ON_FULL.store(false, core::sync::atomic::Ordering::Relaxed);
        SCROLL_BATCH.store(1, core::sync::atomic::Ordering::Relaxed);
        return 1;
    }
    // Too expensive to scroll. Measured on the laptop this is for: a
    // redraw is 43 ms, which is 345 MB/s across the display aperture and
    // is the hardware's ceiling rather than anything the copy does wrong
    // - non-temporal stores changed it by seven microseconds out of
    // forty-three thousand. Scrolling a line at a time would need 4.9
    // GB/s, fourteen times what is there, so smooth scrolling is not
    // reachable from here at all. It needs the display to change where
    // it reads from instead of us moving the pixels, which is a graphics
    // driver.
    //
    // So the screen pages instead: when it fills, it clears and starts
    // again at the top. One redraw per screenful rather than one per
    // batch of lines - about three and a half times less copying for a
    // full screen of output - and one clean flash instead of repeated
    // lurches, which is also the thing that was actually complained
    // about. Nothing is lost that matters: BOOT.LOG keeps every line
    // regardless of what the screen is showing.
    PAGE_ON_FULL.store(true, core::sync::atomic::Ordering::Relaxed);
    0
}

/// Whether a full screen clears rather than scrolls.
static PAGE_ON_FULL: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn pages() -> bool {
    PAGE_ON_FULL.load(core::sync::atomic::Ordering::Relaxed)
}

/// How many text lines the screen moves at once when it fills.
///
/// Scrolling costs a full-screen copy across the video bus however far it
/// moves, because every row changes and `flush` has to send all of them.
/// At one line per scroll a screenful of boot log pays that cost once per
/// line, which is what made the output appear to inch down the screen
/// rather than scroll. Moving several lines at a time pays it once per
/// batch instead — eight lines is an eighth of the copying — and text
/// that steps reads better than text that crawls.
///
/// This is the only lever available. The copy cannot be made cheaper and
/// it cannot be made smaller, because after a scroll there is no row on
/// the screen that still holds what it held before.
fn scroll_lines() -> usize {
    SCROLL_BATCH.load(core::sync::atomic::Ordering::Relaxed).max(1)
}
const MARGIN: usize = 8;

/// A byte buffer that starts on its own page.
///
/// The console's shadow is sampled by the GPU as a texture, and a GPU
/// mapping is page-for-page: a buffer that begins mid-page cannot be
/// handed to it, and a plain `Vec<u8>` promises no alignment at all.
/// Deref makes it a slice everywhere else.
pub struct Pages {
    ptr: *mut u8,
    len: usize,
}

// One owner inside the Screen, behind the SCREEN mutex like the rest.
unsafe impl Send for Pages {}

impl Pages {
    const fn empty() -> Self {
        Pages { ptr: core::ptr::null_mut(), len: 0 }
    }

    pub fn zeroed(len: usize) -> Self {
        Self::if_there_is_room(len).expect("no memory for a page buffer")
    }

    /// The same, or None. For what is the size of a screen: at 2560x1440
    /// one is 22 MiB, and a desktop has a dozen of them. When the heap
    /// could not grow they filled it, and the one that did not fit panicked
    /// the boot (2026-12-27).
    pub fn if_there_is_room(len: usize) -> Option<Self> {
        let layout = core::alloc::Layout::from_size_align(len.max(1), 4096).ok()?;
        let ptr = unsafe { alloc::alloc::alloc_zeroed(layout) };
        (!ptr.is_null()).then_some(Pages { ptr, len })
    }

    /// Where the buffer starts - a page boundary by construction.
    pub fn addr(&self) -> usize {
        self.ptr as usize
    }
}

impl core::ops::Deref for Pages {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

impl core::ops::DerefMut for Pages {
    fn deref_mut(&mut self) -> &mut [u8] {
        if self.len == 0 {
            &mut []
        } else {
            unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        unsafe {
            alloc::alloc::dealloc(self.ptr,
                core::alloc::Layout::from_size_align(self.len.max(1), 4096).unwrap());
        }
    }
}

pub struct Screen {
    /// The real framebuffer. Written to, never read from.
    fb: &'static mut [u8],
    /// A copy in ordinary memory, which is where all the work happens.
    ///
    /// Video memory is mapped uncached or write-combining. Writes to it
    /// are merely slow; *reads* are glacial, often a hundred times worse
    /// than RAM. Scrolling with `copy_within` over the framebuffer read
    /// eleven megabytes back across that bus for every line, which is
    /// what made the console tick rather than flow.
    ///
    /// So: draw here, scroll here, and push out only what changed.
    ///
    /// On its own pages rather than in a Vec, because the GPU samples
    /// this buffer as the desktop's console window - the live image
    /// already exists here, and mapping it costs nothing per glyph.
    shadow: Pages,
    /// The console's own layer: text, and nothing a program drew.
    ///
    /// The shadow is what the screen shows, which is the console with
    /// every visible window composited on top. This is the console
    /// alone, so a window that goes away can have what it covered put
    /// back - there is nothing else that holds it.
    ///
    /// It was one buffer, and closing a window left its pixels on the
    /// screen with the console writing over the top of them. Saving the
    /// region before drawing over it was tried first and is wrong for a
    /// reason worth keeping: a window repaints, and the second paint
    /// saves the first paint's own pixels.
    base: alloc::vec::Vec<u8>,
    info: FrameBufferInfo,
    x: usize,
    y: usize,
    /// Rows of the shadow that differ from the screen, as a half-open
    /// range. Nothing is sent until something asks.
    dirty: Option<(usize, usize)>,
    /// The colour the next glyph is drawn in, and the one its cell is
    /// filled with first, as 0xRRGGBB. Set by the escape sequences
    /// every program on earth already emits.
    fg: u32,
    bg: Option<u32>,
    bright: bool,
    /// Where we are in an escape sequence, if we are in one. A
    /// sequence can arrive split across writes - a program may send
    /// the escape and the bracket in separate calls - so the state
    /// lives here rather than inside one call's loop.
    esc: Esc,
    params: [u16; 8],
    nparams: usize,
    /// Everything written here, as characters - see `Text`.
    text: Text,
    /// Whether there is a heap to remember into.
    ///
    /// The console draws before the memory manager runs - its own
    /// bring-up prints through here - so the first characters of a
    /// boot arrive when an allocation is a panic. Remembering waits
    /// for somebody who knows the heap is up to say so, which is
    /// `enable_shadow` for the console and `adopt` for a session.
    /// The handful of lines printed before that are pixels only, and
    /// the serial transcript has them anyway.
    remembering: bool,
}

/// How much of an escape sequence has arrived.
#[derive(Clone, Copy, PartialEq)]
enum Esc {
    /// Not in one. The common case, and the fast path.
    No,
    /// An escape has arrived; a bracket makes it a CSI.
    Open,
    /// Inside a CSI: digits and semicolons until a final letter.
    Csi,
}

/// One character as a terminal remembers it - what it is, and the
/// colours it was written in.
#[derive(Clone, Copy)]
struct Cell {
    ch: char,
    fg: u32,
    bg: Option<u32>,
}

/// What a terminal has said, as characters rather than pixels.
///
/// The console drew straight into a framebuffer and kept nothing, and
/// that is a surface, not a terminal: it cannot rewrap when its window
/// changes shape, and it cannot show a line that has scrolled off
/// because the line is gone. Keeping the characters costs a few
/// megabytes and buys both - a resize re-lays the text to the new
/// width, and a wheel goes back through it.
struct Text {
    /// Logical lines, oldest first. A line is as long as it is; where
    /// it breaks on screen is a question of how wide the window is
    /// now, which is the whole point of keeping them unbroken.
    lines: alloc::collections::VecDeque<alloc::vec::Vec<Cell>>,
    /// How many visual rows the view sits above the bottom. Zero is
    /// the live tail.
    lift: usize,
}

/// How far back a terminal remembers. Four thousand lines of a wide
/// window is a few megabytes, and the machine has gigabytes.
const SCROLLBACK: usize = 4000;
/// A line nothing ever ends is not a reason to run out of memory.
const LINE_CAP: usize = 4096;

/// The sixteen colours every terminal has agreed on since the
/// seventies, as 0xRRGGBB: eight, then their bright halves.
const PALETTE: [u32; 16] = [
    0x1a1a1a, 0xcd3131, 0x2faf4d, 0xcdad28,
    0x3b6fd4, 0xbc49bc, 0x2aa9a9, 0xd0d0d0,
    0x6a6a6a, 0xff5555, 0x55e07a, 0xffd75f,
    0x6fa8ff, 0xff79ff, 0x5fe0e0, 0xffffff,
];

/// What the console writes in when nobody has said otherwise: amber,
/// which is what it has always been.
const DEFAULT_FG: u32 = 0xffcc55;

impl Screen {
    /// Starts without a shadow, because the screen has to work before
    /// there is a heap to allocate one from — the memory manager's own
    /// output goes through here. Writes go straight to the framebuffer
    /// until `enable_shadow` is called, which is slow and correct.
    pub fn new(fb: &'static mut [u8], info: FrameBufferInfo) -> Self {
        let mut s = Self {
            fb,
            shadow: Pages::empty(),
            base: alloc::vec::Vec::new(),
            info,
            x: MARGIN,
            y: MARGIN,
            dirty: None,
            fg: DEFAULT_FG,
            bg: None,
            bright: false,
            esc: Esc::No,
            params: [0; 8],
            nparams: 0,
            text: Text {
                lines: alloc::collections::VecDeque::new(),
                lift: 0,
            },
            remembering: false,
        };
        s.clear();
        s.flush();
        s
    }

    fn shadowed(&self) -> bool {
        !self.shadow.is_empty()
    }

    /// Takes a copy of what is on screen and works from it thereafter.
    pub fn enable_shadow(&mut self) {
        if self.shadowed() {
            return;
        }
        // A shadow means a heap, and a heap means the text can be
        // kept rather than only drawn.
        self.remembering = true;
        let mut v = Pages::zeroed(self.fb.len());
        // Read the framebuffer exactly once, ever, so the shadow starts
        // out matching what is already displayed.
        v.copy_from_slice(self.fb);
        let mut b = alloc::vec![0u8; self.fb.len()];
        b.copy_from_slice(&v);
        self.base = b;
        self.shadow = v;
    }

    /// The live console image for the GPU to sample: start address,
    /// width and height in pixels, pitch in bytes. The address is
    /// page-aligned by the shadow's own construction.
    pub fn surface(&self) -> Option<(usize, u32, u32, u32)> {
        if !self.shadowed() {
            return None;
        }
        Some((self.shadow.addr(), self.info.width as u32,
              self.info.height as u32,
              (self.info.stride * self.info.bytes_per_pixel) as u32))
    }

    pub fn clear(&mut self) {
        if self.shadowed() {
            self.base.fill(0);
            self.shadow.fill(0);
        } else {
            self.fb.fill(0);
        }
        self.text.lines.clear();
        self.text.lift = 0;
        self.x = MARGIN;
        self.y = MARGIN;
        self.touch(0, self.info.height);
    }

    /// Marks rows `from..to` as needing to be sent.
    /// The screen's height in pixels, for callers outside this module.
    pub fn height(&self) -> usize {
        self.info.height
    }

    /// Marks everything dirty. Named apart from `touch` so that a full
    /// redraw is something a caller asks for on purpose.
    pub fn touch_all(&mut self, h: usize) {
        self.touch(0, h);
    }

    fn touch(&mut self, from: usize, to: usize) {
        let to = to.min(self.info.height);
        self.dirty = Some(match self.dirty {
            None => (from, to),
            Some((a, b)) => (a.min(from), b.max(to)),
        });
    }

    /// Copies the console layer into what will be shown.
    ///
    /// The first half of compositing: the console underneath, then every
    /// visible window over it, then the result sent. Over the dirty rows
    /// only, which is what the console just changed.
    pub fn compose(&mut self) {
        if !self.shadowed() {
            return;
        }
        let Some((from, to)) = self.dirty else { return };
        let row = self.info.stride * self.info.bytes_per_pixel;
        let a = from * row;
        let b = (to * row).min(self.shadow.len()).min(self.base.len());
        if a >= b {
            return;
        }
        self.shadow[a..b].copy_from_slice(&self.base[a..b]);
        GENERATION.fetch_add(1, core::sync::atomic::Ordering::Release);
    }

    /// Copies one rectangle of the console layer into what will be
    /// shown, for a window that has gone away and left a hole.
    pub fn compose_rect(&mut self, x: usize, y: usize, w: usize, h: usize) {
        if !self.shadowed() {
            return;
        }
        let bpp = self.info.bytes_per_pixel;
        let right = (x + w).min(self.info.width);
        let bottom = (y + h).min(self.info.height);
        if right <= x {
            return;
        }
        for line in y..bottom {
            let at = (line * self.info.stride + x) * bpp;
            let len = (right - x) * bpp;
            if at + len > self.shadow.len() || at + len > self.base.len() {
                break;
            }
            let (shadow, base) = (&mut self.shadow, &self.base);
            shadow[at..at + len].copy_from_slice(&base[at..at + len]);
        }
        self.touch(y, bottom);
    }

    /// Sends the changed rows to the screen.
    ///
    /// The only place the framebuffer is touched at all, and only ever
    /// written. Copied in `usize` chunks rather than bytes, because a
    /// write-combining buffer fills far better with wide stores.
    pub fn flush(&mut self) {
        let Some((from, to)) = self.dirty.take() else { return };
        if !self.shadowed() {
            return; // already written straight through
        }
        // In a window, the shadow is the live surface and the glass is
        // the compositor's. The dirty range is still taken above, so it
        // does not grow without bound while nobody flushes.
        if WINDOWED.load(core::sync::atomic::Ordering::Acquire) {
            return;
        }
        follow(self);
        let row = self.info.stride * self.info.bytes_per_pixel;
        let a = from * row;
        let b = (to * row).min(self.fb.len()).min(self.shadow.len());
        if a >= b {
            return;
        }
        let src = &self.shadow[a..b];
        let dst = &mut self.fb[a..b];
        unsafe { blit(dst.as_mut_ptr(), src.as_ptr(), b - a) };
        self.draw_pointer(from, to);
    }

    /// The pointer, over the rows just sent.
    ///
    /// Drawn on the glass and nowhere else: the shadow never holds it, so
    /// a row sent again is the row without it, and moving the pointer is
    /// sending the rows it was on and drawing it where it is. Nothing
    /// reads the framebuffer back, so nothing can mistake the arrow for
    /// what a program drew.
    fn draw_pointer(&mut self, from: usize, to: usize) {
        let at = POINTER.load(core::sync::atomic::Ordering::Acquire);
        if at & POINTER_SHOWN == 0 {
            return;
        }
        let (px, py) = ((at & 0xFFFF) as usize, (at >> 16 & 0xFFFF) as usize);
        let bpp = self.info.bytes_per_pixel;
        let (black, white) = (self.encode_rgb(255, 0), self.encode_rgb(255, 0xFF_FFFF));
        for (row, line) in ARROW.iter().enumerate() {
            let y = py + row;
            if y < from || y >= to || y >= self.info.height {
                continue;
            }
            for (col, &c) in line.iter().enumerate() {
                let x = px + col;
                if c == b' ' || x >= self.info.width {
                    continue;
                }
                let off = (y * self.info.stride + x) * bpp;
                if off + bpp > self.fb.len() {
                    continue;
                }
                let px = if c == b'X' { black } else { white };
                self.fb[off..off + bpp].copy_from_slice(&px[..bpp]);
            }
        }
    }

    /// The rows the pointer covers at a place, to be sent again.
    fn touch_pointer(&mut self, at: u64) {
        if at & POINTER_SHOWN != 0 {
            let y = (at >> 16 & 0xFFFF) as usize;
            self.touch(y, y + ARROW.len());
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.info.width, self.info.height)
    }

    /// One pixel. `v` is an intensity the glyph rasteriser produced; the
    /// pixel format decides where the bytes go.
    /// One intensity in one colour, in this framebuffer's byte order.
    ///
    /// The glyph rasteriser gives coverage, not colour; the colour
    /// comes from whatever the last escape sequence said, and the two
    /// multiply. At full coverage this is the colour exactly, which
    /// is what makes a red prompt the red the program asked for.
    fn encode_rgb(&self, v: u8, rgb: u32) -> [u8; 4] {
        let ch = |shift: u32| {
            (((rgb >> shift) & 0xff) as u16 * v as u16 / 255) as u8
        };
        let (r, g, b) = (ch(16), ch(8), ch(0));
        match self.info.pixel_format {
            PixelFormat::Bgr => [b, g, r, 0],
            PixelFormat::Rgb => [r, g, b, 0],
            // The usual luminance weights, which is the only honest
            // reduction of a colour to one byte.
            PixelFormat::U8 => [((r as u32 * 54 + g as u32 * 183
                                  + b as u32 * 19) >> 8) as u8, 0, 0, 0],
            _ => [v, v, v, 0],
        }
    }

    fn encode(&self, v: u8) -> [u8; 4] {
        self.encode_rgb(v, self.fg)
    }

    /// What an escape sequence asked for, once its final 'm' arrives.
    fn apply_sgr(&mut self) {
        // A bare `ESC[m` is a reset, like `ESC[0m`.
        let n = self.nparams.max(1);
        for i in 0..n {
            match self.params[i] {
                0 => {
                    self.fg = DEFAULT_FG;
                    self.bg = None;
                    self.bright = false;
                }
                1 => self.bright = true,
                22 => self.bright = false,
                // The eight, which brighten when bold is on - which is
                // how terminals have always drawn bold colour.
                p @ 30..=37 => {
                    self.fg = PALETTE[(p as usize - 30)
                        + if self.bright { 8 } else { 0 }];
                }
                39 => self.fg = DEFAULT_FG,
                p @ 40..=47 => {
                    self.bg = Some(PALETTE[p as usize - 40]);
                }
                49 => self.bg = None,
                p @ 90..=97 => self.fg = PALETTE[p as usize - 90 + 8],
                p @ 100..=107 => {
                    self.bg = Some(PALETTE[p as usize - 100 + 8]);
                }
                _ => {}
            }
        }
    }

    /// Feeds one character to the escape parser. True when the
    /// character was part of a sequence and must not be drawn.
    fn escaped(&mut self, c: char) -> bool {
        match self.esc {
            Esc::No => {
                if c == '\x1b' {
                    self.esc = Esc::Open;
                    return true;
                }
                false
            }
            Esc::Open => {
                if c == '[' {
                    self.esc = Esc::Csi;
                    self.params = [0; 8];
                    self.nparams = 0;
                } else {
                    // Anything else is a sequence this console does
                    // not keep: swallowed rather than drawn, because
                    // a stray letter in the middle of output is worse
                    // than a missing effect.
                    self.esc = Esc::No;
                }
                true
            }
            Esc::Csi => {
                if let Some(d) = c.to_digit(10) {
                    let at = self.nparams.min(7);
                    self.nparams = at + 1;
                    self.params[at] =
                        self.params[at].saturating_mul(10)
                            + d as u16;
                } else if c == ';' {
                    self.nparams = (self.nparams + 1).min(8);
                } else {
                    if c == 'm' {
                        self.apply_sgr();
                    }
                    self.esc = Esc::No;
                }
                true
            }
        }
    }

    /// One pixel in a named colour, for a background cell - which is
    /// the only thing drawn at full strength in a colour that is not
    /// the pen's.
    fn pixel_rgb(&mut self, x: usize, y: usize, v: u8, rgb: u32) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let bpp = self.info.bytes_per_pixel;
        let off = (y * self.info.stride + x) * bpp;
        let limit = if self.shadowed() {
            self.base.len()
        } else {
            self.fb.len()
        };
        if off + bpp > limit {
            return;
        }
        let px = self.encode_rgb(v, rgb);
        if self.shadowed() {
            self.base[off..off + bpp].copy_from_slice(&px[..bpp]);
        } else {
            self.fb[off..off + bpp].copy_from_slice(&px[..bpp]);
        }
    }

    fn pixel(&mut self, x: usize, y: usize, v: u8) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let bpp = self.info.bytes_per_pixel;
        let off = (y * self.info.stride + x) * bpp;
        let limit = if self.shadowed() { self.base.len() } else { self.fb.len() };
        if off + bpp > limit {
            return;
        }
        let px = self.encode(v);
        if self.shadowed() {
            self.base[off..off + bpp].copy_from_slice(&px[..bpp]);
        } else {
            self.fb[off..off + bpp].copy_from_slice(&px[..bpp]);
        }
    }

    /// Blanks the line being written and returns to its start, so the
    /// same line can be redrawn. There is no cursor control here and no
    /// terminal underneath — we own the pixels, so a countdown that sits
    /// still is a rectangle fill and a reset of x.
    pub fn restart_line(&mut self) {
        self.remember_return();
        let h = HEIGHT.val();
        let row = self.info.stride * self.info.bytes_per_pixel;
        let from = self.y * row;
        let to = ((self.y + h).min(self.info.height)) * row;
        if self.shadowed() {
            if to <= self.base.len() && from < to {
                self.base[from..to].fill(0);
            }
        } else if to <= self.fb.len() && from < to {
            self.fb[from..to].fill(0);
        }
        self.touch(self.y, self.y + h);
        self.x = MARGIN;
    }

    fn newline(&mut self) {
        self.x = MARGIN;
        self.y += HEIGHT.val() + LINE_GAP;
        if self.y + HEIGHT.val() + MARGIN >= self.info.height {
            if pages() {
                // Clear and begin again at the top. Costs one redraw per
                // screenful where scrolling costs one per batch of
                // lines, and there is no arrangement of scrolling that
                // is smooth on a bus this slow.
                let surface: &mut [u8] =
                    if self.shadowed() { &mut self.base } else { self.fb };
                surface.fill(0);
                self.touch(0, self.info.height);
                self.y = MARGIN;
                return;
            }
            // Back up by exactly what was moved, which lands in the band
            // `scroll` just blanked however many lines that was.
            // Stepping back by one line instead only lands there when
            // the previous line happened to end flush with the bottom,
            // and otherwise writes on top of text that is still there —
            // two lines superimposed.
            let shift = self.scroll();
            self.y = self.y.saturating_sub(shift).max(MARGIN);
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
    fn scroll(&mut self) -> usize {
        let line = HEIGHT.val() + LINE_GAP;
        let row = self.info.stride * self.info.bytes_per_pixel;
        let mut lines = scroll_lines();
        let used = self.info.height * row;
        let surface: &mut [u8] = if self.shadowed() { &mut self.base } else { self.fb };
        // Fall back to fewer lines on a screen too short to hold them,
        // rather than blanking the whole thing.
        while lines > 1 && line * lines * row >= used {
            lines -= 1;
        }
        let shift = line * lines * row;
        if shift >= used || used > surface.len() {
            surface.fill(0);
            self.touch(0, self.info.height);
            return self.info.height;
        }
        // In cached memory once shadowed, so this is an ordinary memmove
        // rather than a trip across the video bus and back.
        surface.copy_within(shift..used, 0);
        surface[used - shift..used].fill(0);
        self.touch(0, self.info.height);
        line * lines
    }

    /// A solid rectangle, by rows rather than by pixels.
    ///
    /// Per-pixel would be three and a half million calls to clear a QHD
    /// screen, which is the difference between a frame and a pause.
    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, v: u8) {
        let bpp = self.info.bytes_per_pixel;
        let px = self.encode(v);
        let right = (x + w).min(self.info.width);
        let bottom = (y + h).min(self.info.height);
        if right <= x {
            return;
        }
        let shadowed = self.shadowed();
        for row in y..bottom {
            let off = (row * self.info.stride + x) * bpp;
            let len = (right - x) * bpp;
            let surface: &mut [u8] = if shadowed { &mut self.base } else { self.fb };
            if off + len > surface.len() {
                break;
            }
            for cell in surface[off..off + len].chunks_exact_mut(bpp) {
                cell.copy_from_slice(&px[..bpp]);
            }
        }
        self.touch(y, bottom);
    }

    /// Copies a rectangle of 32-bit colour onto the screen.
    ///
    /// The console above is deliberately one colour - amber on black,
    /// with `encode` turning an intensity into whatever the firmware's
    /// pixel order wants. A window is not: a program draws real colour
    /// and this is how it arrives.
    ///
    /// The source is four bytes a pixel in the order Windows uses -
    /// blue, green, red, then a byte that is ignored - because that is
    /// what a program's bitmap holds and converting on the program's
    /// side would mean every program converting. The destination order
    /// comes from the firmware and is not always the same, so each
    /// pixel is reordered on the way rather than copied.
    ///
    /// Clipped at both ends: a window partly off-screen draws the part
    /// that is on it, and a buffer shorter than the rectangle claims
    /// stops rather than reading past itself.
    pub fn blit_bgra(&mut self, x: usize, y: usize, w: usize, h: usize, src: &[u8]) {
        let bpp = self.info.bytes_per_pixel;
        let right = (x + w).min(self.info.width);
        let bottom = (y + h).min(self.info.height);
        if right <= x || bottom <= y || w == 0 {
            return;
        }
        let swap = matches!(self.info.pixel_format, PixelFormat::Rgb);
        let shadowed = self.shadowed();
        for row in y..bottom {
            let from = (row - y) * w * 4;
            let to = (row * self.info.stride + x) * bpp;
            let count = right - x;
            if from + count * 4 > src.len() {
                break;
            }
            let surface: &mut [u8] = if shadowed { &mut self.shadow } else { self.fb };
            if to + count * bpp > surface.len() {
                break;
            }
            for i in 0..count {
                let p = &src[from + i * 4..from + i * 4 + 4];
                let cell = &mut surface[to + i * bpp..to + i * bpp + bpp];
                // Grey for a one-byte screen, which is the only honest
                // reduction: the usual luminance weights, so a coloured
                // window is still recognisable rather than one channel
                // of it.
                if bpp == 1 {
                    let grey = (p[2] as u32 * 54 + p[1] as u32 * 183 + p[0] as u32 * 19) >> 8;
                    cell[0] = grey as u8;
                    continue;
                }
                if swap {
                    cell[0] = p[2];
                    cell[1] = p[1];
                    cell[2] = p[0];
                } else {
                    cell[0] = p[0];
                    cell[1] = p[1];
                    cell[2] = p[2];
                }
                if bpp > 3 {
                    cell[3] = 0;
                }
            }
        }
        self.touch(y, bottom);
        GENERATION.fetch_add(1, core::sync::atomic::Ordering::Release);
    }

    /// Lays a rectangle of 32-bit colour over what the screen holds
    /// there, each pixel by its own fourth byte: how solid it is, with
    /// its colours already multiplied by that, as Windows has the pixels
    /// of a window that is see-through in places. What was there is kept
    /// by what the alpha leaves and the pixel's colour added whole - and
    /// held at white, for a program that left a colour stronger than its
    /// alpha allows.
    ///
    /// For a window on the bare console that asked to be blended; every
    /// other window is copied by `blit_bgra` as before.
    pub fn blend_bgra(&mut self, x: usize, y: usize, w: usize, h: usize, src: &[u8]) {
        let bpp = self.info.bytes_per_pixel;
        let right = (x + w).min(self.info.width);
        let bottom = (y + h).min(self.info.height);
        if right <= x || bottom <= y || w == 0 || bpp < 3 || !self.shadowed() {
            // No copy of the screen to read what is under it from, or no
            // colour to blend: laid down whole.
            return self.blit_bgra(x, y, w, h, src);
        }
        let swap = matches!(self.info.pixel_format, PixelFormat::Rgb);
        for row in y..bottom {
            let from = (row - y) * w * 4;
            let to = (row * self.info.stride + x) * bpp;
            let count = right - x;
            if from + count * 4 > src.len() || to + count * bpp > self.shadow.len() {
                break;
            }
            for i in 0..count {
                let p = &src[from + i * 4..from + i * 4 + 4];
                let cell = &mut self.shadow[to + i * bpp..to + i * bpp + bpp];
                let keep = 255 - p[3] as u32;
                let over = |s: u8, d: u8| -> u8 {
                    let t = d as u32 * keep + 128;
                    (s as u32 + ((t + (t >> 8)) >> 8)).min(255) as u8
                };
                if swap {
                    cell[0] = over(p[2], cell[0]);
                    cell[1] = over(p[1], cell[1]);
                    cell[2] = over(p[0], cell[2]);
                } else {
                    cell[0] = over(p[0], cell[0]);
                    cell[1] = over(p[1], cell[1]);
                    cell[2] = over(p[2], cell[2]);
                }
            }
        }
        self.touch(y, bottom);
        GENERATION.fetch_add(1, core::sync::atomic::Ordering::Release);
    }

    /// Reads a rectangle back as 32-bit colour, for a check that wants
    /// to know what actually landed on the screen.
    ///
    /// Out of the shadow, never out of the framebuffer: reads from video
    /// memory are glacial, and the shadow is what was last sent. With no
    /// shadow there is nothing to read and this reports nothing rather
    /// than reading the bus.
    pub fn read_bgra(&self, x: usize, y: usize, w: usize, h: usize, into: &mut [u8]) -> bool {
        if !self.shadowed() {
            return false;
        }
        let bpp = self.info.bytes_per_pixel;
        if bpp < 3 || x + w > self.info.width || y + h > self.info.height {
            return false;
        }
        if into.len() < w * h * 4 {
            return false;
        }
        let swap = matches!(self.info.pixel_format, PixelFormat::Rgb);
        for row in 0..h {
            let from = ((y + row) * self.info.stride + x) * bpp;
            for i in 0..w {
                let cell = &self.shadow[from + i * bpp..from + i * bpp + 3];
                let at = (row * w + i) * 4;
                if swap {
                    into[at] = cell[2];
                    into[at + 1] = cell[1];
                    into[at + 2] = cell[0];
                } else {
                    into[at] = cell[0];
                    into[at + 1] = cell[1];
                    into[at + 2] = cell[2];
                }
                into[at + 3] = 0;
            }
        }
        true
    }

    /// Compares what the screen is really showing against the console
    /// layer, over one rectangle, by reading video memory back.
    ///
    /// The only thing in the kernel that ever reads the framebuffer, and
    /// it exists because not reading it hid the worst screen bug this
    /// project has had. Everything else - every window check, every
    /// pixel assertion - reads the shadow, which is a copy in RAM of
    /// what was *meant* to be sent. A console whose text never reached
    /// the shadow at all, and therefore never reached the screen,
    /// satisfied all of them: the layer it was compared against was the
    /// same stale layer being faithfully sent.
    ///
    /// Comparing against the shadow would not have caught it either, for
    /// the same reason. The invariant that actually holds is this one:
    /// with no window on screen, what the display shows is the console
    /// layer, byte for byte. Nothing else is a test of the path.
    ///
    /// Volatile reads, so the compiler cannot decide it already knows
    /// what is there - it does not, the framebuffer is written by code
    /// it cannot see. Byte at a time out of write-combining memory is
    /// slow enough that this is for one small rectangle, once.
    ///
    /// Returns how many bytes differ and how many of the console layer's
    /// bytes are not zero, the second because a comparison of two blank
    /// regions passes without testing anything.
    pub fn console_reached_screen(
        &self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) -> Option<(usize, usize)> {
        if !self.shadowed() {
            return None;
        }
        let bpp = self.info.bytes_per_pixel;
        let (mut differ, mut ink) = (0usize, 0usize);
        for row in y..(y + h).min(self.info.height) {
            let at = (row * self.info.stride + x) * bpp;
            let len = (x + w).min(self.info.width).saturating_sub(x) * bpp;
            if at + len > self.fb.len() || at + len > self.base.len() {
                return None;
            }
            for i in 0..len {
                let want = self.base[at + i];
                let got = unsafe { core::ptr::read_volatile(self.fb.as_ptr().add(at + i)) };
                if want != 0 {
                    ink += 1;
                }
                if want != got {
                    differ += 1;
                }
            }
        }
        Some((differ, ink))
    }

    /// A one-pixel outline, which is four fills.
    pub fn frame(&mut self, x: usize, y: usize, w: usize, h: usize, v: u8) {
        self.fill(x, y, w, 1, v);
        self.fill(x, y + h.saturating_sub(1), w, 1, v);
        self.fill(x, y, 1, h, v);
        self.fill(x + w.saturating_sub(1), y, 1, h, v);
    }

    /// Text at a position, at a given brightness, returning where it
    /// ended. Does not touch the background: a glyph is drawn as the
    /// pixels it covers and nothing else, so it lands on whatever is
    /// already there.
    pub fn text_at(&mut self, x: usize, y: usize, s: &str, v: u8) -> usize {
        let w = get_raster_width(WEIGHT, HEIGHT);
        let mut cx = x;
        for c in s.chars() {
            if cx + w > self.info.width {
                break;
            }
            let r = get_raster(c, WEIGHT, HEIGHT)
                .or_else(|| get_raster('?', WEIGHT, HEIGHT));
            if let Some(r) = r {
                for (dy, row) in r.raster().iter().enumerate() {
                    for (dx, &p) in row.iter().enumerate() {
                        if p > 0 {
                            let lit = (p as u16 * v as u16 / 255) as u8;
                            self.pixel(cx + dx, y + dy, lit);
                        }
                    }
                }
            }
            cx += w;
        }
        self.touch(y, y + HEIGHT.val());
        cx
    }

    /// How wide one character is, and how tall a line is.
    pub fn cell(&self) -> (usize, usize) {
        (get_raster_width(WEIGHT, HEIGHT), HEIGHT.val() + LINE_GAP)
    }

    /// Rub out the last glyph.
    ///
    /// There is no terminal underneath this, so backspace is not a
    /// character to send - it is a rectangle to blank and a cursor to
    /// move. The shell was sending the usual "\x08 \x08" dance to the
    /// serial port alone, which on a laptop with no serial port erased
    /// nothing: the line buffer shrank and the screen did not, so the
    /// text on screen stopped being the text being edited.
    /// The widest and tallest this surface can be made: the shape of
    /// the allocation behind it, which a resize may not exceed.
    fn capacity(&self) -> (usize, usize) {
        let bpp = self.info.bytes_per_pixel;
        let len = if self.shadowed() {
            self.base.len()
        } else {
            self.fb.len()
        };
        let row = self.info.stride * bpp;
        (self.info.stride, if row == 0 { 0 } else { len / row })
    }

    /// Gives this surface a new shape, for a window that changed size.
    ///
    /// Not a clear. The pixels stay where they are and only the
    /// logical area moves, so a resize costs no text: lines already
    /// drawn wider than the new width are clipped until they scroll
    /// off, and everything written afterwards wraps and scrolls to
    /// the new shape. Ground newly exposed by a growing window is
    /// blanked, because a smaller shape left whatever it liked there.
    ///
    /// This is what makes a pane a terminal rather than a porthole:
    /// a split window is a small console, not a view onto a big one.
    pub fn resize(&mut self, w: usize, h: usize) -> bool {
        let (max_w, max_h) = self.capacity();
        if max_w == 0 || max_h == 0 {
            return false;
        }
        let line = HEIGHT.val() + LINE_GAP;
        let w = w.clamp(MARGIN * 2 + 16, max_w);
        let h = h.clamp(MARGIN * 2 + line, max_h);
        let (old_w, old_h) = (self.info.width, self.info.height);
        if w == old_w && h == old_h {
            return false;
        }
        let _ = (old_w, old_h, line);
        self.info.width = w;
        self.info.height = h;
        // And lay the text out again at the new width. This is what a
        // terminal does and a framebuffer cannot: the lines are kept
        // unbroken, so where they break on screen is answered afresh
        // every time the window changes shape.
        self.redraw();
        true
    }

    /// How many characters fit across, and how many rows down.
    ///
    /// Both mirror exactly what the drawing path does - a glyph is
    /// drawn while `x + width < info.width`, a line while
    /// `y + height + margin < info.height` - so the wrap the model
    /// computes and the wrap the pixels take are the same wrap.
    fn cols(&self) -> usize {
        let cw = get_raster_width(WEIGHT, HEIGHT).max(1);
        if self.info.width > MARGIN + cw {
            (self.info.width - MARGIN - cw - 1) / cw + 1
        } else {
            1
        }
    }

    fn rows(&self) -> usize {
        let line = (HEIGHT.val() + LINE_GAP).max(1);
        let need = HEIGHT.val() + MARGIN;
        if self.info.height > MARGIN + need {
            (self.info.height - MARGIN - need - 1) / line + 1
        } else {
            1
        }
    }

    /// Says there is a heap now, so what is written can be kept.
    pub fn start_remembering(&mut self) {
        self.remembering = true;
    }

    /// Keeps one character, in the colours it was written in.
    fn remember(&mut self, ch: char) {
        if !self.remembering {
            return;
        }
        if self.text.lines.is_empty() {
            self.text.lines.push_back(alloc::vec::Vec::new());
        }
        let (fg, bg) = (self.fg, self.bg);
        if let Some(line) = self.text.lines.back_mut() {
            if line.len() < LINE_CAP {
                line.push(Cell { ch, fg, bg });
            }
        }
    }

    fn remember_newline(&mut self) {
        if !self.remembering {
            return;
        }
        self.text.lines.push_back(alloc::vec::Vec::new());
        while self.text.lines.len() > SCROLLBACK {
            self.text.lines.pop_front();
        }
    }

    /// A carriage return rewrites the line, so the model forgets it.
    fn remember_return(&mut self) {
        if let Some(line) = self.text.lines.back_mut() {
            line.clear();
        }
    }

    fn remember_backspace(&mut self) {
        if let Some(line) = self.text.lines.back_mut() {
            line.pop();
        }
    }

    /// One remembered character onto the glass, in its own colours.
    /// Returns how far to move along.
    fn draw_cell(&mut self, x: usize, y: usize, cell: Cell) -> usize {
        let w = get_raster_width(WEIGHT, HEIGHT);
        if let Some(bg) = cell.bg {
            for dy in 0..HEIGHT.val() {
                for dx in 0..w {
                    self.pixel_rgb(x + dx, y + dy, 255, bg);
                }
            }
        }
        // Anything the font does not cover becomes a block, so a
        // missing glyph is obvious rather than invisible.
        let r = match get_raster(cell.ch, WEIGHT, HEIGHT) {
            Some(r) => r,
            None => get_raster('\u{fffd}', WEIGHT, HEIGHT)
                .or_else(|| get_raster('?', WEIGHT, HEIGHT))
                .expect("font has no fallback glyph"),
        };
        let over = cell.bg.is_some();
        for (dy, row) in r.raster().iter().enumerate() {
            for (dx, &v) in row.iter().enumerate() {
                // Over a filled cell, only what the glyph covers is
                // painted - writing its zeros would punch black holes
                // in the background that was just laid down.
                if over && v == 0 {
                    continue;
                }
                self.pixel_rgb(x + dx, y + dy, v, cell.fg);
            }
        }
        w
    }

    /// Every visual row the text currently occupies, as
    /// (line, start, length) - the model wrapped to this width.
    fn visual_rows(&self) -> alloc::vec::Vec<(usize, usize, usize)> {
        let cols = self.cols();
        let mut out = alloc::vec::Vec::new();
        for (li, line) in self.text.lines.iter().enumerate() {
            if line.is_empty() {
                out.push((li, 0, 0));
                continue;
            }
            let mut at = 0usize;
            while at < line.len() {
                let n = cols.min(line.len() - at);
                out.push((li, at, n));
                at += n;
            }
        }
        out
    }

    /// Lays the remembered text out again for the shape and the
    /// scroll position the terminal has now.
    ///
    /// Everything is blanked first, the whole allocation rather than
    /// the logical area: a window that shrinks and grows again would
    /// otherwise show what the larger shape left outside the smaller
    /// one.
    pub fn redraw(&mut self) {
        if self.shadowed() {
            self.base.fill(0);
        } else {
            self.fb.fill(0);
        }
        let rows = self.rows();
        let line_h = HEIGHT.val() + LINE_GAP;
        let visual = self.visual_rows();
        let total = visual.len();
        let lift = self.text.lift.min(total.saturating_sub(1));
        let end = total - lift;
        let start = end.saturating_sub(rows);

        let mut y = MARGIN;
        let mut last_end_x = MARGIN;
        for &(li, at, n) in &visual[start..end] {
            let mut x = MARGIN;
            for k in 0..n {
                let Some(cell) = self.text.lines.get(li)
                    .and_then(|l| l.get(at + k)).copied() else { break };
                x += self.draw_cell(x, y, cell);
            }
            last_end_x = x;
            y += line_h;
        }
        // The cursor goes after the last row drawn, so what is typed
        // next continues the line rather than landing on top of it.
        self.y = if end > start {
            MARGIN + (end - start - 1) * line_h
        } else {
            MARGIN
        };
        self.x = if lift == 0 { last_end_x } else { MARGIN };
        self.touch(0, self.info.height);
    }

    /// How many rows the remembered text takes at this width.
    pub fn wrapped_rows(&self) -> usize {
        self.visual_rows().len()
    }

    /// Moves the view through the scrollback. Positive goes back into
    /// history, which is the direction a wheel turns away from the
    /// hand. False when it was already as far as it goes.
    pub fn scroll_view(&mut self, delta: i32) -> bool {
        let rows = self.rows();
        let total = self.visual_rows().len();
        let most = total.saturating_sub(rows);
        let want = (self.text.lift as i64 + delta as i64)
            .clamp(0, most as i64) as usize;
        if want == self.text.lift {
            return false;
        }
        self.text.lift = want;
        self.redraw();
        true
    }

    /// Where the next glyph will land, in pixels.
    pub fn cursor(&self) -> (usize, usize) {
        (self.x, self.y)
    }

    /// The pixel row just below the line being written: what a
    /// cropped view wants at its bottom edge.
    pub fn cursor_bottom(&self) -> usize {
        (self.y + HEIGHT.val() + MARGIN).min(self.info.height)
    }

    pub fn backspace(&mut self) {
        let w = get_raster_width(WEIGHT, HEIGHT);
        self.remember_backspace();
        if self.x < MARGIN + w {
            return;
        }
        self.x -= w;
        for dy in 0..HEIGHT.val() {
            for dx in 0..w {
                self.pixel(self.x + dx, self.y + dy, 0);
            }
        }
        self.touch(self.y, self.y + HEIGHT.val());
    }

    fn glyph(&mut self, c: char) {
        if self.escaped(c) {
            return;
        }
        // The model first, always: it is the terminal's memory, and
        // it has to be right whether or not these pixels are drawn.
        match c {
            '\n' => {
                self.remember_newline();
                if self.text.lift == 0 {
                    self.newline();
                }
                return;
            }
            '\r' => {
                self.remember_return();
                self.x = MARGIN;
                return;
            }
            _ => {}
        }
        self.remember(c);
        // While the view is lifted into history, output is recorded
        // and not drawn: painting it would scribble over the page
        // being read. Coming back to the bottom redraws from the
        // model, so nothing is lost by waiting.
        if self.text.lift != 0 {
            return;
        }
        let w = get_raster_width(WEIGHT, HEIGHT);
        if self.x + w >= self.info.width {
            self.newline();
        }
        let cell = Cell { ch: c, fg: self.fg, bg: self.bg };
        let (x, y) = (self.x, self.y);
        let moved = self.draw_cell(x, y, cell);
        self.touch(self.y, self.y + HEIGHT.val());
        self.x += moved;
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

/// Where the pointer is drawn on the bare console's glass: x in the low
/// sixteen bits, y in the next, and `POINTER_SHOWN` when there is one to
/// draw. The desktop draws its own, on the card.
static POINTER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
const POINTER_SHOWN: u64 = 1 << 32;

/// The arrow: `X` its black edge, `.` its white inside. The tip is the
/// top-left pixel, which is the point the pointer is at.
const ARROW: [&[u8; 12]; 19] = [
    b"X           ",
    b"XX          ",
    b"X.X         ",
    b"X..X        ",
    b"X...X       ",
    b"X....X      ",
    b"X.....X     ",
    b"X......X    ",
    b"X.......X   ",
    b"X........X  ",
    b"X.........X ",
    b"X......XXXXX",
    b"X...X..X    ",
    b"X..XX..X    ",
    b"X.X  X..X   ",
    b"XX   X..X   ",
    b"X     X..X  ",
    b"      X..X  ",
    b"       XX   ",
];

/// Puts the pointer somewhere on the bare console's glass, or takes it
/// off. The rows it was on are sent again without it, and it is drawn
/// where it is now.
pub fn pointer(x: i32, y: i32, shown: bool) {
    let _np = crate::thread::NoPreempt::new();
    let mut guard = SCREEN.lock();
    let Some(s) = guard.as_mut() else { return };
    let now = if shown {
        POINTER_SHOWN | (y.clamp(0, 0xFFFF) as u64) << 16 | x.clamp(0, 0xFFFF) as u64
    } else {
        0
    };
    let was = POINTER.swap(now, core::sync::atomic::Ordering::AcqRel);
    if was == now {
        return;
    }
    s.touch_pointer(was);
    s.touch_pointer(now);
    s.flush();
}

/// Whether the console lives in a window now.
///
/// While the resident compositor presents the desktop, the console must
/// not write the framebuffer itself: the glass belongs to the GPU, and
/// a direct flush would race the presents - one frame of stray text,
/// 165 times a second. The shadow stays the console's live surface and
/// the compositor samples it from there. Cleared on panic and at
/// shutdown so text is never lost with the compositor.
static WINDOWED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Counts upward every time the console's picture changes - a compose,
/// a window blit - so the compositor can tell a quiet console from one
/// it owes a frame, and sleep instead of redrawing what nobody touched.
pub static GENERATION: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Puts the console into, or takes it out of, its window.
///
/// Turning it off repaints the whole shadow onto the glass, because
/// whatever the compositor last presented is still there and none of it
/// is the console's doing.
pub fn windowed(on: bool) {
    use core::sync::atomic::Ordering;
    WINDOWED.store(on, Ordering::Release);
    if !on {
        console(|s| {
            follow(s);
            // The console had been reshaped to fit a pane; off the
            // desktop it owns the glass again.
            let (w, h) = s.capacity();
            s.resize(w, h);
            s.touch_all(h);
        });
    }
}

/// Whether the console is in a window of the desktop's.
pub fn is_windowed() -> bool {
    WINDOWED.load(core::sync::atomic::Ordering::Acquire)
}

/// The panic path's half of `windowed(false)`: clear the flag and
/// nothing else. The panic handler has just broken the screen lock, so
/// taking it again here is safe but repainting is not worth the risk -
/// the panic's own print will flush the rows it writes.
pub fn abandon_window() {
    WINDOWED.store(false, core::sync::atomic::Ordering::Release);
}

/// All of the glass, empty, for the last page (`ending.rs`). How many
/// characters and rows of them it has.
pub fn whole() -> (usize, usize) {
    let mut fits = (0, 0);
    console(|s| {
        let (w, h) = s.capacity();
        s.resize(w, h);
        s.clear();
        fits = (s.cols(), s.rows());
    });
    fits
}

/// The rounded-corner atlas: two 12x12 cells side by side in a
/// 24x12 BGRA image, each an antialiased quarter disc whose arc
/// faces up-left and whose centre sits at the cell's bottom-right.
/// Cell 0 wears the focused title colour, cell 1 the unfocused.
///
/// Geometry, not a shader: the compositor draws one of these over
/// each top corner of a pane, mirroring in u to get the right-hand
/// side, and the pixels the arc does not cover stay transparent - so
/// the wallpaper shows through where the square corner used to be.
/// The alpha is premultiplied by the chrome's own translucency, so a
/// corner is exactly as see-through as the bar it finishes.
pub fn corner_pixels(cells: [[f32; 3]; 2], alpha: f32)
    -> alloc::vec::Vec<u8>
{
    const R: usize = 12;
    let mut out = alloc::vec![0u8; R * 2 * R * 4];
    for (c, colour) in cells.iter().enumerate() {
        for py in 0..R {
            for px in 0..R {
                // Distance from the cell's bottom-right corner, which
                // is where the disc's centre lives.
                let dx = R as f32 - (px as f32 + 0.5);
                let dy = R as f32 - (py as f32 + 0.5);
                let sq = dx * dx + dy * dy;
                // No floating-point library in this kernel; three
                // rounds of Newton from a sane seed settle a
                // twelve-pixel arc well past the eye's interest.
                let mut d = (sq / 2.0).max(1.0);
                d = 0.5 * (d + sq / d);
                d = 0.5 * (d + sq / d);
                d = 0.5 * (d + sq / d);
                d = 0.5 * (d + sq / d);
                // One pixel of feathering at the arc: coverage, not a
                // hard edge, because a jagged corner is worse than a
                // square one.
                let cover = (R as f32 - d + 0.5).clamp(0.0, 1.0);
                let a = cover * alpha;
                let at = (py * R * 2 + c * R + px) * 4;
                out[at] = (colour[2] * 255.0) as u8;
                out[at + 1] = (colour[1] * 255.0) as u8;
                out[at + 2] = (colour[0] * 255.0) as u8;
                out[at + 3] = (a * 255.0) as u8;
            }
        }
    }
    out
}

/// A title label, rendered: 512x20 RGBA, white glyphs on
/// transparency, for the compositor to blend into a pane's title
/// bar. Smaller type than the console's so a 24-pixel bar wears it
/// comfortably.
pub fn label_pixels(text: &str) -> alloc::vec::Vec<u8> {
    use noto_sans_mono_bitmap::{get_raster as raster,
                                get_raster_width as raster_width,
                                FontWeight, RasterHeight};
    const W: usize = 512;
    const H: usize = 20;
    let mut out = alloc::vec![0u8; W * H * 4];
    let cw = raster_width(FontWeight::Regular, RasterHeight::Size16);
    let mut x = 0usize;
    for c in text.chars() {
        if x + cw > W {
            break;
        }
        let Some(r) = raster(c, FontWeight::Regular,
                             RasterHeight::Size16)
            .or_else(|| raster('?', FontWeight::Regular,
                               RasterHeight::Size16))
        else {
            x += cw;
            continue;
        };
        for (dy, row) in r.raster().iter().enumerate() {
            let y = dy + 2;
            if y >= H {
                break;
            }
            for (dx, &v) in row.iter().enumerate() {
                let at = (y * W + x + dx) * 4;
                out[at] = 255;
                out[at + 1] = 255;
                out[at + 2] = 255;
                out[at + 3] = v;
            }
        }
        x += cw;
    }
    out
}

/// How many visual rows the console's text occupies at its current
/// width - the number that changes when a window is reshaped, and
/// the one a check can hold the rewrap to.
pub fn wrapped_rows() -> Option<usize> {
    let _np = crate::thread::NoPreempt::new();
    SCREEN.lock().as_ref().map(|s| s.wrapped_rows())
}

/// Moves the console's view through its scrollback.
pub fn scroll_console(delta: i32) -> bool {
    let mut moved = false;
    console(|s| {
        moved = s.scroll_view(delta);
    });
    moved
}

/// Where the console's next glyph will land.
pub fn cursor_at() -> Option<(usize, usize)> {
    let _np = crate::thread::NoPreempt::new();
    SCREEN.lock().as_ref().map(|s| s.cursor())
}

/// Reshapes the console to a pane's size. False when it already had
/// that shape, so a caller can tell a real change from a repeat.
pub fn resize_console(w: usize, h: usize) -> bool {
    // Through `console`, not the lock alone: a redraw lands in the
    // console's own layer, and only a compose carries it to the
    // shadow - which is what the screen shows and what the GPU
    // samples. Reshaping without that changed nothing anybody could
    // see, which is exactly what the check caught.
    let mut moved = false;
    console(|s| {
        moved = s.resize(w, h);
    });
    moved
}

/// Where the text currently ends, in pixels from the surface's top -
/// the row a view should keep in frame. For the compositor's crop:
/// None when the lock is busy, and the caller uses its last answer.
pub fn view_bottom() -> Option<usize> {
    // Not preemptible while it is held, like every other holder of this
    // lock: the compositor asks this every frame, and a compositor
    // switched out mid-question kept the lock from every present on
    // every other core until its own core came back to it.
    let _np = crate::thread::NoPreempt::new();
    let held = SCREEN.try_lock()?;
    held.as_ref().map(|s| s.cursor_bottom())
}

/// The console's framebuffer description, for a session canvas that
/// wants the same pixel format without constructing the bootloader's
/// non-exhaustive struct from scratch.
pub fn console_info() -> Option<FrameBufferInfo> {
    let _np = crate::thread::NoPreempt::new();
    SCREEN.lock().as_ref().map(|s| s.info)
}

/// The console's live pixels, for whoever maps them into a GPU address
/// space. Takes the screen lock briefly; never call it while printing.
pub fn console_surface() -> Option<(usize, u32, u32, u32)> {
    let _np = crate::thread::NoPreempt::new();
    SCREEN.lock().as_ref()?.surface()
}

/// Where the firmware put the screen, and how big it is. Kept so that
/// something can later ask which adapter owns that memory.
static AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static LEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The panel's mode as the firmware set it, packed width << 32 | height:
/// what the glass shows, whatever size the console is later made. Zero
/// before there is a screen.
static PANEL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The panel's refresh rate in millihertz, measured by the desktop from
/// the head's own vertical blank (commands.rs, when the desktop comes up).
/// Zero until something has measured it: the firmware's framebuffer
/// carries no timing, and a rate nobody measured is not reported.
pub static REFRESH_MHZ: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The panel's width and height in pixels, and its refresh rate in
/// millihertz (zero when not measured). For programs asking what the
/// display is: the mode the panel runs in, not the console's pane.
pub fn panel() -> (usize, usize, u32) {
    use core::sync::atomic::Ordering;
    let p = PANEL.load(Ordering::Acquire);
    ((p >> 32) as usize, (p & 0xFFFF_FFFF) as usize, REFRESH_MHZ.load(Ordering::Acquire))
}

pub fn init(buf: &'static mut [u8], info: FrameBufferInfo) {
    AT.store(buf.as_ptr() as u64, core::sync::atomic::Ordering::Release);
    LEN.store(buf.len() as u64, core::sync::atomic::Ordering::Release);
    PANEL.store((info.width as u64) << 32 | info.height as u64,
                core::sync::atomic::Ordering::Release);
    *SCREEN.lock() = Some(Screen::new(buf, info));
}

/// The panel shows another piece of memory from now on, as long and laid
/// out the same: whatever is drawn straight to the glass goes there, a
/// panic's words above all.
///
/// # Safety
/// `at` is mapped for writing, for as long as the screen's memory is now,
/// and nobody else's.
pub unsafe fn move_to(at: u64) {
    let _np = crate::thread::NoPreempt::new();
    if let Some(s) = SCREEN.lock().as_mut() {
        NEXT.store(at, core::sync::atomic::Ordering::Release);
        follow(s);
    }
}

/// Where the glass will be when something is next drawn straight to it: a
/// desktop that flips says so with every frame, and only `windowed(false)`
/// and a panic have to know. 0: where it was.
static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// `move_to`, when it is next needed.
///
/// # Safety
/// As `move_to`.
pub unsafe fn will_be_at(at: u64) {
    NEXT.store(at, core::sync::atomic::Ordering::Release);
}

fn follow(s: &mut Screen) {
    let at = NEXT.swap(0, core::sync::atomic::Ordering::AcqRel);
    if at != 0 {
        s.fb = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, s.fb.len()) };
        AT.store(at, core::sync::atomic::Ordering::Release);
    }
}

/// The framebuffer's address in this kernel's space, and its length.
pub fn where_it_is() -> (u64, u64) {
    (
        AT.load(core::sync::atomic::Ordering::Acquire),
        LEN.load(core::sync::atomic::Ordering::Acquire),
    )
}

/// Takes the screen lock back from whoever holds it.
///
/// For the fault and panic paths only. The machine this is really for
/// has no serial port, so the screen is the whole debugger - and a
/// fault that happens while something else holds this lock would
/// otherwise print nothing at all, anywhere. We are about to halt; the
/// thread we are stealing from is not going to run again and does not
/// need its invariants. A half-drawn glyph beats silence.
///
/// # Safety
/// Call this only on a path that ends in `halt`.
pub unsafe fn break_lock() {
    unsafe { SCREEN.force_unlock() };
    // The words go where the panel looks.
    if let Some(s) = SCREEN.try_lock().as_mut().and_then(|s| s.as_mut()) {
        follow(s);
    }
}

/// Once there is a heap, stop touching video memory for anything but
/// the final copy out.
pub fn enable_shadow() {
    let _np = crate::thread::NoPreempt::new();
    if let Some(s) = SCREEN.lock().as_mut() {
        s.enable_shadow();
    }
}

/// Changes the console layer and puts the result on the screen.
///
/// The compositing order lives here and in no other place: the console
/// writes its own layer, that layer goes into the picture over the rows
/// it just changed, every visible window is drawn over the top, and only
/// then is anything sent across the video bus.
///
/// It is one function because it was four callers that each did part of
/// it, and the most important of them - printing, which is to say all of
/// the kernel's output - did the steps in the wrong order. It flushed
/// before composing, and `flush` *takes* the dirty range, so the compose
/// that followed found nothing to do and copied nothing. Every line of
/// text reached the console layer and stopped there: the shadow still
/// held what the framebuffer held at the moment the heap came up, and
/// that is what stayed on the screen for the rest of the boot.
///
/// Nothing in an emulator could catch it. The checks read the picture
/// back out of memory rather than off the screen, which is the only
/// thing they can do, and a headless QEMU has no screen to read. A real
/// display was the entire test suite for this, which is worth
/// remembering the next time something is "verified".
pub fn console(f: impl FnOnce(&mut Screen)) {
    let _np = crate::thread::NoPreempt::new();
    {
        let mut guard = SCREEN.lock();
        let Some(s) = guard.as_mut() else { return };
        f(s);
        s.compose();
    }
    // Windows over the top, with the lock free: painting one takes the
    // screen lock itself. Costs nothing when there are none, which is
    // almost always.
    crate::window::redraw_all();
    flush();
}

/// Draws over the top of the console, for a window.
///
/// The other layer, and deliberately not the same word: a window's
/// pixels go straight into the picture and must *not* be composed over,
/// because composing is what puts the console back. Doing it here would
/// erase the window that was just drawn.
///
/// Draws without sending, so a caller painting several windows pays for
/// one trip across the bus rather than one per window.
pub fn overlay(f: impl FnOnce(&mut Screen)) {
    let _np = crate::thread::NoPreempt::new();
    if let Some(s) = SCREEN.lock().as_mut() {
        f(s);
    }
}

/// The screen's measurements, for anybody laying text out on it: width
/// and height in pixels, then how wide one character is and how tall one
/// line is. Zeros when there is no screen.
pub fn geometry() -> (usize, usize, usize, usize) {
    let _np = crate::thread::NoPreempt::new();
    match SCREEN.lock().as_ref() {
        Some(s) => {
            let (cw, lh) = s.cell();
            let (w, h) = s.size();
            (w, h, cw, lh)
        }
        None => (0, 0, 0, 0),
    }
}

/// Replaces the whole console layer with these lines and a status at the
/// bottom.
///
/// For the pager, which shows text that is not being printed - printing
/// the transcript would append it to the transcript. The console's own
/// cursor is left where the text ends so that leaving the pager starts
/// from a sensible place.
pub fn paint_page(lines: &[&str], status: &str, margin: usize, line_height: usize) {
    console(|s| {
        s.clear();
        let mut y = margin;
        for line in lines {
            s.text_at(margin, y, line, 0xFF);
            y += line_height;
        }
        // The status goes on the last line, dimmer, so it reads as
        // furniture rather than as part of what is being looked at.
        let bottom = s.height().saturating_sub(line_height);
        s.text_at(margin, bottom, status, 0x80);
        s.touch_all(s.height());
    });
}

/// Clears the console and puts the cursor back at the top.
///
/// What leaving the pager does. Not a restore - what the console layer
/// held has gone, because that layer is the only copy of it.
pub fn reset_console() {
    console(|s| s.clear());
}

/// Sends the rows that changed, and nothing else.
pub fn flush() {
    let _np = crate::thread::NoPreempt::new();
    if let Some(s) = SCREEN.lock().as_mut() {
        s.flush();
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    // Composed and sent once per call rather than once per glyph: a line
    // of text is one trip across the bus instead of twenty thousand.
    console(|s| {
        s.write_fmt(args).ok();
    });
}

/// The screen's size, for a layout that has to fit in it.
/// Reads a rectangle of the screen back as 32-bit colour, for a check
/// that wants to know what actually landed rather than what was asked
/// for. False if this screen cannot answer.
pub fn read(x: usize, y: usize, w: usize, h: usize, into: &mut [u8]) -> bool {
    let _np = crate::thread::NoPreempt::new();
    let mut guard = SCREEN.lock();
    match guard.as_mut() {
        Some(s) => s.read_bgra(x, y, w, h, into),
        None => false,
    }
}

/// Reads the screen back and compares it to the console layer. See
/// `Screen::console_reached_screen`.
pub fn console_reached_screen(x: usize, y: usize, w: usize, h: usize) -> Option<(usize, usize)> {
    let _np = crate::thread::NoPreempt::new();
    let guard = SCREEN.lock();
    guard.as_ref()?.console_reached_screen(x, y, w, h)
}

/// Where the console's cursor is, in pixels.
/// One character's shape, as one intensity byte per pixel.
///
/// The font is the kernel's - it has to be, because the console needs
/// glyphs before there is a userland at all - so a library that wants to
/// draw text asks for them rather than carrying a second copy. An
/// intensity rather than a bit per pixel because this font is
/// antialiased: text drawn from a one-bit version of it looks like a
/// different font, and worse.
///
/// Returns the width and height written, or nothing if the buffer is too
/// small. A character the font does not have comes back as `?`, which is
/// what the console does with one.
pub fn glyph(c: char, into: &mut [u8]) -> Option<(usize, usize)> {
    let w = get_raster_width(WEIGHT, HEIGHT);
    let h = HEIGHT.val();
    if into.len() < w * h {
        return None;
    }
    into[..w * h].fill(0);
    let r = get_raster(c, WEIGHT, HEIGHT).or_else(|| get_raster('?', WEIGHT, HEIGHT))?;
    for (dy, row) in r.raster().iter().enumerate() {
        for (dx, &p) in row.iter().enumerate() {
            if dy < h && dx < w {
                into[dy * w + dx] = p;
            }
        }
    }
    Some((w, h))
}

/// How wide one character is and how tall a line is, for a caller
/// outside this module that is laying text out.
pub fn glyph_size() -> (usize, usize) {
    (get_raster_width(WEIGHT, HEIGHT), HEIGHT.val() + LINE_GAP)
}

pub fn cursor() -> (usize, usize) {
    let _np = crate::thread::NoPreempt::new();
    let guard = SCREEN.lock();
    match guard.as_ref() {
        Some(s) => s.cell(),
        None => (0, 0),
    }
}

pub fn dimensions() -> (usize, usize) {
    let _np = crate::thread::NoPreempt::new();
    SCREEN.lock().as_ref().map(|s| s.size()).unwrap_or((0, 0))
}

/// Rubs out the last character on screen, and sends the terminal dance
/// down the serial port so both ends agree.
pub fn backspace() {
    console(|s| s.backspace());
    crate::serial::_print(format_args!("\x08 \x08"));
}

/// Redraws the current line in place. Serial gets a carriage return,
/// which is the same idea in a terminal.
pub fn overwrite(args: fmt::Arguments) {
    console(|s| {
        s.restart_line();
        s.write_fmt(args).ok();
    });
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

/// Copies into video memory with non-temporal stores.
///
/// What this replaces, and why it was slow: eight bytes at a time
/// through `write_volatile`. The volatile part is the problem - it tells
/// the compiler the store is observable and must happen exactly as
/// written, which forbids widening it, reordering it, or turning the
/// loop into anything resembling a `memcpy`. Fourteen megabytes at eight
/// bytes a store is one and three quarter million stores, each with loop
/// overhead around it, and on this laptop that measured 43 ms after the
/// page attribute was fixed and 337 ms before it.
///
/// `movnti` is what the instruction set provides for this exact case: it
/// writes straight to memory without reading the cache line first and
/// without keeping it afterwards. Both halves are right here. Nothing
/// ever reads the framebuffer back, so keeping it cached displaces
/// something useful; and reading a line before overwriting all of it is
/// pure waste.
///
/// `movnti` rather than `movntdq`, which would move sixteen bytes at a
/// time, because this target compiles with SSE disabled and soft-float
/// on - a kernel that used vector registers without arranging to save
/// them would corrupt whatever ring 3 had in them. The intrinsic for the
/// wider store does not merely fail to compile here, it crashes the
/// compiler. `movnti` takes an ordinary register and needs none of that.
///
/// Eight of them cover a cache line, which is the unit the write-
/// combining buffer flushes in, so a full line leaves as one burst
/// rather than as fragments.
///
/// The `sfence` at the end is required and easy to omit. Non-temporal
/// stores are weakly ordered against everything else, so without it
/// there is no point at which the writes are known to have landed -
/// which matters because the next thing to happen is usually something
/// drawing over what was just sent.
///
/// # Safety
/// `dst` and `src` must be valid for `len` bytes and must not overlap.
unsafe fn blit(dst: *mut u8, src: *const u8, len: usize) {
    unsafe {
        let mut i = 0usize;

        // Eight-byte aligned, which is what `movnti` wants. The
        // framebuffer starts on a page and rows are a multiple of the
        // pixel size, so this is normally empty.
        while i < len && (dst.add(i) as usize) & 7 != 0 {
            dst.add(i).write_volatile(src.add(i).read());
            i += 1;
        }

        // A cache line at a time.
        while i + 64 <= len {
            let s = src.add(i) as *const u64;
            let d = dst.add(i) as *mut u64;
            for k in 0..8 {
                core::arch::asm!(
                    "movnti [{d}], {v}",
                    d = in(reg) d.add(k),
                    v = in(reg) s.add(k).read_unaligned(),
                    options(nostack, preserves_flags),
                );
            }
            i += 64;
        }
        while i + 8 <= len {
            core::arch::asm!(
                "movnti [{d}], {v}",
                d = in(reg) dst.add(i) as *mut u64,
                v = in(reg) (src.add(i) as *const u64).read_unaligned(),
                options(nostack, preserves_flags),
            );
            i += 8;
        }
        while i < len {
            dst.add(i).write_volatile(src.add(i).read());
            i += 1;
        }

        core::arch::asm!("sfence", options(nostack, preserves_flags));
    }
}

/// Redraws the whole screen, and nothing else.
///
/// For measuring what a full-screen copy costs, which is what every
/// scroll pays. Marking the whole surface dirty and flushing it is
/// exactly the work a scroll does, minus the move.
/// Puts the console layer into the shadow over the rows it has changed.
pub fn compose() {
    let _np = crate::thread::NoPreempt::new();
    let mut guard = SCREEN.lock();
    if let Some(s) = guard.as_mut() {
        s.compose();
    }
}

/// Puts one rectangle of the console layer back, for a window that has
/// gone.
pub fn compose_rect(x: usize, y: usize, w: usize, h: usize) {
    let _np = crate::thread::NoPreempt::new();
    let mut guard = SCREEN.lock();
    if let Some(s) = guard.as_mut() {
        s.compose_rect(x, y, w, h);
    }
}

pub fn flush_all() {
    overlay(|s| {
        let h = s.height();
        s.touch_all(h);
    });
    flush();
}
