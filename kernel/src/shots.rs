//! Pictures of what programs present, kept as files on the stick.
//!
//! The log samples three pixels of a few presents (gpu.rs,
//! `say_the_picture`), which says whether a frame is empty and not what
//! is wrong with one that is not. M&M's main window came up wrong while
//! its message drew right (2026-12-25), and three pixels cannot say how.
//! So a whole frame is copied at chosen presents - the first, the
//! thirtieth, the three-hundredth, then one every thirty seconds - and
//! written as `SHOT-P<process>-<surface>-<present>.BMP`, which
//! `tools/collect.py` files beside the boot log.
//!
//! Each process has its own budget and its own names. The first version
//! had one budget for the boot and names by surface alone: the test
//! programs that run before M&M - each drawing surface 0 - spent all
//! twenty-four and wrote over each other's files, and M&M got none.
//!
//! The copy is made in the present, from memory the kernel already has
//! mapped, because the image is only the program's until the next
//! acquire. The file is written later, from the shell's watch loop
//! (`save_pending`), so a present never waits for the stick.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// A frame waiting to be written: its name and the whole file - header,
/// then rows top first, four bytes a pixel in the surface's own order
/// (blue, green, red, alpha: BMP's own).
///
/// One buffer, made in the capture with an allocation that may fail. The
/// first version copied the pixels in the capture and the header and the
/// pixels again into a second buffer when writing: at 2560x1440 that is
/// two fourteen-megabyte allocations, and the second - an ordinary one,
/// which may not fail - did not fit in the kernel's heap. The kernel
/// panicked on M&M's first full-size frame (2026-12-25).
struct Shot {
    name: String,
    width: usize,
    height: usize,
    file: Vec<u8>,
}

/// One frame at a time: a frame due while another waits is skipped, not
/// queued, so a burst cannot take memory the program needs.
static PENDING: crate::lock::Mutex<Option<Shot>> = crate::lock::Mutex::new(None);

/// Frames kept for the process now presenting, and the most one process
/// may have: at 2560x1440 each is fourteen megabytes on the stick. A
/// present from another process starts a new count (`OWNER`).
static KEPT: AtomicUsize = AtomicUsize::new(0);
static OWNER: AtomicU64 = AtomicU64::new(u64::MAX);
const MOST: usize = 24;

/// When the last timed frame was taken, per surface.
static LAST: [AtomicU64; crate::window::SURFACES] =
    [const { AtomicU64::new(0) }; crate::window::SURFACES];
const EVERY_MS: u64 = 30_000;

/// Whether present `n` of surface `k`, by process `owner`, is one to
/// keep.
pub fn due(owner: u64, k: usize, n: u64) -> bool {
    if OWNER.swap(owner, Ordering::Relaxed) != owner {
        KEPT.store(0, Ordering::Relaxed);
        if let Some(l) = LAST.get(k) {
            l.store(0, Ordering::Relaxed);
        }
    }
    if KEPT.load(Ordering::Relaxed) >= MOST || k >= LAST.len() {
        return false;
    }
    if matches!(n, 1 | 30 | 300) {
        return true;
    }
    let last = LAST[k].load(Ordering::Relaxed);
    last != 0 && crate::time::ms_since(last) >= EVERY_MS
}

/// Copy the frame at `base` (`stride` pixels a row, `len` bytes) for
/// writing later. Nothing if a frame is already waiting.
pub fn capture(owner: u64, k: usize, n: u64, base: usize, len: usize, stride: usize, width: usize, height: usize) {
    if width == 0 || height == 0 || stride < width || height.saturating_mul(stride).saturating_mul(4) > len {
        return;
    }
    let Some(mut pending) = PENDING.try_lock() else { return };
    if pending.is_some() {
        return;
    }
    let mut file = Vec::new();
    if file.try_reserve_exact(54 + width * height * 4).is_err() {
        crate::log_println!("  picture of the screen: no room for a {}x{} frame - not taken", width, height);
        return;
    }
    file.extend_from_slice(&header(width, height));
    for y in 0..height {
        let row = base + y * stride * 4;
        for x in 0..width {
            let v = unsafe { core::ptr::read_volatile((row + x * 4) as *const u32) };
            file.extend_from_slice(&v.to_le_bytes());
        }
    }
    LAST[k].store(crate::time::cycles(), Ordering::Relaxed);
    KEPT.fetch_add(1, Ordering::Relaxed);
    *pending = Some(Shot { name: alloc::format!("SHOT-P{owner}-{k}-{n:05}.BMP"), width, height, file });
}

/// The 54 bytes in front of a 32-bit top-down BMP of `width` x `height`:
/// the fourteen-byte file header and the forty-byte BITMAPINFOHEADER (a
/// negative height for rows top first). Alpha is carried; a frame whose
/// alpha is zero shows that too.
pub fn header(width: usize, height: usize) -> [u8; 54] {
    let data = width * height * 4;
    let mut out = Vec::with_capacity(54);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + data) as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(data as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes()); // 72 dpi
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let mut h = [0u8; 54];
    h.copy_from_slice(&out);
    h
}

/// Write the waiting frame, if there is one and the disk is free.
pub fn save_pending() {
    let shot = match PENDING.try_lock() {
        Some(mut p) => p.take(),
        None => return,
    };
    let Some(shot) = shot else { return };
    match crate::vfs::write(&shot.name, &shot.file) {
        Some(vol) => crate::log_println!("  picture of the screen: {} on {}, {}x{}",
                                         shot.name, vol, shot.width, shot.height),
        None => crate::log_println!("  picture of the screen: {} could not be written", shot.name),
    }
}

/// The boot's check of the file format: a 2x1 picture's header and
/// pixels where a BMP reader looks for them.
pub fn bmp_is_right() -> bool {
    let px = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let mut f = Vec::from(header(2, 1));
    f.extend_from_slice(&px);
    f.len() == 62
        && &f[0..2] == b"BM"
        && u32::from_le_bytes([f[2], f[3], f[4], f[5]]) == 62
        && u32::from_le_bytes([f[10], f[11], f[12], f[13]]) == 54
        && i32::from_le_bytes([f[18], f[19], f[20], f[21]]) == 2
        && i32::from_le_bytes([f[22], f[23], f[24], f[25]]) == -1
        && u16::from_le_bytes([f[28], f[29]]) == 32
        && f[54..] == px
}
