//! Arithmetic on numbers too big for a register.
//!
//! RSA needs numbers of four thousand bits raised to a power, modulo
//! another one. The elliptic curves need the same machinery at a quarter
//! of the size. Both are here rather than written twice.
//!
//! Numbers are arrays of 32-bit limbs, least significant first, with a
//! length carried alongside. 32 bits rather than 64 because every
//! multiply needs twice the width to hold its result, and `u64` is the
//! widest thing that is one instruction - a 64-bit limb would need
//! 128-bit intermediates, which the compiler will produce but not as
//! cheaply as it looks.
//!
//! Everything modular goes through Montgomery's method. The naive way to
//! reduce a product modulo m is to divide by m, and division of big
//! numbers is far and away the most error-prone thing in this file.
//! Montgomery replaces it with a multiply and a shift, by keeping every
//! number multiplied by a constant R chosen as a power of the limb base,
//! so that dividing by R is dropping limbs off the end. The cost is
//! converting in and out; the gain is that no big division is written
//! anywhere here, including for the one value that would otherwise need
//! it - R squared modulo m, which is reached by doubling.
//!
//! Nothing here is constant-time, and nothing here needs to be: every
//! number it touches is public. A signature, a public key and a hash are
//! all things the attacker already has. Private-key operations are not
//! implemented and this would be the wrong code for them.

/// The widest modulus supported: 4096 bits, which is the largest key in
/// any root certificate in common use.
pub const MAX: usize = 128;

/// a += b, returning the carry out. Both must be the same length.
fn add_into(a: &mut [u32], b: &[u32]) -> u32 {
    let mut carry = 0u64;
    for i in 0..a.len() {
        let sum = a[i] as u64 + b[i] as u64 + carry;
        a[i] = sum as u32;
        carry = sum >> 32;
    }
    carry as u32
}

/// a -= b, returning the borrow out.
fn sub_into(a: &mut [u32], b: &[u32]) -> u32 {
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let diff = a[i] as i64 - b[i] as i64 - borrow;
        a[i] = diff as u32;
        borrow = if diff < 0 { 1 } else { 0 };
    }
    borrow as u32
}

/// True when a >= b.
fn at_least(a: &[u32], b: &[u32]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn is_zero(a: &[u32]) -> bool {
    a.iter().all(|&limb| limb == 0)
}

/// -m^-1 mod 2^32, the constant Montgomery reduction needs.
///
/// Found by Newton's method on the 2-adic inverse: each step doubles the
/// number of correct bits, so five steps from a 1-bit seed covers 32.
/// Only defined for an odd modulus, which every one here is - both RSA
/// moduli and curve primes.
fn inverse_of_limb(m0: u32) -> u32 {
    let mut inverse: u32 = 1;
    for _ in 0..5 {
        inverse = inverse.wrapping_mul(2u32.wrapping_sub(m0.wrapping_mul(inverse)));
    }
    inverse.wrapping_neg()
}

/// The per-modulus constants, worked out once.
#[derive(Clone)]
pub struct Modulus {
    pub limbs: [u32; MAX],
    pub length: usize,
    n0: u32,
    /// R squared modulo m, for converting a plain number into the
    /// Montgomery domain.
    rr: [u32; MAX],
}

impl Modulus {
    /// Takes a modulus from big-endian bytes, as every certificate
    /// carries it. Rejects an even or zero modulus, since the inverse
    /// Montgomery needs does not exist for one.
    pub fn from_bytes(bytes: &[u8]) -> Option<Modulus> {
        let mut limbs = [0u32; MAX];
        let length = limbs_from_bytes(bytes, &mut limbs)?;
        if length == 0 || limbs[0] & 1 == 0 {
            return None;
        }
        let n0 = inverse_of_limb(limbs[0]);

        // R^2 mod m, by doubling 1 up through 2^(64*32*length). Doubling
        // and conditionally subtracting is the whole of it - which is
        // the reason there is no big division in this file.
        let mut rr = [0u32; MAX];
        rr[0] = 1;
        let m = limbs;
        for _ in 0..(64 * length) {
            let mut carry = 0u32;
            for limb in rr[..length].iter_mut() {
                let next = *limb >> 31;
                *limb = (*limb << 1) | carry;
                carry = next;
            }
            // A carry out means the value is above R and so certainly
            // above m, whatever the comparison of the low limbs says.
            if carry != 0 || at_least(&rr[..length], &m[..length]) {
                sub_into(&mut rr[..length], &m[..length]);
            }
        }

        Some(Modulus { limbs, length, n0, rr })
    }

    pub fn bytes(&self) -> usize {
        let mut top = self.length * 4;
        while top > 0 {
            let limb = self.limbs[(top - 1) / 4];
            if (limb >> (8 * ((top - 1) % 4))) & 0xFF != 0 {
                break;
            }
            top -= 1;
        }
        top
    }

    pub fn bits(&self) -> usize {
        for i in (0..self.length).rev() {
            if self.limbs[i] != 0 {
                return i * 32 + (32 - self.limbs[i].leading_zeros() as usize);
            }
        }
        0
    }
}

/// Big-endian bytes to limbs. Returns the limb count, or None if the
/// number does not fit.
pub fn limbs_from_bytes(bytes: &[u8], into: &mut [u32; MAX]) -> Option<usize> {
    let mut trimmed = bytes;
    while !trimmed.is_empty() && trimmed[0] == 0 {
        trimmed = &trimmed[1..];
    }
    if trimmed.len() > MAX * 4 {
        return None;
    }
    *into = [0u32; MAX];
    for (index, &byte) in trimmed.iter().rev().enumerate() {
        into[index / 4] |= (byte as u32) << (8 * (index % 4));
    }
    Some((trimmed.len() + 3) / 4)
}

/// Limbs back to big-endian bytes, left-padded to fill the slice.
pub fn bytes_from_limbs(limbs: &[u32], into: &mut [u8]) {
    for byte in into.iter_mut() {
        *byte = 0;
    }
    let total = into.len();
    for index in 0..total {
        let position = total - 1 - index;
        let limb = index / 4;
        if limb >= limbs.len() {
            break;
        }
        into[position] = (limbs[limb] >> (8 * (index % 4))) as u8;
    }
}

/// out = a * b * R^-1 mod m, which is the Montgomery product.
///
/// Koç's coarsely integrated operand scanning: one pass that multiplies
/// in a limb of b and immediately reduces away a limb at the bottom, so
/// the running total never grows beyond the modulus by more than two
/// limbs. Written as the loop it is rather than split up, because every
/// published version of this that was split up for clarity has had a
/// carry bug in it somewhere.
pub fn mont_mul(out: &mut [u32], a: &[u32], b: &[u32], m: &Modulus) {
    let n = m.length;
    let mut t = [0u32; MAX + 2];

    for i in 0..n {
        // t += a * b[i]
        let mut carry = 0u64;
        let multiplier = b[i] as u64;
        for j in 0..n {
            let product = t[j] as u64 + a[j] as u64 * multiplier + carry;
            t[j] = product as u32;
            carry = product >> 32;
        }
        let sum = t[n] as u64 + carry;
        t[n] = sum as u32;
        t[n + 1] = (sum >> 32) as u32;

        // Add whatever multiple of m makes the bottom limb zero, then
        // shift it off. That is the reduction, and it is exact because
        // n0 was chosen so that this product's low limb cancels t[0].
        let factor = (t[0] as u64 * m.n0 as u64) as u32 as u64;
        let product = t[0] as u64 + factor * m.limbs[0] as u64;
        let mut carry = product >> 32;
        for j in 1..n {
            let product = t[j] as u64 + factor * m.limbs[j] as u64 + carry;
            t[j - 1] = product as u32;
            carry = product >> 32;
        }
        let sum = t[n] as u64 + carry;
        t[n - 1] = sum as u32;
        t[n] = t[n + 1] + (sum >> 32) as u32;
    }

    // The result is below 2m but may not be below m.
    if t[n] != 0 || at_least(&t[..n], &m.limbs[..n]) {
        sub_into(&mut t[..n], &m.limbs[..n]);
    }
    out[..n].copy_from_slice(&t[..n]);
}

/// out = a * R mod m - into the Montgomery domain.
pub fn to_mont(out: &mut [u32], a: &[u32], m: &Modulus) {
    // Borrowed, not copied: `let rr = m.rr` would put 512 bytes on the
    // stack every time, and this is called from inside the exponent loop.
    mont_mul(out, a, &m.rr[..m.length], m);
}

/// out = a * R^-1 mod m - back out of it.
pub fn from_mont(out: &mut [u32], a: &[u32], m: &Modulus) {
    // At most the longest number there is room for, 4096 bits.
    let mut one = alloc::vec![0u32; m.length];
    one[0] = 1;
    mont_mul(out, a, &one, m);
}

pub fn mod_add(out: &mut [u32], a: &[u32], b: &[u32], m: &Modulus) {
    let n = m.length;
    out[..n].copy_from_slice(&a[..n]);
    let carry = add_into(&mut out[..n], &b[..n]);
    if carry != 0 || at_least(&out[..n], &m.limbs[..n]) {
        sub_into(&mut out[..n], &m.limbs[..n]);
    }
}

pub fn mod_sub(out: &mut [u32], a: &[u32], b: &[u32], m: &Modulus) {
    let n = m.length;
    out[..n].copy_from_slice(&a[..n]);
    let borrow = sub_into(&mut out[..n], &b[..n]);
    if borrow != 0 {
        add_into(&mut out[..n], &m.limbs[..n]);
    }
}

/// out = base^exponent mod m, with base and exponent as big-endian
/// bytes. Square and multiply, left to right, in the Montgomery domain.
pub fn mod_exp_bytes(out: &mut [u32; MAX], base: &[u8], exponent: &[u8], m: &Modulus) -> bool {
    let mut b = [0u32; MAX];
    let Some(used) = limbs_from_bytes(base, &mut b) else {
        return false;
    };
    // A base at or above the modulus is not an error in arithmetic but
    // is one in every protocol that uses this, so it is refused rather
    // than silently reduced. The length is checked too: a base wider
    // than the modulus would compare equal on its low limbs and be
    // quietly truncated, which is the kind of wrong that still returns a
    // number of the right size.
    if used > m.length || at_least(&b[..m.length], &m.limbs[..m.length]) {
        return false;
    }

    // These live in the heap rather than on the stack. A kernel thread
    // gets a stack measured in tens of kilobytes and four 4096-bit
    // numbers is two of them; a stack that overflows here would do it
    // silently, since these stacks have no guard page.
    let mut room = alloc::vec![0u32; MAX * 4];
    let (accumulator, rest) = room.split_at_mut(MAX);
    let (base_mont, rest) = rest.split_at_mut(MAX);
    let (one, scratch) = rest.split_at_mut(MAX);
    to_mont(base_mont, &b, m);
    // One, in the Montgomery domain, is R mod m.
    one[0] = 1;
    to_mont(accumulator, one, m);

    let mut started = false;
    for &byte in exponent {
        for bit in (0..8).rev() {
            if started {
                mont_mul(scratch, accumulator, accumulator, m);
                accumulator.copy_from_slice(scratch);
            }
            if byte >> bit & 1 == 1 {
                if started {
                    mont_mul(scratch, accumulator, base_mont, m);
                    accumulator.copy_from_slice(scratch);
                } else {
                    accumulator.copy_from_slice(base_mont);
                    started = true;
                }
            }
        }
    }
    if !started {
        // An exponent of zero. Every protocol here would be broken by
        // one, so it is refused rather than answered with 1.
        return false;
    }

    from_mont(out, accumulator, m);
    true
}

/// out = a^-1 mod m, by Fermat's little theorem: a^(m-2) for prime m.
/// Only valid for a prime modulus, which is what both curve orders and
/// curve fields are. Returns false if a is zero, which has no inverse.
pub fn mod_inverse(out: &mut [u32], a: &[u32], m: &Modulus) -> bool {
    if is_zero(&a[..m.length]) {
        return false;
    }
    let width = m.length * 4;
    // At most the same, in bytes.
    let mut exponent = alloc::vec![0u8; width];
    bytes_from_limbs(&m.limbs[..m.length], &mut exponent);
    // m - 2. The low byte cannot borrow, since every modulus here is odd.
    exponent[width - 1] -= 2;

    let mut room = alloc::vec![0u32; MAX * 4];
    let (a_mont, rest) = room.split_at_mut(MAX);
    let (accumulator, rest) = rest.split_at_mut(MAX);
    let (one, scratch) = rest.split_at_mut(MAX);
    to_mont(a_mont, a, m);
    one[0] = 1;
    to_mont(accumulator, one, m);

    let mut started = false;
    for &byte in exponent.iter() {
        for bit in (0..8).rev() {
            if started {
                mont_mul(scratch, accumulator, accumulator, m);
                accumulator.copy_from_slice(scratch);
            }
            if byte >> bit & 1 == 1 {
                if started {
                    mont_mul(scratch, accumulator, a_mont, m);
                    accumulator.copy_from_slice(scratch);
                } else {
                    accumulator.copy_from_slice(a_mont);
                    started = true;
                }
            }
        }
    }
    from_mont(out, accumulator, m);
    true
}

/// Reduces a big-endian number modulo m, where the number may be wider
/// than m. Used for turning a hash into a scalar: ECDSA takes the
/// leftmost bits of the hash and reduces them modulo the group order.
pub fn reduce_bytes(out: &mut [u32; MAX], bytes: &[u8], m: &Modulus) {
    *out = [0u32; MAX];
    let n = m.length;
    let mut scratch = [0u32; MAX];
    for &byte in bytes {
        // out = out * 256 + byte, reduced as it goes, so nothing ever
        // needs to be wider than the modulus.
        for _ in 0..8 {
            scratch[..n].copy_from_slice(&out[..n]);
            mod_add(out, &scratch, &scratch, m);
        }
        let mut added = [0u32; MAX];
        added[0] = byte as u32;
        scratch[..n].copy_from_slice(&out[..n]);
        mod_add(out, &scratch, &added, m);
    }
}

/// Whether two numbers of the given length are equal.
pub fn same(a: &[u32], b: &[u32], length: usize) -> bool {
    a[..length] == b[..length]
}

pub fn zero(a: &[u32], length: usize) -> bool {
    is_zero(&a[..length])
}

/// Checks the arithmetic against numbers whose answers are known.
///
/// Every one of these is a case that has broken a big-number library
/// somewhere: a modulus of one limb, a product that carries all the way
/// through, an exponent with a run of zero bits, and the small-exponent
/// case RSA actually uses.
pub fn arithmetic_agrees() -> bool {
    // 2^10 mod 1000 = 24. Small enough to check by hand.
    let Some(m) = Modulus::from_bytes(&[0x03, 0xE7]) else {
        return false;
    }; // 999
    let mut out = [0u32; MAX];
    if !mod_exp_bytes(&mut out, &[2], &[10], &m) {
        return false;
    }
    if out[0] != 1024 % 999 {
        return false;
    }

    // 65537-th power modulo a prime, against a value computed elsewhere.
    // p = 2^61 - 1, base 3: 3^65537 mod p.
    let p: [u8; 8] = [0x1F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    let Some(m) = Modulus::from_bytes(&p) else {
        return false;
    };
    let mut out = [0u32; MAX];
    if !mod_exp_bytes(&mut out, &[3], &[0x01, 0x00, 0x01], &m) {
        return false;
    }
    let value = out[0] as u64 | (out[1] as u64) << 32;
    if value != 1_632_245_349_093_053_787 {
        return false;
    }

    // An inverse, checked by multiplying back to one.
    let mut three = [0u32; MAX];
    three[0] = 3;
    let mut inverse = [0u32; MAX];
    if !mod_inverse(&mut inverse, &three, &m) {
        return false;
    }
    let mut a_mont = [0u32; MAX];
    let mut b_mont = [0u32; MAX];
    to_mont(&mut a_mont, &three, &m);
    to_mont(&mut b_mont, &inverse, &m);
    let mut product_mont = [0u32; MAX];
    mont_mul(&mut product_mont, &a_mont, &b_mont, &m);
    let mut product = [0u32; MAX];
    from_mont(&mut product, &product_mont, &m);
    if product[0] != 1 || product[1] != 0 {
        return false;
    }

    // A modulus of 2048 bits, which is the size that matters, exercising
    // the carry path across sixty-four limbs. All-ones below the top
    // limb makes every add carry.
    let mut big = [0xFFu8; 256];
    big[0] = 0x80;
    big[255] = 0x8F; // odd, so the inverse exists
    let Some(m) = Modulus::from_bytes(&big) else {
        return false;
    };
    if m.length != 64 || m.bits() != 2048 {
        return false;
    }
    let mut out = [0u32; MAX];
    // x^2 for an x whose square is below the modulus comes back exactly.
    let mut root = [0u8; 100];
    root[99] = 0xFF;
    root[98] = 0xFF;
    if !mod_exp_bytes(&mut out, &root, &[2], &m) {
        return false;
    }
    // 65535^2 = 4294836225
    if out[0] != 4294836225u32 || out[1] != 0 {
        return false;
    }
    true
}
