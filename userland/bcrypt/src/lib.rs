//! `bcrypt.dll`: random bytes from the processor's own generator.
//!
//! Unity and IL2CPP's runtime import `BCryptGenRandom` (read off their
//! import tables) for GUIDs, hash seeds and the keys .NET's
//! `RandomNumberGenerator` hands out. That last one is why this cannot
//! be a counter or a seeded generator: a caller asking for random bytes
//! may be making a key, and a key from a guessable sequence is a key
//! somebody else can list.
//!
//! The bytes come from `RDRAND`, the processor's generator, which Intel
//! and AMD build as a deterministic generator reseeded continually from
//! an on-die entropy source - the interface they document for "random
//! numbers", where `RDSEED` is the one for seeding a generator of your
//! own. Both are unprivileged instructions, so a program can run them
//! itself; the kernel's `random.rs` uses the same two. When `RDRAND`
//! refuses ten times running (it may, when drained faster than it
//! refills), `RDSEED` is tried before giving up.
//!
//! There is no third source. The kernel has none either - it uses these
//! same instructions - so a processor with neither, or one that keeps
//! refusing, gets STATUS_UNSUCCESSFUL and the whole buffer set to zeros,
//! never bytes that look random and are not. A half-filled key is worse
//! than none, because it looks like a key. That includes the emulator:
//! QEMU's default processor model does not offer `RDRAND` (the kernel
//! logs "random from neither" there), so in QEMU this always fails, and
//! says so.
//!
//! One check on the hardware's word: all ones is refused and drawn
//! again. Some AMD processors returned exactly that from `RDRAND` after
//! a resume from sleep while still reporting success; a real draw is all
//! ones once in 2^64.
//!
//! The parameters, as Microsoft documents `BCryptGenRandom`:
//!
//! - `hAlgorithm` NULL needs BCRYPT_USE_SYSTEM_PREFERRED_RNG (2) in the
//!   flags; without it the call fails with STATUS_INVALID_HANDLE.
//! - A non-NULL `hAlgorithm` must be a handle from
//!   `BCryptOpenAlgorithmProvider`. This library has no such function,
//!   so no handle can be one of its own: STATUS_INVALID_HANDLE - and
//!   STATUS_INVALID_PARAMETER when it comes with flag 2, which says
//!   there is no handle.
//! - BCRYPT_RNG_USE_ENTROPY_IN_BUFFER (1) is accepted and ignored, as
//!   Windows 8 and later ignore it. Any other flag is
//!   STATUS_INVALID_PARAMETER.
//! - A NULL buffer with a non-zero length is STATUS_INVALID_PARAMETER;
//!   a zero length succeeds and writes nothing.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const STATUS_SUCCESS: i32 = 0;
const STATUS_UNSUCCESSFUL: i32 = 0xC000_0001u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;

const BCRYPT_RNG_USE_ENTROPY_IN_BUFFER: u32 = 0x1;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x2;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// The generator itself, shared with every other library that hands
/// out random bytes - see that file.
#[path = "../../common/hwrandom.rs"]
mod hwrandom;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn BCryptGenRandom(
    algorithm: *mut c_void, buffer: *mut u8, length: u32, flags: u32,
) -> i32 {
    if flags & !(BCRYPT_RNG_USE_ENTROPY_IN_BUFFER | BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let system = flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG != 0;
    if algorithm.is_null() && !system {
        return STATUS_INVALID_HANDLE;
    }
    if !algorithm.is_null() {
        return if system { STATUS_INVALID_PARAMETER } else { STATUS_INVALID_HANDLE };
    }
    if length == 0 {
        return STATUS_SUCCESS;
    }
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // On failure all of it is zeros: nothing that looks like random
    // bytes and is only partly so, and nothing left over from before.
    if !unsafe { hwrandom::fill(buffer, length as usize) } {
        return STATUS_UNSUCCESSFUL;
    }
    STATUS_SUCCESS
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
