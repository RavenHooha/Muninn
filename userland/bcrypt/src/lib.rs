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
//! - A non-NULL `hAlgorithm` is an open provider of random numbers, or
//!   the pseudo-handle for one (BCRYPT_RNG_ALG_HANDLE); any other is
//!   STATUS_INVALID_HANDLE - and with flag 2, which says there is no
//!   handle, STATUS_INVALID_PARAMETER.
//! - BCRYPT_RNG_USE_ENTROPY_IN_BUFFER (1) is accepted and ignored, as
//!   Windows 8 and later ignore it. Any other flag is
//!   STATUS_INVALID_PARAMETER.
//! - A NULL buffer with a non-zero length is STATUS_INVALID_PARAMETER;
//!   a zero length succeeds and writes nothing.
//!
//! Random numbers are the one algorithm there is. So
//! `BCryptOpenAlgorithmProvider` opens the three names Windows has for
//! them, all of which are the system's generator there too, and answers
//! STATUS_NOT_FOUND for a hash or a cipher, for which nothing here could
//! do the work.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const STATUS_SUCCESS: i32 = 0;
const STATUS_UNSUCCESSFUL: i32 = 0xC000_0001u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;
const STATUS_NOT_FOUND: i32 = 0xC000_0225u32 as i32;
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
        if system {
            return STATUS_INVALID_PARAMETER;
        }
        if algorithm as usize != BCRYPT_RNG_ALG_HANDLE && !provider(algorithm, false) {
            return STATUS_INVALID_HANDLE;
        }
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

// ---- providers ---------------------------------------------------------

const BCRYPT_RNG_ALG_HANDLE: usize = 0x81;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, at: *mut c_void) -> i32;
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
}

/// An open provider: a link in the list of them, so that a handle is
/// looked for and never followed.
#[repr(C)]
struct Provider {
    next: *mut Provider,
}

static mut LOCK: usize = 0;
static mut PROVIDERS: *mut Provider = core::ptr::null_mut();

/// Whether a handle is an open provider; and closes it, if asked.
fn provider(handle: *mut c_void, close: bool) -> bool {
    unsafe {
        AcquireSRWLockExclusive(&raw mut LOCK);
        let mut at = &raw mut PROVIDERS;
        while !(*at).is_null() && *at as *mut c_void != handle {
            at = &raw mut (**at).next;
        }
        let found = *at;
        if close && !found.is_null() {
            *at = (*found).next;
            HeapFree(GetProcessHeap(), 0, found as *mut c_void);
        }
        ReleaseSRWLockExclusive(&raw mut LOCK);
        !found.is_null()
    }
}

/// Whether a name is exactly this one. Read volatile, one character at a
/// time, so that nothing behind its NUL is.
unsafe fn named(name: *const u16, what: &[u8]) -> bool {
    for (i, &c) in what.iter().enumerate() {
        if unsafe { name.add(i).read_volatile() } != c as u16 {
            return false;
        }
    }
    unsafe { name.add(what.len()).read_volatile() == 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn BCryptOpenAlgorithmProvider(
    out: *mut *mut c_void, algorithm: *const u16, implementation: *const u16, flags: u32,
) -> i32 {
    const NAMES: [&[u8]; 3] = [b"RNG", b"FIPS186DSARNG", b"DUALECRNG"];
    unsafe {
        if out.is_null() || algorithm.is_null() || named(algorithm, b"") {
            return STATUS_INVALID_PARAMETER;
        }
        if !NAMES.iter().any(|name| named(algorithm, name)) {
            return STATUS_NOT_FOUND;
        }
        if !implementation.is_null()
            && !named(implementation, b"")
            && !named(implementation, b"Microsoft Primitive Provider")
        {
            return STATUS_NOT_FOUND;
        }
        // None of the flags is about random numbers.
        if flags != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        let new = HeapAlloc(GetProcessHeap(), 0, size_of::<Provider>()) as *mut Provider;
        if new.is_null() {
            return STATUS_NO_MEMORY;
        }
        AcquireSRWLockExclusive(&raw mut LOCK);
        new.write(Provider { next: PROVIDERS });
        PROVIDERS = new;
        ReleaseSRWLockExclusive(&raw mut LOCK);
        out.write_unaligned(new as *mut c_void);
        STATUS_SUCCESS
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn BCryptCloseAlgorithmProvider(handle: *mut c_void, _flags: u32) -> i32 {
    if provider(handle, true) { STATUS_SUCCESS } else { STATUS_INVALID_HANDLE }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
