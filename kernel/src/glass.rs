//! Watching the glass: the memory the panel shows, looked at by the
//! compositor on every pass.
//!
//! Sean saw the whole screen go black for up to a second a little after the
//! desktop came up, with only a terminal's text left on it (2026-12-28). No
//! program had asked for a window that size, and the compositor draws the
//! whole screen once a second, which is what would put it right again - so
//! something writes over the glass, and nothing in the log says what. This
//! says when, whether the desktop had drawn a frame in between, and keeps a
//! small picture. If the screen goes black and this says nothing, the memory
//! was right and the display was not.

use alloc::string::String;
use alloc::vec::Vec;

/// Places near the edges, where the wallpaper is and a pane seldom.
const POINTS: usize = 12;
/// Pictures kept in one boot: an eighth of the screen each way.
const PICTURES: usize = 4;
const SCALE: usize = 8;

static WAITING: crate::lock::Mutex<Vec<(String, Vec<u8>)>> = crate::lock::Mutex::new(Vec::new());

/// Whether most of what was lit is dark: `before` and `now` have a bit for
/// every place that is not black.
pub fn gone(before: u32, now: u32) -> bool {
    before.count_ones() >= 4 && (before & !now).count_ones() * 2 >= before.count_ones()
}

#[derive(Default)]
pub struct Watch {
    lit: u32,
    /// The desktop's frames at the last look.
    frames: u64,
    /// Since when it is dark.
    dark: Option<u64>,
    taken: usize,
}

impl Watch {
    /// One look, a dozen words through BAR1.
    pub fn look(&mut self, w: usize, h: usize, pitch: usize, frames: u64) {
        if !crate::gpu::picture_ready() {
            return;
        }
        let (at, len) = crate::screen::where_it_is();
        if w < 64 || h < 64 || pitch < w * 4 || (pitch * h) as u64 > len {
            return;
        }
        let read = |x: usize, y: usize| unsafe {
            core::ptr::read_volatile((at as usize + y * pitch + x * 4) as *const u32) & 0xff_ffff
        };
        let mut now = 0u32;
        for i in 0..POINTS {
            let x = if i % 2 == 0 { 24 } else { w - 24 };
            let y = h * (i / 2 + 1) / (POINTS / 2 + 1);
            now |= ((read(x, y) != 0) as u32) << i;
        }
        let drew = frames.wrapping_sub(self.frames);
        self.frames = frames;
        match self.dark {
            None if gone(self.lit, now) => {
                crate::log_println!("  desktop: THE GLASS WENT BLACK, {} ms after power on: places lit {:#05x}, now {:#05x}; \
                    the desktop drew {} frame(s) since the last look", crate::time::ms_since(0), self.lit, now, drew);
                self.dark = Some(crate::time::cycles());
                self.keep(w, h, read);
            }
            None => self.lit = now,
            Some(since) => {
                let ms = crate::time::ms_since(since);
                if !gone(self.lit, now) {
                    crate::log_println!("  desktop: the glass is lit again after {} ms", ms);
                } else if ms > 5000 {
                    crate::log_println!("  desktop: the glass is still black after {} ms; taken for what it shows", ms);
                } else {
                    return;
                }
                self.dark = None;
                self.lit = now;
            }
        }
    }

    fn keep(&mut self, w: usize, h: usize, read: impl Fn(usize, usize) -> u32) {
        if self.taken >= PICTURES {
            return;
        }
        let (sw, sh) = (w / SCALE, h / SCALE);
        let mut file = Vec::new();
        if file.try_reserve_exact(54 + sw * sh * 4).is_err() {
            return;
        }
        file.extend_from_slice(&crate::shots::header(sw, sh));
        for y in 0..sh {
            for x in 0..sw {
                file.extend_from_slice(&(read(x * SCALE, y * SCALE) | 0xff00_0000).to_le_bytes());
            }
        }
        if let Some(mut waiting) = WAITING.try_lock() {
            waiting.push((alloc::format!("SHOT-GLASS-{}.BMP", self.taken), file));
            self.taken += 1;
        }
    }
}

/// Writes a picture that waits, from a thread that may wait for the disk.
pub fn save_pending() {
    let Some((name, file)) = WAITING.try_lock().and_then(|mut w| w.pop()) else { return };
    match crate::vfs::write(&name, &file) {
        Some(vol) => crate::log_println!("  picture of the glass: {} on {}", name, vol),
        None => crate::log_println!("  picture of the glass: {} could not be written", name),
    }
}

/// The boot's check of `gone`.
pub fn tells() -> bool {
    gone(0xfff, 0) && gone(0xfff, 0x03f) && !gone(0xfff, 0x07f) && !gone(0xfff, 0xfff)
        // A screen that was dark already is not one that went dark.
        && !gone(0, 0) && !gone(0x7, 0)
        // Lighter is not darker.
        && !gone(0x0ff, 0xfff)
}
