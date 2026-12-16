//! Randomness that is actually random.
//!
//! There was already a `getrandom`: a linear congruential generator
//! seeded from the cycle counter. That is fine for a program that wants
//! some bytes to stir something with, and it is not fine for a key. The
//! seed is the time at boot, which is guessable to within a narrow
//! range, and an LCG from a guessed seed is not a random sequence - it
//! is a short list of candidates. A TLS private key chosen that way is
//! a key somebody else can enumerate.
//!
//! So: the processor's own generator. `RDSEED` draws from the hardware
//! entropy source directly and `RDRAND` from a generator seeded by it;
//! both can refuse, which is why both are retried, and a processor that
//! has neither gets told it has neither rather than being handed
//! something that looks like a key.

use core::sync::atomic::{AtomicU8, Ordering};

/// 0 unknown, 1 neither, 2 rdrand, 3 both.
static WHAT: AtomicU8 = AtomicU8::new(0);

fn available() -> u8 {
    let known = WHAT.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let one = unsafe { core::arch::x86_64::__cpuid_count(1, 0) };
    let seven = unsafe { core::arch::x86_64::__cpuid_count(7, 0) };
    let rdrand = one.ecx & (1 << 30) != 0;
    let rdseed = seven.ebx & (1 << 18) != 0;
    let answer = match (rdseed, rdrand) {
        (true, _) => 3,
        (false, true) => 2,
        _ => 1,
    };
    WHAT.store(answer, Ordering::Relaxed);
    answer
}

/// Whether this machine can produce a key worth having.
pub fn trustworthy() -> bool {
    available() >= 2
}

pub fn describe() -> &'static str {
    match available() {
        3 => "rdseed and rdrand",
        2 => "rdrand",
        _ => "neither - this processor has no hardware generator",
    }
}

/// One word from the hardware, or nothing if it would not answer.
///
/// Both instructions report failure in the carry flag rather than by
/// returning a bad number, and both are allowed to fail - the entropy
/// source can be drained faster than it fills. Ten tries is what Intel
/// suggests; after that something is wrong and saying so beats looping.
fn word() -> Option<u64> {
    let what = available();
    if what < 2 {
        return None;
    }
    for _ in 0..10 {
        let value: u64;
        let ok: u8;
        if what == 3 {
            unsafe {
                core::arch::asm!(
                    "rdseed {v}",
                    "setc {c}",
                    v = out(reg) value,
                    c = out(reg_byte) ok,
                    options(nomem, nostack),
                );
            }
        } else {
            unsafe {
                core::arch::asm!(
                    "rdrand {v}",
                    "setc {c}",
                    v = out(reg) value,
                    c = out(reg_byte) ok,
                    options(nomem, nostack),
                );
            }
        }
        if ok != 0 {
            return Some(value);
        }
    }
    // `RDSEED` refusing is normal under load; `RDRAND` is seeded from it
    // and is far more willing, so fall back rather than give up.
    if what == 3 {
        for _ in 0..10 {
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
            if ok != 0 {
                return Some(value);
            }
        }
    }
    None
}

/// Fills a buffer. False if this machine cannot, in which case nothing
/// is written - a half-filled key is worse than none, because it looks
/// like a key.
pub fn fill(out: &mut [u8]) -> bool {
    let mut at = 0;
    while at < out.len() {
        let Some(value) = word() else { return false };
        let bytes = value.to_le_bytes();
        let take = (out.len() - at).min(8);
        out[at..at + take].copy_from_slice(&bytes[..take]);
        at += take;
    }
    true
}
