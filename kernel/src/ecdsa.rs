//! ECDSA over the two NIST curves the web uses: P-256 and P-384.
//!
//! Half the certificates on the internet are now signed with one of
//! these rather than with RSA, because the keys are an eighth the size
//! for the same strength. A verifier that only does RSA fails on a
//! growing share of honest chains, so both are here.
//!
//! The work is point arithmetic on a curve over a prime field. Points
//! are kept in Jacobian coordinates - three numbers rather than two,
//! with x = X/Z² and y = Y/Z³ - because the point formulas in plain
//! coordinates need a modular inverse at every step, and an inverse
//! costs as much as three hundred multiplications. Carrying the
//! denominator along and dividing once at the end turns a thousand
//! inversions into one.
//!
//! Both curves have a = -3, which is not an accident: it makes the
//! doubling formula shorter by two multiplications, and every curve NIST
//! standardised was chosen that way. So one set of formulas serves both,
//! and the only difference between the curves here is the numbers.
//!
//! Verification only. Signing needs a random value per signature that
//! must never repeat or be guessable - reusing one hands over the
//! private key, which is how Sony lost the PlayStation 3's - and this
//! has no reason to sign anything.
//!
//! The parameters were not transcribed and trusted. They were checked:
//! that the generator satisfies the curve equation, and that multiplying
//! it by the group order gives the point at infinity. A mistyped digit
//! fails both.

use crate::bigint::{self, Modulus};
use alloc::boxed::Box;
use alloc::vec;

include!("curves.rs.part");

/// Limbs enough for P-384, which is the wider of the two.
const L: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
}

impl Curve {
    pub fn width(&self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
        }
    }

    fn field_bytes(&self) -> &'static [u8] {
        match self {
            Curve::P256 => &P256_P,
            Curve::P384 => &P384_P,
        }
    }

    fn order_bytes(&self) -> &'static [u8] {
        match self {
            Curve::P256 => &P256_N,
            Curve::P384 => &P384_N,
        }
    }

    fn b_bytes(&self) -> &'static [u8] {
        match self {
            Curve::P256 => &P256_B,
            Curve::P384 => &P384_B,
        }
    }

    fn generator_bytes(&self) -> (&'static [u8], &'static [u8]) {
        match self {
            Curve::P256 => (&P256_GX, &P256_GY),
            Curve::P384 => (&P384_GX, &P384_GY),
        }
    }
}

/// A point in Jacobian coordinates, with every value in the Montgomery
/// domain of the field. Z = 0 is the point at infinity, which is the one
/// point with no affine form and the reason that encoding is used.
#[derive(Clone, Copy)]
struct Jacobian {
    x: [u32; L],
    y: [u32; L],
    z: [u32; L],
}

impl Jacobian {
    fn infinity() -> Jacobian {
        Jacobian { x: [0; L], y: [0; L], z: [0; L] }
    }

    fn is_infinity(&self, length: usize) -> bool {
        bigint::zero(&self.z, length)
    }
}

/// Everything one curve needs, worked out once per verification.
struct Ground {
    field: Box<Modulus>,
    order: Box<Modulus>,
    length: usize,
    width: usize,
    generator: Jacobian,
}

fn multiply(out: &mut [u32], a: &[u32], b: &[u32], m: &Modulus) {
    bigint::mont_mul(out, a, b, m);
}

fn square(out: &mut [u32], a: &[u32], m: &Modulus) {
    bigint::mont_mul(out, a, a, m);
}

/// Doubles a point. The a = -3 formula, which both curves allow.
fn double(point: &Jacobian, m: &Modulus) -> Jacobian {
    let mut delta = [0u32; L];
    let mut gamma = [0u32; L];
    let mut beta = [0u32; L];
    let mut alpha = [0u32; L];
    let mut scratch = [0u32; L];
    let mut other = [0u32; L];
    let mut result = Jacobian::infinity();

    square(&mut delta, &point.z, m); // Z^2
    square(&mut gamma, &point.y, m); // Y^2
    multiply(&mut beta, &point.x, &gamma, m); // X*Y^2

    // alpha = 3*(X - Z^2)*(X + Z^2), which is 3*X^2 - 3*Z^4 - the a = -3
    // part, written as a difference of squares so it costs one multiply
    // instead of two.
    bigint::mod_sub(&mut scratch, &point.x, &delta, m);
    bigint::mod_add(&mut other, &point.x, &delta, m);
    let mut product = [0u32; L];
    multiply(&mut product, &scratch, &other, m);
    bigint::mod_add(&mut alpha, &product, &product, m);
    let doubled = alpha;
    bigint::mod_add(&mut alpha, &doubled, &product, m);

    // X3 = alpha^2 - 8*beta
    let mut eight_beta = [0u32; L];
    bigint::mod_add(&mut eight_beta, &beta, &beta, m);
    let twice = eight_beta;
    bigint::mod_add(&mut eight_beta, &twice, &twice, m);
    let four = eight_beta;
    bigint::mod_add(&mut eight_beta, &four, &four, m);
    square(&mut scratch, &alpha, m);
    bigint::mod_sub(&mut result.x, &scratch, &eight_beta, m);

    // Z3 = (Y + Z)^2 - gamma - delta, which is 2*Y*Z without a multiply.
    bigint::mod_add(&mut scratch, &point.y, &point.z, m);
    square(&mut other, &scratch, m);
    bigint::mod_sub(&mut scratch, &other, &gamma, m);
    bigint::mod_sub(&mut result.z, &scratch, &delta, m);

    // Y3 = alpha*(4*beta - X3) - 8*gamma^2
    bigint::mod_sub(&mut scratch, &four, &result.x, m);
    multiply(&mut other, &alpha, &scratch, m);
    let mut gamma_squared = [0u32; L];
    square(&mut gamma_squared, &gamma, m);
    let mut eight = [0u32; L];
    bigint::mod_add(&mut eight, &gamma_squared, &gamma_squared, m);
    let twice = eight;
    bigint::mod_add(&mut eight, &twice, &twice, m);
    let four_gamma = eight;
    bigint::mod_add(&mut eight, &four_gamma, &four_gamma, m);
    bigint::mod_sub(&mut result.y, &other, &eight, m);
    result
}

/// Adds two points.
fn add(p: &Jacobian, q: &Jacobian, m: &Modulus) -> Jacobian {
    let n = m.length;
    if p.is_infinity(n) {
        return *q;
    }
    if q.is_infinity(n) {
        return *p;
    }

    let mut z1z1 = [0u32; L];
    let mut z2z2 = [0u32; L];
    square(&mut z1z1, &p.z, m);
    square(&mut z2z2, &q.z, m);

    let mut u1 = [0u32; L];
    let mut u2 = [0u32; L];
    multiply(&mut u1, &p.x, &z2z2, m);
    multiply(&mut u2, &q.x, &z1z1, m);

    let mut s1 = [0u32; L];
    let mut s2 = [0u32; L];
    let mut scratch = [0u32; L];
    multiply(&mut scratch, &q.z, &z2z2, m);
    multiply(&mut s1, &p.y, &scratch, m);
    multiply(&mut scratch, &p.z, &z1z1, m);
    multiply(&mut s2, &q.y, &scratch, m);

    let mut h = [0u32; L];
    bigint::mod_sub(&mut h, &u2, &u1, m);
    let mut r = [0u32; L];
    bigint::mod_sub(&mut scratch, &s2, &s1, m);
    bigint::mod_add(&mut r, &scratch, &scratch, m);

    // The two points had the same x. Either they are the same point, in
    // which case the formula below divides by zero and doubling is the
    // right answer, or they are a point and its negative, whose sum is
    // infinity. Getting this wrong gives an answer rather than a crash,
    // which is why it is checked rather than assumed not to happen.
    if bigint::zero(&h, n) {
        if bigint::zero(&r, n) {
            return double(p, m);
        }
        return Jacobian::infinity();
    }

    let mut i = [0u32; L];
    bigint::mod_add(&mut scratch, &h, &h, m);
    square(&mut i, &scratch, m);
    let mut j = [0u32; L];
    multiply(&mut j, &h, &i, m);
    let mut v = [0u32; L];
    multiply(&mut v, &u1, &i, m);

    let mut result = Jacobian::infinity();
    // X3 = r^2 - J - 2V
    square(&mut scratch, &r, m);
    let mut temporary = [0u32; L];
    bigint::mod_sub(&mut temporary, &scratch, &j, m);
    bigint::mod_add(&mut scratch, &v, &v, m);
    bigint::mod_sub(&mut result.x, &temporary, &scratch, m);

    // Y3 = r*(V - X3) - 2*S1*J
    bigint::mod_sub(&mut scratch, &v, &result.x, m);
    multiply(&mut temporary, &r, &scratch, m);
    multiply(&mut scratch, &s1, &j, m);
    let once = scratch;
    bigint::mod_add(&mut scratch, &once, &once, m);
    bigint::mod_sub(&mut result.y, &temporary, &scratch, m);

    // Z3 = ((Z1 + Z2)^2 - Z1Z1 - Z2Z2) * H
    bigint::mod_add(&mut scratch, &p.z, &q.z, m);
    square(&mut temporary, &scratch, m);
    bigint::mod_sub(&mut scratch, &temporary, &z1z1, m);
    bigint::mod_sub(&mut temporary, &scratch, &z2z2, m);
    multiply(&mut result.z, &temporary, &h, m);

    result
}

/// scalar * point, by doubling and adding down the bits.
///
/// Not constant-time, and does not need to be: both scalars here come
/// from the signature and the message, which the attacker already has.
/// The same loop used for signing would leak the private key.
fn scale(point: &Jacobian, scalar: &[u32], bits: usize, m: &Modulus) -> Jacobian {
    let mut accumulator = Jacobian::infinity();
    let mut started = false;
    for index in (0..bits).rev() {
        if started {
            accumulator = double(&accumulator, m);
        }
        let limb = index / 32;
        if limb < scalar.len() && (scalar[limb] >> (index % 32)) & 1 == 1 {
            if started {
                accumulator = add(&accumulator, point, m);
            } else {
                accumulator = *point;
                started = true;
            }
        }
    }
    accumulator
}

/// Builds the constants for a curve.
fn ground(curve: Curve) -> Option<Ground> {
    let field = Box::new(Modulus::from_bytes(curve.field_bytes())?);
    let order = Box::new(Modulus::from_bytes(curve.order_bytes())?);
    let length = field.length;
    if length > L || order.length != length {
        return None;
    }

    let (gx, gy) = curve.generator_bytes();
    let mut x = [0u32; bigint::MAX];
    let mut y = [0u32; bigint::MAX];
    bigint::limbs_from_bytes(gx, &mut x)?;
    bigint::limbs_from_bytes(gy, &mut y)?;

    let mut generator = Jacobian::infinity();
    bigint::to_mont(&mut generator.x, &x, &field);
    bigint::to_mont(&mut generator.y, &y, &field);
    // Z = 1, which in the Montgomery domain is R mod p.
    let mut one = [0u32; bigint::MAX];
    one[0] = 1;
    bigint::to_mont(&mut generator.z, &one, &field);

    Some(Ground {
        field,
        order,
        length,
        width: curve.width(),
        generator,
    })
}

/// Takes an uncompressed public point - 0x04 followed by both
/// coordinates - and checks it is actually on the curve.
///
/// Checking matters. A point that is not on the curve lies on some other
/// curve, usually one with a much smaller group, and feeding one to a
/// verifier or a key exchange is a real attack with a name. It costs one
/// squaring and two multiplications to refuse.
fn public_point(ground: &Ground, curve: Curve, encoded: &[u8]) -> Option<Jacobian> {
    let width = ground.width;
    if encoded.len() != 1 + 2 * width || encoded[0] != 0x04 {
        return None;
    }
    let m = &ground.field;
    let mut x = [0u32; bigint::MAX];
    let mut y = [0u32; bigint::MAX];
    let used_x = bigint::limbs_from_bytes(&encoded[1..1 + width], &mut x)?;
    let used_y = bigint::limbs_from_bytes(&encoded[1 + width..], &mut y)?;
    if used_x > ground.length || used_y > ground.length {
        return None;
    }
    // Both coordinates must already be reduced.
    let mut reduced_x = [0u32; L];
    let mut reduced_y = [0u32; L];
    reduced_x[..ground.length].copy_from_slice(&x[..ground.length]);
    reduced_y[..ground.length].copy_from_slice(&y[..ground.length]);
    if at_least(&reduced_x[..ground.length], &m.limbs[..ground.length])
        || at_least(&reduced_y[..ground.length], &m.limbs[..ground.length])
    {
        return None;
    }

    let mut point = Jacobian::infinity();
    bigint::to_mont(&mut point.x, &x, m);
    bigint::to_mont(&mut point.y, &y, m);
    let mut one = [0u32; bigint::MAX];
    one[0] = 1;
    bigint::to_mont(&mut point.z, &one, m);

    // y^2 == x^3 - 3x + b
    let mut left = [0u32; L];
    square(&mut left, &point.y, m);
    let mut cube = [0u32; L];
    square(&mut cube, &point.x, m);
    let squared = cube;
    multiply(&mut cube, &squared, &point.x, m);
    let mut three_x = [0u32; L];
    bigint::mod_add(&mut three_x, &point.x, &point.x, m);
    let twice = three_x;
    bigint::mod_add(&mut three_x, &twice, &point.x, m);
    let mut b_plain = [0u32; bigint::MAX];
    bigint::limbs_from_bytes(curve.b_bytes(), &mut b_plain)?;
    let mut b = [0u32; L];
    bigint::to_mont(&mut b, &b_plain, m);
    let mut right = [0u32; L];
    bigint::mod_sub(&mut right, &cube, &three_x, m);
    let without_b = right;
    bigint::mod_add(&mut right, &without_b, &b, m);

    if !bigint::same(&left, &right, ground.length) {
        return None;
    }
    Some(point)
}

fn at_least(a: &[u32], b: &[u32]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

/// a * b mod m, for plain numbers.
///
/// mont_mul(a*R, b) is a*b, so converting one side in is enough and
/// nothing has to come back out.
fn mod_mul(out: &mut [u32], a: &[u32], b: &[u32], m: &Modulus) {
    let mut converted = vec![0u32; bigint::MAX];
    bigint::to_mont(&mut converted, a, m);
    bigint::mont_mul(out, &converted, b, m);
}

/// Verifies a signature.
///
/// `signature` is the DER SEQUENCE of r and s that both X.509 and TLS
/// carry. `digest` is the hash of whatever was signed.
pub fn verify(curve: Curve, public: &[u8], digest: &[u8], signature: &[u8]) -> bool {
    let Some(ground) = ground(curve) else {
        return false;
    };
    let Some(point) = public_point(&ground, curve, public) else {
        return false;
    };

    // r and s, out of the DER.
    let mut reader = crate::asn1::Reader::new(signature);
    let Some(mut pair) = reader.sequence() else {
        return false;
    };
    if !reader.done() {
        return false;
    }
    let (Some(r_body), Some(s_body)) = (pair.expect(crate::asn1::INTEGER),
                                        pair.expect(crate::asn1::INTEGER)) else {
        return false;
    };
    if !pair.done() {
        return false;
    }
    let (Some(r_bytes), Some(s_bytes)) = (crate::asn1::unsigned(r_body),
                                          crate::asn1::unsigned(s_body)) else {
        return false;
    };

    let n = &ground.order;
    let length = ground.length;
    let mut r = [0u32; bigint::MAX];
    let mut s = [0u32; bigint::MAX];
    let (Some(used_r), Some(used_s)) = (bigint::limbs_from_bytes(r_bytes, &mut r),
                                        bigint::limbs_from_bytes(s_bytes, &mut s)) else {
        return false;
    };
    // Both must be in [1, n-1]. Zero is the degenerate case that makes
    // the arithmetic below meaningless, and a value at or above n is a
    // second encoding of a smaller one.
    if used_r > length || used_s > length {
        return false;
    }
    if bigint::zero(&r, length) || bigint::zero(&s, length) {
        return false;
    }
    if at_least(&r[..length], &n.limbs[..length]) || at_least(&s[..length], &n.limbs[..length]) {
        return false;
    }

    // The hash as a number: its leftmost bits, as many as the group
    // order has, reduced. Both curve orders are a whole number of bytes
    // wide, so this is a truncation and not a shift.
    let take = digest.len().min(ground.width);
    let mut e = [0u32; bigint::MAX];
    bigint::reduce_bytes(&mut e, &digest[..take], n);

    // w = s^-1, u1 = e*w, u2 = r*w, all modulo the group order.
    let mut w = [0u32; bigint::MAX];
    if !bigint::mod_inverse(&mut w, &s, n) {
        return false;
    }
    let mut u1 = [0u32; bigint::MAX];
    let mut u2 = [0u32; bigint::MAX];
    mod_mul(&mut u1, &e, &w, n);
    mod_mul(&mut u2, &r, &w, n);

    // R = u1*G + u2*Q
    let field = &ground.field;
    let bits = n.bits();
    let first = scale(&ground.generator, &u1, bits, field);
    let second = scale(&point, &u2, bits, field);
    let sum = add(&first, &second, field);
    if sum.is_infinity(length) {
        return false;
    }

    // Back to affine: x = X / Z^2. The one inversion in the whole
    // operation, which is the point of Jacobian coordinates.
    let mut z_squared = [0u32; L];
    square(&mut z_squared, &sum.z, field);
    let mut plain = [0u32; bigint::MAX];
    bigint::from_mont(&mut plain, &z_squared, field);
    let mut inverse = [0u32; bigint::MAX];
    if !bigint::mod_inverse(&mut inverse, &plain, field) {
        return false;
    }
    let mut inverse_mont = [0u32; L];
    bigint::to_mont(&mut inverse_mont, &inverse, field);
    let mut x_mont = [0u32; L];
    multiply(&mut x_mont, &sum.x, &inverse_mont, field);
    let mut x = [0u32; bigint::MAX];
    bigint::from_mont(&mut x, &x_mont, field);

    // And the comparison: x, reduced modulo the group order, against r.
    // The reduction matters - x lives modulo the field prime and r lives
    // modulo the group order, and the two are close but not equal, so a
    // small fraction of honest signatures fail without it.
    let mut as_bytes = [0u8; 48];
    bigint::bytes_from_limbs(&x[..length], &mut as_bytes[..ground.width]);
    let mut v = [0u32; bigint::MAX];
    bigint::reduce_bytes(&mut v, &as_bytes[..ground.width], n);

    bigint::same(&v, &r, length)
}

/// Checks both curves against signatures made elsewhere, and against the
/// same signatures with a bit changed - because a verifier that returns
/// true for everything passes a test that only ever feeds it good input.
pub fn signatures_agree() -> bool {
    for &(curve, public, digest, signature) in crate::ecdsa_vectors::ALL {
        if !verify(curve, public, digest, signature) {
            return false;
        }
        // The same signature against a different message.
        let mut broken_digest = alloc::vec::Vec::from(digest);
        broken_digest[0] ^= 0x01;
        if verify(curve, public, &broken_digest, signature) {
            return false;
        }
        // The same message with a bit flipped in the signature. The last
        // byte is part of s, so this changes the number rather than the
        // encoding.
        let mut broken_signature = alloc::vec::Vec::from(signature);
        let last = broken_signature.len() - 1;
        broken_signature[last] ^= 0x01;
        if verify(curve, public, digest, &broken_signature) {
            return false;
        }
        // And a public key that is not on the curve at all.
        let mut broken_key = alloc::vec::Vec::from(public);
        broken_key[1] ^= 0x01;
        if verify(curve, &broken_key, digest, signature) {
            return false;
        }
    }
    true
}
