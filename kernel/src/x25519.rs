//! X25519: the key agreement TLS 1.3 uses.
//!
//! Arithmetic modulo 2^255 - 19, on a curve chosen so that the only
//! operation needed is "multiply a point by a number" and so that every
//! 32-byte string is a valid input - which removes a whole class of
//! mistake that other curves need explicit checks for.
//!
//! Sixteen limbs of sixteen bits, held in signed 64-bit words, which is
//! the shape the reference implementation everybody checks against uses.
//! Faster representations exist - five limbs of fifty-one bits - and
//! this is not on a path where speed matters: one of these happens per
//! connection. Correctness is checked against the vectors in RFC 7748;
//! speed is not checked against anything, because nothing here cares.
//!
//! No branch and no memory access depends on a secret. The conditional
//! swap at the heart of the ladder is done by arithmetic on a mask, and
//! the ladder does the same work for a zero bit as for a one - which is
//! the whole reason it is written as a ladder rather than as the obvious
//! square-and-multiply.

type Field = [i64; 16];

const ZERO: Field = [0; 16];
const A24: Field = [
    0xDB41, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// Brings every limb back under sixteen bits, carrying the overflow -
/// and the overflow out of the top limb comes back in at the bottom
/// multiplied by thirty-eight, which is where 2^255 - 19 lives: twice
/// nineteen, because the top limb is the 256th bit rather than the
/// 255th.
fn carry(o: &mut Field) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        // The top limb's carry wraps to the bottom; every other one goes
        // to its neighbour.
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

/// Swaps two values if the mask says to, without a branch on it.
fn swap(p: &mut Field, q: &mut Field, bit: i64) {
    let mask = !(bit - 1);
    for i in 0..16 {
        let t = mask & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn add(o: &mut Field, a: &Field, b: &Field) {
    for i in 0..16 {
        o[i] = a[i] + b[i];
    }
}

fn sub(o: &mut Field, a: &Field, b: &Field) {
    for i in 0..16 {
        o[i] = a[i] - b[i];
    }
}

fn mul(o: &mut Field, a: &Field, b: &Field) {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    // Everything above the sixteenth limb folds back in, again times
    // thirty-eight.
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    o[..16].copy_from_slice(&t[..16]);
    carry(o);
    carry(o);
}

fn square(o: &mut Field, a: &Field) {
    let copy = *a;
    mul(o, &copy, &copy);
}

/// One over a value, by raising it to p - 2. There is no shortcut: the
/// exponent is fixed, so this is two hundred and fifty-four squarings
/// and a multiply at every position but two.
fn invert(o: &mut Field, i: &Field) {
    let mut c = *i;
    for a in (0..=253).rev() {
        let copy = c;
        square(&mut c, &copy);
        if a != 2 && a != 4 {
            let copy = c;
            mul(&mut c, &copy, i);
        }
    }
    *o = c;
}

fn unpack(o: &mut Field, n: &[u8; 32]) {
    for i in 0..16 {
        o[i] = n[2 * i] as i64 + ((n[2 * i + 1] as i64) << 8);
    }
    // The top bit of the last byte is ignored, which is what makes every
    // string a valid input.
    o[15] &= 0x7FFF;
}

/// Reduces fully and writes out thirty-two bytes.
///
/// Fully is the word that matters: the representation allows several
/// ways to write the same number, and two of them would be two different
/// shared secrets. So the modulus is subtracted if it fits - twice,
/// without a branch - before anything is written.
fn pack(o: &mut [u8; 32], n: &Field) {
    let mut t = *n;
    carry(&mut t);
    carry(&mut t);
    carry(&mut t);
    for _ in 0..2 {
        let mut m = ZERO;
        m[0] = t[0] - 0xFFED;
        for i in 1..15 {
            m[i] = t[i] - 0xFFFF - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xFFFF;
        }
        m[15] = t[15] - 0x7FFF - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xFFFF;
        swap(&mut t, &mut m, 1 - b);
    }
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xFF) as u8;
        o[2 * i + 1] = (t[i] >> 8) as u8;
    }
}

/// Multiplies a point by a scalar: the one operation this is all for.
///
/// The scalar is clamped first - three low bits cleared, the top bit
/// cleared and the next set - which forces it into the right subgroup
/// and to a fixed length. Every implementation does this and a program
/// that skips it gets answers nobody else agrees with.
pub fn scalarmult(point: &[u8; 32], scalar: &[u8; 32]) -> [u8; 32] {
    let mut z = *scalar;
    z[0] &= 248;
    z[31] = (z[31] & 127) | 64;

    let mut x = ZERO;
    unpack(&mut x, point);

    let mut a = ZERO;
    let mut b = x;
    let mut c = ZERO;
    let mut d = ZERO;
    let (mut e, mut f) = (ZERO, ZERO);
    a[0] = 1;
    d[0] = 1;

    for i in (0..=254).rev() {
        let bit = ((z[i >> 3] >> (i & 7)) & 1) as i64;
        swap(&mut a, &mut b, bit);
        swap(&mut c, &mut d, bit);
        add(&mut e, &a, &c);
        let copy = a;
        sub(&mut a, &copy, &c);
        let copy = c;
        add(&mut c, &b, &d);
        let copy_b = b;
        sub(&mut b, &copy_b, &d);
        let _ = copy;
        square(&mut d, &e);
        square(&mut f, &a);
        let copy = a;
        mul(&mut a, &c, &copy);
        let copy = c;
        mul(&mut c, &b, &e);
        let _ = copy;
        add(&mut e, &a, &c);
        let copy = a;
        sub(&mut a, &copy, &c);
        square(&mut b, &a);
        sub(&mut c, &d, &f);
        let copy = c;
        mul(&mut a, &copy, &A24);
        let copy = a;
        add(&mut a, &copy, &d);
        let copy_c = c;
        mul(&mut c, &copy_c, &a);
        mul(&mut a, &d, &f);
        let copy_b = b;
        mul(&mut d, &copy_b, &x);
        square(&mut b, &e);
        swap(&mut a, &mut b, bit);
        swap(&mut c, &mut d, bit);
    }

    let mut inverse = ZERO;
    invert(&mut inverse, &c);
    let copy = a;
    mul(&mut a, &copy, &inverse);
    let mut out = [0u8; 32];
    pack(&mut out, &a);
    out
}

/// The generator, which is simply nine.
pub fn public_from(secret: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    scalarmult(&base, secret)
}

/// The shared secret: their public point raised to our secret.
pub fn shared(theirs: &[u8; 32], ours: &[u8; 32]) -> [u8; 32] {
    scalarmult(theirs, ours)
}
