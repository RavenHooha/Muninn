//! A real DLL, for testing the loader against something MSVC produced.
//!
//! The point is not what it computes. It is that the export directory,
//! the name table, the ordinal table and the function table are all laid
//! out by a real toolchain rather than by a tool of ours that agrees
//! with our own reader by construction.
//!
//! Three exports with names, one by ordinal only, so the loader has to
//! handle both paths.

/// Deliberately not a round number, so a wrong answer is obviously a
/// wrong answer and not a plausible one.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_answer() -> u64 {
    0x4D554E494E4E // "MUNINN" in hex digits
}

#[unsafe(no_mangle)]
pub extern "win64" fn muninn_add(a: u64, b: u64) -> u64 {
    a.wrapping_add(b)
}

#[unsafe(no_mangle)]
pub extern "win64" fn muninn_length(s: *const u8) -> u64 {
    if s.is_null() {
        return 0;
    }
    let mut n = 0u64;
    unsafe {
        while n < 4096 && *s.add(n as usize) != 0 {
            n += 1;
        }
    }
    n
}

use core::sync::atomic::{AtomicU64, Ordering};

/// Set by `DllMain`, read by `muninn_initialised`.
///
/// This exists so the test proves initialisation rather than inferring
/// it. Without it, "the program did not crash" is the only evidence that
/// `DllMain` ran - and that is equally consistent with it never being
/// called at all, which is exactly the bug worth catching.
static READY: AtomicU64 = AtomicU64::new(0);

/// 1 is DLL_PROCESS_ATTACH. Returning zero would tell the loader to
/// refuse the program, which is worth having a path for.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut core::ffi::c_void, reason: u32, _reserved: *mut core::ffi::c_void) -> i32 {
    if reason == 1 {
        // Not a flag but a value, so that a slot which merely happens to
        // be non-zero cannot pass for having been written here.
        READY.store(0xD11_1417, Ordering::Relaxed);
    }
    1
}

/// What `DllMain` left behind, or zero if it never ran.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_initialised() -> u64 {
    READY.load(Ordering::Relaxed)
}
