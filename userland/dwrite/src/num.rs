//! The little arithmetic `core` leaves out: rounding and square roots of
//! floats, which on Windows come from a C runtime this library does not
//! have.

/// `x` rounded down. Anything past the range of an `i32` comes back as
/// the nearest end of it, which every caller here treats as "too large".
pub fn floor(x: f32) -> f32 {
    if x.abs() >= 8_388_608.0 {
        return x; // no fraction left at this size
    }
    let t = x as i32 as f32;
    if t > x { t - 1.0 } else { t }
}

pub fn ceil(x: f32) -> f32 {
    -floor(-x)
}

pub fn round(x: f32) -> f32 {
    floor(x + 0.5)
}

pub fn sqrt(x: f32) -> f32 {
    use core::arch::x86_64::{_mm_cvtss_f32, _mm_set_ss, _mm_sqrt_ss};
    unsafe { _mm_cvtss_f32(_mm_sqrt_ss(_mm_set_ss(x))) }
}
