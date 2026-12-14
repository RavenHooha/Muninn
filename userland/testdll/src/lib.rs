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
