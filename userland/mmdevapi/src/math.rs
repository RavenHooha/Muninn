//! What a C runtime would bring: the two functions the volume's decibels
//! need, and two names the compiler asks for.

/// The compiler asks for this in anything that has floating point in it; a
/// C runtime would have it.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// The handler named by the unwinding tables of Rust's own `alloc`, which
/// is built to unwind. This library stops at a panic, so it is never
/// called.
#[unsafe(no_mangle)]
unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// 2^x
fn exp2(x: f64) -> f64 {
    let x = x.clamp(-1000.0, 1000.0);
    let whole = (x + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let y = (x - whole as f64) * core::f64::consts::LN_2;
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..18 {
        term *= y / k as f64;
        sum += term;
    }
    sum * f64::from_bits(((1023 + whole) as u64) << 52)
}

/// The logarithm to base 2 of a positive, normal number.
fn log2(x: f64) -> f64 {
    let bits = x.to_bits();
    let mut e = (bits >> 52) as i64 - 1023;
    let mut m = f64::from_bits(bits & ((1 << 52) - 1) | 1023 << 52);
    if m > core::f64::consts::SQRT_2 {
        m /= 2.0;
        e += 1;
    }
    let y = (m - 1.0) / (m + 1.0);
    let (mut sum, mut power, mut k) = (0.0, y, 1.0);
    while k < 40.0 {
        sum += power / k;
        power *= y * y;
        k += 2.0;
    }
    e as f64 + 2.0 * sum / core::f64::consts::LN_2
}

/// x^y, for x of 0 and up.
pub fn power(x: f64, y: f64) -> f64 {
    if x < f64::MIN_POSITIVE { 0.0 } else { exp2(y * log2(x)) }
}

pub fn log10(x: f64) -> f64 {
    log2(x) * core::f64::consts::LOG10_2
}
