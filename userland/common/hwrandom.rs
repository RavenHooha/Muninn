//! Random bits from the processor's own generator, and nowhere else.
//!
//! One file, included by path into every library that hands out bytes
//! under a cryptographic name - `bcrypt`'s `BCryptGenRandom`,
//! `advapi32`'s `RtlGenRandom` and `CryptGenRandom`, `ole32`'s
//! `CoCreateGuid`, the C runtime's `rand_s` - so there is one generator
//! to get right rather than five copies to drift apart. Two of those
//! copies once fell back to a clock-seeded splitmix64 when the
//! instruction was missing, which is a weak generator wearing a strong
//! one's name (MISTAKES.md).
//!
//! `RDRAND` first: Intel and AMD build it as a deterministic generator
//! reseeded continually from an on-die entropy source, and document it
//! as the interface for random numbers. When it refuses ten times
//! running (it may, drained faster than it refills - ten is Intel's
//! guidance), `RDSEED` is tried before giving up. Both are unprivileged,
//! so no system call is needed; the kernel's `random.rs` uses the same
//! two.
//!
//! A word of all ones is refused and drawn again: some AMD processors
//! returned exactly that from `RDRAND` after a resume from sleep while
//! still reporting success, and a real draw is all ones once in 2^64.
//!
//! There is no third source. A processor with neither instruction, or
//! one that keeps refusing, gets `None` / `false`, and every caller
//! turns that into its own documented failure with the buffer zeroed -
//! never bytes that look random and are not. QEMU's default processor
//! model offers neither, so in the emulator these all fail, and say so.

use core::sync::atomic::{AtomicU8, Ordering};

/// What the processor has: 0 not yet asked, 1 neither, then bit 1 for
/// RDRAND and bit 2 for RDSEED.
static HAVE: AtomicU8 = AtomicU8::new(0);
const RDRAND: u8 = 2;
const RDSEED: u8 = 4;

fn have() -> u8 {
    let known = HAVE.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let one = core::arch::x86_64::__cpuid_count(1, 0);
    let seven = core::arch::x86_64::__cpuid_count(7, 0);
    let mut answer = 1;
    if one.ecx & (1 << 30) != 0 {
        answer |= RDRAND;
    }
    if seven.ebx & (1 << 18) != 0 {
        answer |= RDSEED;
    }
    HAVE.store(answer, Ordering::Relaxed);
    answer
}

/// Whether there is a generator to draw on at all.
#[allow(dead_code)]
pub fn available() -> bool {
    have() & (RDRAND | RDSEED) != 0
}

fn rdrand() -> Option<u64> {
    let value: u64;
    let ok: u8;
    unsafe {
        core::arch::asm!(
            "rdrand {v}",
            "setc {c}",
            v = out(reg) value,
            c = out(reg_byte) ok,
            options(nomem, nostack),
        );
    }
    (ok != 0 && value != u64::MAX).then_some(value)
}

fn rdseed() -> Option<u64> {
    let value: u64;
    let ok: u8;
    unsafe {
        core::arch::asm!(
            "rdseed {v}",
            "setc {c}",
            v = out(reg) value,
            c = out(reg_byte) ok,
            options(nomem, nostack),
        );
    }
    (ok != 0 && value != u64::MAX).then_some(value)
}

/// One word from the hardware, or nothing if it would not give one.
#[allow(dead_code)]
pub fn word() -> Option<u64> {
    let what = have();
    if what & RDRAND != 0 {
        for _ in 0..10 {
            if let Some(v) = rdrand() {
                return Some(v);
            }
        }
    }
    if what & RDSEED != 0 {
        for _ in 0..10 {
            if let Some(v) = rdseed() {
                return Some(v);
            }
            core::hint::spin_loop();
        }
    }
    None
}

/// Fills `len` bytes at `into` from the hardware. True if every byte
/// came from it; false leaves all of them zero, so nothing partly random
/// and nothing left over from before is handed back.
///
/// # Safety
/// `into` must be writable for `len` bytes.
#[allow(dead_code)]
pub unsafe fn fill(into: *mut u8, len: usize) -> bool {
    let mut at = 0usize;
    while at < len {
        let Some(w) = word() else {
            for i in 0..len {
                // Volatile, so the compiler leaves these loops as loops
                // rather than calls to `memset`/`memcpy`, which not every
                // library this is part of provides.
                unsafe { into.add(i).write_volatile(0) };
            }
            return false;
        };
        let bytes = w.to_le_bytes();
        let take = (len - at).min(8);
        for (k, b) in bytes.iter().take(take).enumerate() {
            unsafe { into.add(at + k).write_volatile(*b) };
        }
        at += take;
    }
    true
}
