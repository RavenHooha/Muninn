//! DER, which is how a certificate is written down.
//!
//! Everything in X.509 is a tag byte, a length, and that many bytes of
//! contents, nested. That is the whole format. The difficulty is not the
//! shape, it is that these bytes arrive from whoever is on the other end
//! of the connection, before anything has been verified, so a parser
//! that trusts a length field is a parser that can be told to read off
//! the end of the buffer by anyone who can answer a connection.
//!
//! So: nothing here indexes without checking, nothing slices with a
//! length that came out of the data without comparing it against what is
//! left, and every function returns an Option rather than panicking.
//! A kernel that panics on a bad certificate is a kernel that any web
//! server can halt.
//!
//! It is also strict about the encoding rather than permissive. DER
//! allows exactly one way to write each value, and the alternatives -
//! a length padded with leading zeros, a length in long form that would
//! fit in short form, an indefinite length - are all refused. Being
//! permissive here is how two implementations come to disagree about
//! what a signature covers, which is a real class of attack and not a
//! style preference.

pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTF8_STRING: u8 = 0x0C;
pub const PRINTABLE_STRING: u8 = 0x13;
pub const IA5_STRING: u8 = 0x16;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;

/// One tag-length-value, with both the contents and the bytes the whole
/// thing occupied. The second is needed because a signature is computed
/// over the encoded form of a structure, so it has to be kept exactly as
/// it arrived rather than re-encoded - re-encoding it is how a verifier
/// ends up checking a signature over something other than what was
/// signed.
#[derive(Clone, Copy)]
pub struct Element<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    pub whole: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, at: 0 }
    }

    pub fn done(&self) -> bool {
        self.at >= self.data.len()
    }

    pub fn left(&self) -> usize {
        self.data.len().saturating_sub(self.at)
    }

    /// The tag of the next element, without consuming it.
    pub fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }

    /// Reads the next element.
    pub fn element(&mut self) -> Option<Element<'a>> {
        let start = self.at;
        let tag = *self.data.get(self.at)?;
        // A tag number of 31 means the number continues into following
        // bytes. Nothing in X.509 uses one, so rather than implement it
        // and leave it untested, it is refused.
        if tag & 0x1F == 0x1F {
            return None;
        }
        self.at += 1;

        let first = *self.data.get(self.at)?;
        self.at += 1;
        let length = if first < 0x80 {
            first as usize
        } else {
            let count = (first & 0x7F) as usize;
            // 0x80 is the indefinite length, which BER allows and DER
            // does not.
            if count == 0 || count > 4 {
                return None;
            }
            let bytes = self.data.get(self.at..self.at + count)?;
            // Minimal encoding: no leading zero, and not a value that
            // would have fitted in the short form.
            if bytes[0] == 0 {
                return None;
            }
            let mut length = 0usize;
            for &byte in bytes {
                length = (length << 8) | byte as usize;
            }
            if length < 0x80 {
                return None;
            }
            self.at += count;
            length
        };

        let body = self.data.get(self.at..self.at + length)?;
        self.at += length;
        let whole = self.data.get(start..self.at)?;
        Some(Element { tag, body, whole })
    }

    /// Reads the next element and insists on its tag.
    pub fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        let saved = self.at;
        let element = self.element()?;
        if element.tag != tag {
            self.at = saved;
            return None;
        }
        Some(element.body)
    }

    /// Reads a SEQUENCE and returns a reader over its contents.
    pub fn sequence(&mut self) -> Option<Reader<'a>> {
        Some(Reader::new(self.expect(SEQUENCE)?))
    }

    /// Reads the element only if it has this tag; otherwise leaves the
    /// reader where it was. For the optional fields, of which X.509 has
    /// many.
    pub fn maybe(&mut self, tag: u8) -> Option<&'a [u8]> {
        if self.peek()? != tag {
            return None;
        }
        self.expect(tag)
    }

    /// Skips one element whatever it is.
    pub fn skip(&mut self) -> Option<()> {
        self.element()?;
        Some(())
    }
}

/// An INTEGER's contents as an unsigned number.
///
/// DER integers are signed and two's complement, so a number whose top
/// bit is set carries a leading zero byte to keep it positive. That zero
/// is stripped here. A genuinely negative integer - one whose first byte
/// has the top bit set - is refused, because every integer in a
/// certificate that this reads is a modulus, an exponent or a
/// coordinate, and none of those is ever negative.
pub fn unsigned(body: &[u8]) -> Option<&[u8]> {
    if body.is_empty() {
        return None;
    }
    if body[0] & 0x80 != 0 {
        return None;
    }
    // Minimal form: a leading zero is only allowed when the next byte
    // needs it.
    if body.len() > 1 && body[0] == 0 && body[1] & 0x80 == 0 {
        return None;
    }
    if body[0] == 0 {
        Some(&body[1..])
    } else {
        Some(body)
    }
}

/// A BIT STRING's bytes, insisting on a whole number of them.
///
/// The first byte says how many bits of the last byte are padding. Every
/// use of a bit string here - a public key, a signature - is a whole
/// number of bytes, so anything other than zero padding is wrong rather
/// than merely unusual.
pub fn bits(body: &[u8]) -> Option<&[u8]> {
    if body.is_empty() || body[0] != 0 {
        return None;
    }
    Some(&body[1..])
}

/// Compares an OID's contents against a known encoding.
pub fn is_oid(body: &[u8], known: &[u8]) -> bool {
    body == known
}

// The object identifiers this needs, as their encoded bytes rather than
// as dotted numbers. Encoded, because that is what is in the file and
// comparing bytes needs no decoder - and a decoder is another place for
// a length field to be believed.

/// 1.2.840.113549.1.1.1 - rsaEncryption
pub const RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
/// 1.2.840.113549.1.1.5 - sha1WithRSAEncryption
pub const RSA_SHA1: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x05];
/// 1.2.840.113549.1.1.11 - sha256WithRSAEncryption
pub const RSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
/// 1.2.840.113549.1.1.12 - sha384WithRSAEncryption
pub const RSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C];
/// 1.2.840.113549.1.1.13 - sha512WithRSAEncryption
pub const RSA_SHA512: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0D];
/// 1.2.840.113549.1.1.10 - RSASSA-PSS
pub const RSA_PSS: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0A];
/// 1.2.840.113549.1.1.8 - MGF1
pub const MGF1: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x08];

/// 1.2.840.10045.2.1 - id-ecPublicKey
pub const EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
/// 1.2.840.10045.3.1.7 - prime256v1, which is P-256
pub const P256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
/// 1.3.132.0.34 - secp384r1, which is P-384
pub const P384: &[u8] = &[0x2B, 0x81, 0x04, 0x00, 0x22];
/// 1.2.840.10045.4.3.2 - ecdsa-with-SHA256
pub const ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
/// 1.2.840.10045.4.3.3 - ecdsa-with-SHA384
pub const ECDSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03];
/// 1.2.840.10045.4.3.4 - ecdsa-with-SHA512
pub const ECDSA_SHA512: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x04];

/// 2.16.840.1.101.3.4.2.1 - SHA-256
pub const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
/// 2.16.840.1.101.3.4.2.2 - SHA-384
pub const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
/// 2.16.840.1.101.3.4.2.3 - SHA-512
pub const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

/// 2.5.29.15 - keyUsage
pub const KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
/// 2.5.29.17 - subjectAltName
pub const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1D, 0x11];
/// 2.5.29.19 - basicConstraints
pub const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
/// 2.5.29.37 - extKeyUsage
pub const EXT_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
/// 1.3.6.1.5.5.7.3.1 - id-kp-serverAuth
pub const SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
/// 2.5.4.3 - commonName
pub const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];

/// Parses a UTCTime or GeneralizedTime into seconds since 1970.
///
/// UTCTime is "YYMMDDHHMMSSZ" and GeneralizedTime is the same with four
/// digits of year. The two-digit year is resolved the way RFC 5280 says
/// to: 50 and above is 1900s, below is 2000s. Only the Z form is
/// accepted - an offset from UTC is legal in the format and forbidden in
/// certificates, and accepting one means a validity window that two
/// implementations read differently.
pub fn time(tag: u8, body: &[u8]) -> Option<u64> {
    let digits_needed = match tag {
        UTC_TIME => 12,
        GENERALIZED_TIME => 14,
        _ => return None,
    };
    if body.len() != digits_needed + 1 || body[digits_needed] != b'Z' {
        return None;
    }
    for &byte in &body[..digits_needed] {
        if !byte.is_ascii_digit() {
            return None;
        }
    }
    let number = |at: usize, count: usize| -> i64 {
        let mut value = 0i64;
        for index in at..at + count {
            value = value * 10 + (body[index] - b'0') as i64;
        }
        value
    };

    let (year, rest) = if tag == UTC_TIME {
        let two = number(0, 2);
        (if two >= 50 { 1900 + two } else { 2000 + two }, 2)
    } else {
        (number(0, 4), 4)
    };
    let month = number(rest, 2);
    let day = number(rest + 2, 2);
    let hour = number(rest + 4, 2);
    let minute = number(rest + 6, 2);
    let second = number(rest + 8, 2);

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = crate::clock::days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some((days * 86400 + hour * 3600 + minute * 60 + second) as u64)
}

/// Checks the reader against encodings whose answers are known, and
/// against malformed ones that must be refused rather than believed.
pub fn parsing_agrees() -> bool {
    // A sequence holding an integer and an OID.
    let good = [
        0x30, 0x0D, // SEQUENCE, 13 bytes
        0x02, 0x02, 0x01, 0x00, // INTEGER 256
        0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, // id-ecPublicKey
    ];
    let mut reader = Reader::new(&good);
    let Some(mut inner) = reader.sequence() else {
        return false;
    };
    let Some(number) = inner.expect(INTEGER) else {
        return false;
    };
    if unsigned(number) != Some(&[0x01, 0x00][..]) {
        return false;
    }
    let Some(oid) = inner.expect(OID) else {
        return false;
    };
    if !is_oid(oid, EC_PUBLIC_KEY) || !inner.done() {
        return false;
    }

    // A length that runs off the end must be refused, not read.
    let overrun = [0x30, 0x7F, 0x02, 0x01, 0x01];
    if Reader::new(&overrun).sequence().is_some() {
        return false;
    }

    // An indefinite length is BER and not DER.
    let indefinite = [0x30, 0x80, 0x02, 0x01, 0x01, 0x00, 0x00];
    if Reader::new(&indefinite).sequence().is_some() {
        return false;
    }

    // A long-form length that would have fitted in short form.
    let padded = [0x30, 0x81, 0x03, 0x02, 0x01, 0x01];
    if Reader::new(&padded).sequence().is_some() {
        return false;
    }

    // A long-form length with a leading zero byte.
    let leading = [0x30, 0x82, 0x00, 0x03, 0x02, 0x01, 0x01];
    if Reader::new(&leading).sequence().is_some() {
        return false;
    }

    // An empty input.
    if Reader::new(&[]).element().is_some() {
        return false;
    }

    // A truncated header.
    if Reader::new(&[0x30]).element().is_some() {
        return false;
    }

    // An integer with a non-minimal leading zero.
    if unsigned(&[0x00, 0x01]).is_some() {
        return false;
    }
    // And one that legitimately has one.
    if unsigned(&[0x00, 0x80]) != Some(&[0x80][..]) {
        return false;
    }

    // Times, against dates worked out separately.
    if time(UTC_TIME, b"260101000000Z") != Some(1767225600) {
        return false;
    }
    if time(GENERALIZED_TIME, b"20261216123456Z") != Some(1797424496) {
        return false;
    }
    // Without the Z, and with an offset, both refused.
    if time(UTC_TIME, b"2601010000000").is_some() {
        return false;
    }
    if time(UTC_TIME, b"260101000000+0100").is_some() {
        return false;
    }
    // A thirteenth month.
    if time(UTC_TIME, b"261301000000Z").is_some() {
        return false;
    }
    true
}
