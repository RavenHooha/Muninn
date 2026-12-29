//! `VariantCompare`: which of two variants comes first.
//!
//! Nothing (VT_EMPTY, VT_NULL) comes before any number and any number
//! before any string. Numbers are compared by what they are worth,
//! whatever types they are kept in; strings without regard to case, and
//! with a run of digits as the number it is, so "file9" is before
//! "file10". What has no order - an object, an error, an array - is
//! equal to everything but nothing.
//!
//! That is Windows' order, put as one rule. Windows gets there by way of
//! conversions between types, and where it has none it says 0: for
//! VT_I1, VT_INT and VT_UINT beside most others, and for an unsigned
//! number beside what is no whole number. It also takes the bits of a
//! VT_R8 for a number when the other is a VT_UI8. Those are answered by the
//! rule here.

use core::cmp::Ordering;

/// VARIANT: the type, three words that are part of a DECIMAL, and the
/// value.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    kind: u16,
    words: [u16; 3],
    value: u64,
    more: u64,
}

const _: () = assert!(size_of::<Variant>() == 24);

const TEN_TO_28: u128 = 10u128.pow(28);

/// What a number is worth.
#[derive(Clone, Copy)]
enum Number {
    /// Whether it is below zero, the whole part, and the rest in units
    /// of 10^-28 - the smallest a DECIMAL has.
    Exact(bool, u128, u128),
    Double(f64),
    Single(f32),
}

impl Number {
    fn whole(value: i128) -> Number {
        Number::Exact(value < 0, value.unsigned_abs(), 0)
    }

    fn double(self) -> f64 {
        match self {
            Number::Exact(below, whole, rest) => {
                let size = whole as f64 + rest as f64 / 1e28;
                if below { -size } else { size }
            }
            Number::Double(value) => value,
            Number::Single(value) => value as f64,
        }
    }

    fn compare(self, other: Number) -> i32 {
        let order = match (self, other) {
            (Number::Exact(a, whole, rest), Number::Exact(b, other_whole, other_rest)) => {
                let zero = |whole: u128, rest: u128| whole == 0 && rest == 0;
                let a = a && !zero(whole, rest);
                let b = b && !zero(other_whole, other_rest);
                let size = (whole, rest).cmp(&(other_whole, other_rest));
                match (a, b) {
                    (false, false) => Some(size),
                    (true, true) => Some(size.reverse()),
                    (true, false) => Some(Ordering::Less),
                    (false, true) => Some(Ordering::Greater),
                }
            }
            // A single is as good as what it is compared with gets: 0.1
            // and 0.1 are equal.
            (Number::Single(_), _) | (_, Number::Single(_)) => {
                (self.double() as f32).partial_cmp(&(other.double() as f32))
            }
            _ => self.double().partial_cmp(&other.double()),
        };
        order.map_or(0, |o| o as i32)
    }
}

enum What {
    Nothing,
    Number(Number),
    /// A BSTR, which may be NULL.
    Text(*const u16),
    /// Without an order.
    Other,
}

fn what(v: &Variant) -> What {
    let low = v.value;
    let number = match v.kind {
        0 | 1 => return What::Nothing,
        8 => return What::Text(low as *const u16),
        // VT_I2 and VT_BOOL; VT_I4 and VT_INT; VT_I1; VT_I8.
        2 | 11 => Number::whole(low as i16 as i128),
        3 | 22 => Number::whole(low as i32 as i128),
        16 => Number::whole(low as i8 as i128),
        20 => Number::whole(low as i64 as i128),
        // VT_UI1, VT_UI2, VT_UI4 and VT_UINT, VT_UI8.
        17 => Number::whole(low as u8 as i128),
        18 => Number::whole(low as u16 as i128),
        19 | 23 => Number::whole(low as u32 as i128),
        21 => Number::whole(low as i128),
        4 => Number::Single(f32::from_bits(low as u32)),
        // VT_R8, and VT_DATE, a number of days.
        5 | 7 => Number::Double(f64::from_bits(low)),
        // VT_CY: ten-thousandths.
        6 => {
            let size = (low as i64).unsigned_abs() as u128;
            Number::Exact((low as i64) < 0, size / 10_000, size % 10_000 * (TEN_TO_28 / 10_000))
        }
        // VT_DECIMAL: the scale and the sign in the first word, the top
        // third of the number in the next two.
        14 => {
            let scale = v.words[0] & 0xFF;
            if scale > 28 {
                return What::Other;
            }
            let one = 10u128.pow(scale as u32);
            let size = (v.words[1] as u128 | (v.words[2] as u128) << 16) << 64 | low as u128;
            Number::Exact(v.words[0] & 0x8000 != 0, size / one, size % one * (TEN_TO_28 / one))
        }
        _ => return What::Other,
    };
    What::Number(number)
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CompareStringEx(
        locale: *const u16, flags: u32, a: *const u16, a_length: i32, b: *const u16, b_length: i32,
        version: *mut core::ffi::c_void, reserved: *mut core::ffi::c_void, parameter: isize,
    ) -> i32;
}

fn digit(c: u16) -> bool {
    (b'0' as u16..=b'9' as u16).contains(&c)
}

/// How many characters from the start are digits, or are not.
fn run(text: &[u16], digits: bool) -> usize {
    text.iter().position(|&c| digit(c) != digits).unwrap_or(text.len())
}

fn text(mut a: &[u16], mut b: &[u16]) -> i32 {
    const LINGUISTIC_IGNORECASE: u32 = 0x10;
    const EQUAL: i32 = 2;
    while !a.is_empty() && !b.is_empty() {
        let digits = digit(a[0]) && digit(b[0]);
        let (m, n) = if digits { (run(a, true), run(b, true)) } else { (run(a, false), run(b, false)) };
        let order = if digits {
            let worth = |run: &[u16]| run.iter().position(|&c| c != b'0' as u16).unwrap_or(run.len());
            let (x, y) = (&a[worth(&a[..m])..m], &b[worth(&b[..n])..n]);
            x.len().cmp(&y.len()).then_with(|| x.cmp(y)) as i32
        } else if m == 0 || n == 0 {
            // A digit beside what is none: by the characters.
            let (m, n) = (a.len(), b.len());
            return letters(&a[..m], &b[..n], LINGUISTIC_IGNORECASE) - EQUAL;
        } else {
            letters(&a[..m], &b[..n], LINGUISTIC_IGNORECASE) - EQUAL
        };
        if order != 0 {
            return order;
        }
        (a, b) = (&a[m..], &b[n..]);
    }
    a.len().min(1) as i32 - b.len().min(1) as i32
}

fn letters(a: &[u16], b: &[u16], flags: u32) -> i32 {
    unsafe {
        CompareStringEx(
            core::ptr::null(), flags, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32,
            core::ptr::null_mut(), core::ptr::null_mut(), 0,
        )
    }
}

/// A BSTR's characters: the count of bytes is just before them.
unsafe fn bstr<'a>(at: *const u16) -> &'a [u16] {
    if at.is_null() {
        return &[];
    }
    unsafe {
        let bytes = (at as *const u32).sub(1).read_unaligned();
        core::slice::from_raw_parts(at, bytes as usize / 2)
    }
}

/// -1, 0 or 1. A NULL reference is as good as nothing.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn VariantCompare(a: *const Variant, b: *const Variant) -> i32 {
    unsafe {
        let read = |v: *const Variant| if v.is_null() { What::Nothing } else { what(&v.read_unaligned()) };
        match (read(a), read(b)) {
            (What::Nothing, What::Nothing) => 0,
            (What::Nothing, _) => -1,
            (_, What::Nothing) => 1,
            (What::Number(a), What::Number(b)) => a.compare(b),
            (What::Text(a), What::Text(b)) => text(bstr(a), bstr(b)),
            (What::Number(_), What::Text(_)) => -1,
            (What::Text(_), What::Number(_)) => 1,
            _ => 0,
        }
    }
}
