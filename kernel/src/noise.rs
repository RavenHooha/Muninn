//! Noisy neighbours.
//!
//! The architecture claims that keeping other work off your cores is
//! worth more than scheduling it less often, and that claim has been
//! argued from a latency curve rather than tested. This is the test: give
//! one core a measurable, cache-sensitive job, then make the other
//! fifteen as hostile as possible and measure it again.
//!
//! The noise is a streaming write over a buffer larger than any private
//! cache. Streaming is the worst case on purpose — it evicts everything,
//! gains nothing from locality, and never reuses a line, so every core
//! running it is pure pressure on the shared level.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
/// Bytes touched by every noise core together, so the noise can be shown
/// to have actually happened rather than assumed.
pub static TOUCHED: AtomicU64 = AtomicU64::new(0);

/// Per core, so nobody is accidentally sharing a line with a neighbour
/// and measuring that instead.
pub const BUF: usize = 2 * 1024 * 1024;

/// Walks a buffer writing as it goes, until told to stop.
///
/// # Safety
/// `buf` must be `BUF` bytes this core owns alone.
pub unsafe fn hammer(buf: *mut u8) {
    let mut n: u64 = 0;
    while RUNNING.load(Ordering::Relaxed) {
        // 64-byte stride: one write per cache line, no line touched
        // twice, nothing the prefetcher can usefully predict past.
        let mut i = 0usize;
        while i < BUF {
            unsafe { core::ptr::write_volatile(buf.add(i), n as u8) };
            i += 64;
        }
        n = n.wrapping_add(1);
        TOUCHED.fetch_add(BUF as u64, Ordering::Relaxed);
    }
}
