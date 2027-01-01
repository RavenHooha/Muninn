//! The same arguments put to Windows' C runtime and to Muninn's maths.
//!
//! Windows' is msvcrt.dll, found by name at run time so that its `log`
//! and this build's are never confused. For each function: the special
//! cases (NaN, the infinities, the zeros, the edges of the domain and of
//! what a double holds) must give the same bits and leave the same
//! `errno`; and a sweep of arguments drawn over the function's whole
//! domain must agree to within one unit in the last place. How many of
//! the sweep agreed exactly is printed with `--nocapture`.

#![cfg(windows)]

use mathcheck::{math, take_errno};
use std::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

struct Windows {
    module: *mut c_void,
    errno: unsafe extern "C" fn() -> *mut i32,
}

impl Windows {
    fn new() -> Self {
        unsafe {
            let module = LoadLibraryA(c"msvcrt.dll".as_ptr() as *const u8);
            assert!(!module.is_null(), "this machine has no msvcrt.dll");
            let errno = GetProcAddress(module, c"_errno".as_ptr() as *const u8);
            Self { module, errno: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut i32>(errno) }
        }
    }

    fn function(&self, name: &str) -> *mut c_void {
        let name = std::ffi::CString::new(name).unwrap();
        let f = unsafe { GetProcAddress(self.module, name.as_ptr() as *const u8) };
        assert!(!f.is_null(), "msvcrt.dll has no {name:?}");
        f
    }

    fn one(&self, name: &str) -> impl Fn(f64) -> (f64, i32) + '_ {
        let f: unsafe extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(self.function(name)) };
        move |x| unsafe {
            *(self.errno)() = 0;
            let y = f(x);
            (y, *(self.errno)())
        }
    }
}

fn ours(f: extern "C" fn(f64) -> f64, x: f64) -> (f64, i32) {
    take_errno();
    let y = f(x);
    (y, take_errno())
}

/// How many doubles lie between two, as far as that can be counted.
fn places_apart(a: f64, b: f64) -> u64 {
    if a.is_nan() || b.is_nan() {
        return if a.is_nan() && b.is_nan() { 0 } else { u64::MAX };
    }
    let key = |v: f64| {
        let bits = v.to_bits() as i64;
        if bits < 0 { i64::MIN - bits } else { bits }
    };
    key(a).abs_diff(key(b))
}

/// A generator of the same numbers every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A double between two, evenly.
    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }

    /// A double with any sign and any exponent between two powers of two.
    fn any_size(&mut self, low: i64, high: i64) -> f64 {
        let e = low + (self.next() % (high - low + 1) as u64) as i64;
        let bits = (self.next() & 0x800F_FFFF_FFFF_FFFF) | (((e + 1023) as u64) << 52);
        f64::from_bits(bits)
    }
}

const SPECIAL: [f64; 30] = [
    0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 2.5, -3.7, 100.0, 700.0, -800.0, 1e-10, 1e-5, 1e5, 1e22, 1e23, 1e300,
    f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 5e-324, -5e-324, 1e-320, 2.2250738585072014e-308,
    709.78, 709.79, 710.4, 710.5, -745.0, -746.0,
];

/// One function against Windows': the special cases exactly, then a
/// sweep, which may be out by one place and no more.
fn check(name: &str, f: extern "C" fn(f64) -> f64, sweep: &mut dyn FnMut(&mut Numbers) -> f64) {
    let windows = Windows::new();
    let theirs = windows.one(name);
    for x in SPECIAL.into_iter().chain([1.0000000000000002, 0.9999999999999999]) {
        let (want, want_errno) = theirs(x);
        let (got, got_errno) = ours(f, x);
        assert!(
            places_apart(got, want) <= 1 && got.is_nan() == want.is_nan(),
            "{name}({x:e}): {got:e} ({:016x}), Windows {want:e} ({:016x})", got.to_bits(), want.to_bits()
        );
        if !x.is_finite() || want.is_nan() || want.is_infinite() || want == 0.0 {
            assert_eq!(got.to_bits(), want.to_bits(), "{name}({x:e}): {got:e}, Windows {want:e}");
        }
        assert_eq!(got_errno, want_errno, "{name}({x:e}) left errno {got_errno}, Windows {want_errno}");
    }
    let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
    let (mut same, mut off, mut worst) = (0u32, 0u32, 0u64);
    const TRIED: u32 = 300_000;
    for _ in 0..TRIED {
        let x = sweep(&mut numbers);
        let (want, want_errno) = theirs(x);
        let (got, got_errno) = ours(f, x);
        let apart = places_apart(got, want);
        assert!(apart <= 1, "{name}({x:e}) [{:016x}]: {got:e} ({:016x}), Windows {want:e} ({:016x})", x.to_bits(), got.to_bits(), want.to_bits());
        assert_eq!(got_errno, want_errno, "{name}({x:e}) left errno {got_errno}, Windows {want_errno}");
        if apart == 0 { same += 1 } else { off += 1 }
        worst = worst.max(apart);
    }
    println!("{name}: {same} of {TRIED} the same as Windows, {off} one place off, worst {worst}");
}

#[test]
fn exp() {
    check("exp", math::exp, &mut |n| if n.next() & 1 == 0 { n.between(-750.0, 712.0) } else { n.any_size(-60, 9) });
}

#[test]
fn log() {
    check("log", math::log, &mut |n| match n.next() % 3 {
        0 => n.between(0.25, 4.0),
        1 => n.any_size(-1022, 1023).abs(),
        _ => f64::from_bits(n.next() >> 12), // subnormals
    });
}

#[test]
fn log10() {
    check("log10", math::log10, &mut |n| match n.next() % 3 {
        0 => n.between(0.25, 4.0),
        1 => n.any_size(-1022, 1023).abs(),
        _ => f64::from_bits(n.next() >> 12),
    });
    // Every power of ten a normal double is nearest to: the power,
    // exactly, as Windows has it. (A subnormal is nearest its power only
    // loosely, and is held to one place like any other number.)
    let windows = Windows::new();
    let theirs = windows.one("log10");
    for power in -323..=308 {
        let x: f64 = format!("1e{power}").parse().unwrap();
        let (got, want) = (math::log10(x), theirs(x).0);
        if power >= -307 {
            assert_eq!(want, power as f64, "Windows' log10(1e{power})");
            assert_eq!(got.to_bits(), want.to_bits(), "log10(1e{power}) is {got:e}");
        } else {
            assert!(places_apart(got, want) <= 1, "log10(1e{power}) is {got:e}, Windows {want:e}");
        }
    }
}

#[test]
fn tan() {
    check("tan", math::tan, &mut |n| match n.next() % 3 {
        0 => n.between(-7.0, 7.0),
        1 => n.any_size(-40, 30),
        _ => n.any_size(-1022, 1023),
    });
}

#[test]
fn atan() {
    check("atan", math::atan, &mut |n| if n.next() & 1 == 0 { n.between(-4.0, 4.0) } else { n.any_size(-1022, 1023) });
}

#[test]
fn asin() {
    check("asin", math::asin, &mut |n| if n.next() & 3 != 0 { n.between(-1.0, 1.0) } else { n.any_size(-60, 1) });
}

#[test]
fn acos() {
    check("acos", math::acos, &mut |n| if n.next() & 3 != 0 { n.between(-1.0, 1.0) } else { n.any_size(-60, 1) });
}

#[test]
fn sinh() {
    check("sinh", math::sinh, &mut |n| if n.next() & 1 == 0 { n.between(-712.0, 712.0) } else { n.any_size(-60, 4) });
}

#[test]
fn cosh() {
    check("cosh", math::cosh, &mut |n| if n.next() & 1 == 0 { n.between(-712.0, 712.0) } else { n.any_size(-60, 4) });
}

#[test]
fn tanh() {
    check("tanh", math::tanh, &mut |n| if n.next() & 1 == 0 { n.between(-25.0, 25.0) } else { n.any_size(-60, 10) });
}

#[test]
fn ceil() {
    let windows = Windows::new();
    let theirs = windows.one("ceil");
    let mut numbers = Numbers(7);
    for i in 0..300_000 {
        let x = if i < SPECIAL.len() { SPECIAL[i] } else if i & 1 == 0 { numbers.between(-100.0, 100.0) } else { numbers.any_size(-1022, 1023) };
        assert_eq!(math::ceil(x).to_bits(), theirs(x).0.to_bits(), "ceil({x:e})");
    }
    let f: unsafe extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(windows.function("ceilf")) };
    for i in 0..300_000u32 {
        let x = if i & 1 == 0 { numbers.between(-100.0, 100.0) as f32 } else { f32::from_bits(numbers.next() as u32) };
        assert_eq!(math::ceilf(x).to_bits(), unsafe { f(x) }.to_bits(), "ceilf({x:e})");
    }
}

#[test]
fn hypot() {
    let windows = Windows::new();
    let f: unsafe extern "C" fn(f64, f64) -> f64 = unsafe { std::mem::transmute(windows.function("_hypot")) };
    let theirs = |x: f64, y: f64| unsafe {
        *(windows.errno)() = 0;
        let h = f(x, y);
        (h, *(windows.errno)())
    };
    let mine = |x: f64, y: f64| {
        take_errno();
        let h = math::_hypot(x, y);
        (h, take_errno())
    };
    for x in SPECIAL {
        for y in SPECIAL {
            let ((got, got_errno), (want, want_errno)) = (mine(x, y), theirs(x, y));
            assert!(places_apart(got, want) <= 1, "_hypot({x:e}, {y:e}): {got:e}, Windows {want:e}");
            assert_eq!(got_errno, want_errno, "_hypot({x:e}, {y:e}) left errno {got_errno}, Windows {want_errno}");
        }
    }
    let mut numbers = Numbers(11);
    let (mut same, mut off) = (0u32, 0u32);
    for i in 0..300_000u32 {
        let (x, y) = match i % 3 {
            0 => (numbers.between(-10.0, 10.0), numbers.between(-10.0, 10.0)),
            1 => (numbers.any_size(-1074, 1023), numbers.any_size(-1074, 1023)),
            _ => {
                let x = numbers.any_size(-1022, 1023);
                (x, x * numbers.between(-2.0, 2.0))
            }
        };
        let ((got, got_errno), (want, want_errno)) = (mine(x, y), theirs(x, y));
        let apart = places_apart(got, want);
        assert!(apart <= 1, "_hypot({x:e}, {y:e}): {got:e} ({:016x}), Windows {want:e} ({:016x})", got.to_bits(), want.to_bits());
        assert_eq!(got_errno, want_errno, "_hypot({x:e}, {y:e}) left errno {got_errno}, Windows {want_errno}");
        if apart == 0 { same += 1 } else { off += 1 }
    }
    println!("_hypot: {same} the same as Windows, {off} one place off");
}

#[test]
fn frexp() {
    let windows = Windows::new();
    let f: unsafe extern "C" fn(f64, *mut i32) -> f64 = unsafe { std::mem::transmute(windows.function("frexp")) };
    let mut numbers = Numbers(13);
    for i in 0..300_000 {
        let x = if i < SPECIAL.len() { SPECIAL[i] } else if i & 1 == 0 { numbers.any_size(-1022, 1023) } else { f64::from_bits(numbers.next() >> 12) };
        let (mut want_power, mut got_power) = (77, 77);
        let want = unsafe {
            *(windows.errno)() = 0;
            f(x, &mut want_power)
        };
        let want_errno = unsafe { *(windows.errno)() };
        take_errno();
        let got = unsafe { math::frexp(x, &mut got_power) };
        assert_eq!((got.to_bits(), got_power), (want.to_bits(), want_power), "frexp({x:e})");
        assert_eq!(take_errno(), want_errno, "frexp({x:e}) errno");
    }
}

#[test]
fn ldexp() {
    let windows = Windows::new();
    let f: unsafe extern "C" fn(f64, i32) -> f64 = unsafe { std::mem::transmute(windows.function("ldexp")) };
    let mut numbers = Numbers(17);
    for i in 0..300_000u32 {
        let x = if (i as usize) < SPECIAL.len() {
            SPECIAL[i as usize]
        } else if i & 1 == 0 {
            numbers.any_size(-1022, 1023)
        } else {
            f64::from_bits(numbers.next() >> 12)
        };
        // Mostly powers that land the answer among the subnormals or past
        // the largest double, where the runtimes could differ.
        let power = match i % 4 {
            0 => (numbers.next() % 4300) as i32 - 2150,
            1 => -1074 - ((x.to_bits() >> 52) & 0x7FF) as i32 + 1023 + (numbers.next() % 60) as i32,
            2 => (numbers.next() % 40) as i32 - 20,
            _ => numbers.next() as i32,
        };
        let want = unsafe {
            *(windows.errno)() = 0;
            f(x, power)
        };
        let want_errno = unsafe { *(windows.errno)() };
        take_errno();
        let got = math::ldexp(x, power);
        assert_eq!(got.to_bits(), want.to_bits(), "ldexp({x:e}, {power}): {got:e}, Windows {want:e}");
        assert_eq!(take_errno(), want_errno, "ldexp({x:e}, {power}) errno");
    }
}
