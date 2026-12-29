//! A certificate, read.
//!
//! Two jobs with different standards. A store takes any certificate
//! that is well-formed DER - Windows does, and a server that sends an
//! intermediate with a key type nothing here can use has still sent a
//! certificate - so the reading is general: any algorithm, any
//! extension. Whether a certificate can be *believed* is the chain
//! engine's question, and there every unknown is a refusal: a key this
//! cannot use verifies nothing, a critical extension this does not
//! implement fails the certificate, a signature over SHA-1 is weak.
//!
//! Everything is kept as ranges into one owned copy of the encoding, so
//! a signature is always checked over the bytes as they arrived and
//! never over a re-encoding.

use crate::asn1::{self, Reader};
use alloc::vec::Vec;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Span {
    pub at: u32,
    pub len: u32,
}

impl Span {
    fn of(whole: &[u8], part: &[u8]) -> Span {
        let at = part.as_ptr() as usize - whole.as_ptr() as usize;
        Span { at: at as u32, len: part.len() as u32 }
    }
}

pub struct Extension {
    pub oid: Span,
    pub critical: bool,
    pub value: Span,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Rsa,
    P256,
    P384,
    /// A key this cannot use for anything: another curve, a PSS-only
    /// RSA key, Ed25519, DSA. It still sits in a store.
    Other,
}

pub struct Cert {
    pub der: Vec<u8>,
    pub tbs: Span,
    pub signature_algorithm: Span,
    /// The algorithm's parameters, the whole element, if present.
    pub signature_parameters: Option<Span>,
    /// The signature's bytes, after the unused-bits octet.
    pub signature: Span,
    /// The inner algorithm agreed with the outer one. RFC 5280 requires
    /// it because the outer copy is not covered by the signature.
    pub algorithms_agree: bool,
    pub version: u32,
    /// The serial number's INTEGER contents, big-endian as encoded.
    pub serial: Span,
    pub issuer: Span,
    pub subject: Span,
    pub not_before: u64,
    pub not_after: u64,
    /// The whole SubjectPublicKeyInfo element.
    pub spki: Span,
    pub key_algorithm: Span,
    pub key_parameters: Option<Span>,
    /// The public key bit string's bytes, after the unused-bits octet.
    pub key_bits: Span,
    pub key_unused_bits: u8,
    pub key: Key,
    pub extensions: Vec<Extension>,

    // What the extensions say, where this understands them.
    pub is_ca: Option<bool>,
    pub path_length: Option<u32>,
    pub key_usage: Option<u16>,
    /// extKeyUsage's purposes, as OID contents.
    pub ext_key_usage: Option<Vec<Span>>,
    /// subjectAltName's GeneralNames, the contents of the SEQUENCE.
    pub alt_names: Option<Span>,
    /// nameConstraints, the contents of the SEQUENCE.
    pub name_constraints: Option<Span>,
    pub subject_key_id: Option<Span>,
    pub authority_key_id: Option<Span>,
    /// A critical extension this does not implement.
    pub unsupported_critical: bool,
    /// A known extension that did not decode, or one that appears twice.
    pub bad_extension: bool,

    pub thumbprint: [u8; 20],
}

impl Cert {
    pub fn bytes(&self, span: Span) -> &[u8] {
        &self.der[span.at as usize..(span.at + span.len) as usize]
    }
    pub fn subject_bytes(&self) -> &[u8] {
        self.bytes(self.subject)
    }
    pub fn issuer_bytes(&self) -> &[u8] {
        self.bytes(self.issuer)
    }
    pub fn spki_bytes(&self) -> &[u8] {
        self.bytes(self.spki)
    }
    pub fn self_issued(&self) -> bool {
        self.subject_bytes() == self.issuer_bytes()
    }
    /// The same name and the same key: a re-issue or a cross-signed copy
    /// of the same authority.
    pub fn same_authority(&self, other: &Cert) -> bool {
        self.subject_bytes() == other.subject_bytes() && self.spki_bytes() == other.spki_bytes()
    }
}

// OIDs this reads, as their encoded contents.
pub const OID_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1D, 0x0E];
pub const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
pub const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1D, 0x11];
pub const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
pub const OID_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x1E];
pub const OID_CERTIFICATE_POLICIES: &[u8] = &[0x55, 0x1D, 0x20];
pub const OID_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1D, 0x23];
pub const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
/// id-ce-cRLDistributionPoints, never critical in practice but
/// understood: nothing here fetches it, and it constrains nothing.
pub const OID_CRL_DISTRIBUTION: &[u8] = &[0x55, 0x1D, 0x1F];
/// authorityInfoAccess, likewise.
pub const OID_AUTHORITY_INFO: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];

/// Reads one certificate. None when it is not a well-formed DER
/// certificate; that is the only reason to refuse one.
pub fn parse(input: &[u8]) -> Option<Cert> {
    let der: Vec<u8> = Vec::from(input);
    let d = &der[..];

    let mut outer = Reader::new(d);
    let mut certificate = outer.sequence()?;
    if !outer.done() {
        return None;
    }
    let tbs_element = certificate.element()?;
    if tbs_element.tag != asn1::SEQUENCE {
        return None;
    }
    let outer_algorithm = certificate.expect(asn1::SEQUENCE)?;
    let (outer_oid, outer_parameters) = algorithm(outer_algorithm)?;
    let signature_body = certificate.expect(asn1::BIT_STRING)?;
    if signature_body.is_empty() || signature_body[0] != 0 {
        // A signature is a whole number of bytes.
        return None;
    }
    if !certificate.done() {
        return None;
    }

    let mut fields = Reader::new(tbs_element.body);
    let version = match fields.maybe(0xA0) {
        Some(body) => {
            let mut inner = Reader::new(body);
            let digits = inner.expect(asn1::INTEGER)?;
            if !inner.done() || digits.len() != 1 || digits[0] > 2 {
                return None;
            }
            digits[0] as u32
        }
        None => 0,
    };
    let serial = fields.expect(asn1::INTEGER)?;
    if serial.is_empty() {
        return None;
    }
    let inner_algorithm = fields.expect(asn1::SEQUENCE)?;
    let (inner_oid, inner_parameters) = algorithm(inner_algorithm)?;
    let issuer = fields.element()?;
    if issuer.tag != asn1::SEQUENCE {
        return None;
    }
    let validity = fields.expect(asn1::SEQUENCE)?;
    let mut dates = Reader::new(validity);
    let before = dates.element()?;
    let after = dates.element()?;
    if !dates.done() {
        return None;
    }
    let not_before = asn1::time(before.tag, before.body)?;
    let not_after = asn1::time(after.tag, after.body)?;
    let subject = fields.element()?;
    if subject.tag != asn1::SEQUENCE {
        return None;
    }
    let spki = fields.element()?;
    if spki.tag != asn1::SEQUENCE {
        return None;
    }
    let mut key_fields = Reader::new(spki.body);
    let key_algorithm_body = key_fields.expect(asn1::SEQUENCE)?;
    let (key_oid, key_parameters) = algorithm(key_algorithm_body)?;
    let key_body = key_fields.expect(asn1::BIT_STRING)?;
    if key_body.is_empty() || key_body[0] > 7 || !key_fields.done() {
        return None;
    }
    let key_unused_bits = key_body[0];
    let key_bits = &key_body[1..];

    // The unique identifiers, which nothing issues, stepped over.
    if fields.maybe(0x81).is_some() || fields.maybe(0x82).is_some() {
        if version < 1 {
            return None;
        }
    }

    let mut cert = Cert {
        der: Vec::new(),
        tbs: Span::of(d, tbs_element.whole),
        signature_algorithm: Span::of(d, outer_oid),
        signature_parameters: outer_parameters.map(|p| Span::of(d, p)),
        signature: Span::of(d, &signature_body[1..]),
        algorithms_agree: outer_oid == inner_oid && outer_parameters == inner_parameters,
        version,
        serial: Span::of(d, serial),
        issuer: Span::of(d, issuer.whole),
        subject: Span::of(d, subject.whole),
        not_before,
        not_after,
        spki: Span::of(d, spki.whole),
        key_algorithm: Span::of(d, key_oid),
        key_parameters: key_parameters.map(|p| Span::of(d, p)),
        key_bits: Span::of(d, key_bits),
        key_unused_bits,
        key: key_kind(key_oid, key_parameters, key_bits, key_unused_bits),
        extensions: Vec::new(),
        is_ca: None,
        path_length: None,
        key_usage: None,
        ext_key_usage: None,
        alt_names: None,
        name_constraints: None,
        subject_key_id: None,
        authority_key_id: None,
        unsupported_critical: false,
        bad_extension: false,
        thumbprint: crate::digest::sha1(d),
    };

    if let Some(extension_field) = fields.maybe(0xA3) {
        if version != 2 {
            return None;
        }
        let mut wrapper = Reader::new(extension_field);
        let mut list = wrapper.sequence()?;
        if !wrapper.done() || list.done() {
            return None;
        }
        while !list.done() {
            let body = list.expect(asn1::SEQUENCE)?;
            let mut extension = Reader::new(body);
            let oid = extension.expect(asn1::OID)?;
            let critical = match extension.peek() {
                Some(0x01) => {
                    let value = extension.expect(0x01)?;
                    if value.len() != 1 || (value[0] != 0x00 && value[0] != 0xFF) {
                        return None;
                    }
                    value[0] == 0xFF
                }
                _ => false,
            };
            let value = extension.expect(asn1::OCTET_STRING)?;
            if !extension.done() {
                return None;
            }
            if cert.extensions.iter().any(|e| &d[e.oid.at as usize..(e.oid.at + e.oid.len) as usize] == oid) {
                // RFC 5280: an extension appears at most once.
                cert.bad_extension = true;
            }
            cert.extensions.push(Extension { oid: Span::of(d, oid), critical, value: Span::of(d, value) });
            if !understand(&mut cert, d, oid, value) && critical {
                cert.unsupported_critical = true;
            }
        }
    }
    if !fields.done() {
        return None;
    }
    cert.der = der;
    Some(cert)
}

fn algorithm(body: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let mut reader = Reader::new(body);
    let oid = reader.expect(asn1::OID)?;
    if oid.is_empty() {
        return None;
    }
    let parameters = if reader.done() { None } else { Some(reader.element()?.whole) };
    if !reader.done() {
        return None;
    }
    Some((oid, parameters))
}

/// What can be done with a key, from its algorithm and its bits.
pub fn key_kind(oid: &[u8], parameters: Option<&[u8]>, bits: &[u8], unused: u8) -> Key {
    if unused != 0 {
        return Key::Other;
    }
    if oid == asn1::RSA_ENCRYPTION {
        // The parameters must be NULL; the key a SEQUENCE of two
        // non-negative integers.
        if parameters != Some(&[asn1::NULL, 0x00][..]) {
            return Key::Other;
        }
        let mut inner = Reader::new(bits);
        let Some(mut pair) = inner.sequence() else { return Key::Other };
        let ok = inner.done()
            && pair.expect(asn1::INTEGER).and_then(asn1::unsigned).is_some()
            && pair.expect(asn1::INTEGER).and_then(asn1::unsigned).is_some()
            && pair.done();
        return if ok { Key::Rsa } else { Key::Other };
    }
    if oid == asn1::EC_PUBLIC_KEY {
        let Some(parameters) = parameters else { return Key::Other };
        let mut reader = Reader::new(parameters);
        let Some(curve) = reader.expect(asn1::OID) else { return Key::Other };
        if !reader.done() {
            return Key::Other;
        }
        // Uncompressed points only: 04 || X || Y.
        if curve == asn1::P256 && bits.len() == 65 && bits[0] == 4 {
            return Key::P256;
        }
        if curve == asn1::P384 && bits.len() == 97 && bits[0] == 4 {
            return Key::P384;
        }
    }
    Key::Other
}

/// Reads an extension this knows. False when it does not know it.
fn understand(cert: &mut Cert, d: &[u8], oid: &[u8], value: &[u8]) -> bool {
    if oid == OID_BASIC_CONSTRAINTS {
        match basic_constraints(value) {
            Some((ca, depth)) => {
                cert.is_ca = Some(ca);
                cert.path_length = depth;
            }
            None => cert.bad_extension = true,
        }
        return true;
    }
    if oid == OID_KEY_USAGE {
        match key_usage(value) {
            Some(bits) => cert.key_usage = Some(bits),
            None => cert.bad_extension = true,
        }
        return true;
    }
    if oid == OID_EXT_KEY_USAGE {
        let mut reader = Reader::new(value);
        let mut list = Vec::new();
        let ok = (|| {
            let mut purposes = reader.sequence()?;
            if !reader.done() || purposes.done() {
                return None;
            }
            while !purposes.done() {
                let purpose = purposes.expect(asn1::OID)?;
                list.push(Span::of(d, purpose));
            }
            Some(())
        })();
        if ok.is_some() {
            cert.ext_key_usage = Some(list);
        } else {
            cert.bad_extension = true;
        }
        return true;
    }
    if oid == OID_SUBJECT_ALT_NAME {
        let mut reader = Reader::new(value);
        match reader.expect(asn1::SEQUENCE) {
            Some(names) if reader.done() && crate::names::well_formed(names) => {
                cert.alt_names = Some(Span::of(d, names))
            }
            _ => cert.bad_extension = true,
        }
        return true;
    }
    if oid == OID_NAME_CONSTRAINTS {
        let mut reader = Reader::new(value);
        match reader.expect(asn1::SEQUENCE) {
            Some(body) if reader.done() => cert.name_constraints = Some(Span::of(d, body)),
            _ => cert.bad_extension = true,
        }
        return true;
    }
    if oid == OID_SUBJECT_KEY_ID {
        let mut reader = Reader::new(value);
        match reader.expect(asn1::OCTET_STRING) {
            Some(id) if reader.done() => cert.subject_key_id = Some(Span::of(d, id)),
            _ => cert.bad_extension = true,
        }
        return true;
    }
    if oid == OID_AUTHORITY_KEY_ID {
        let mut reader = Reader::new(value);
        match reader.sequence() {
            Some(mut fields) if reader.done() => {
                if let Some(id) = fields.maybe(0x80) {
                    cert.authority_key_id = Some(Span::of(d, id));
                }
            }
            _ => cert.bad_extension = true,
        }
        return true;
    }
    // Policies are read by nothing here, and with no policy asked for
    // they constrain nothing: Windows' SSL policy does not process them
    // either unless the caller asks for an issuance policy. A *critical*
    // policyConstraints or inhibitAnyPolicy, which can forbid a chain
    // that has no acceptable policy, is not in this list and so fails
    // the certificate rather than being skipped.
    oid == OID_CERTIFICATE_POLICIES || oid == OID_CRL_DISTRIBUTION || oid == OID_AUTHORITY_INFO
}

fn basic_constraints(value: &[u8]) -> Option<(bool, Option<u32>)> {
    let mut reader = Reader::new(value);
    let mut fields = reader.sequence()?;
    if !reader.done() {
        return None;
    }
    let mut ca = false;
    if let Some(flag) = fields.maybe(0x01) {
        if flag.len() != 1 || (flag[0] != 0x00 && flag[0] != 0xFF) {
            return None;
        }
        ca = flag[0] == 0xFF;
    }
    let mut depth = None;
    if let Some(digits) = fields.maybe(asn1::INTEGER) {
        let digits = asn1::unsigned(digits)?;
        if digits.len() > 3 {
            return None;
        }
        let mut v = 0u32;
        for &b in digits {
            v = (v << 8) | b as u32;
        }
        depth = Some(v);
    }
    if !fields.done() {
        return None;
    }
    Some((ca, depth))
}

fn key_usage(value: &[u8]) -> Option<u16> {
    let mut reader = Reader::new(value);
    let body = reader.expect(asn1::BIT_STRING)?;
    if !reader.done() || body.len() < 2 || body[0] > 7 {
        return None;
    }
    let unused = body[0] as usize;
    let total = (body.len() - 1) * 8 - unused;
    let mut usage = 0u16;
    for number in 0..total.min(16) {
        let byte = body[1 + number / 8];
        if byte >> (7 - number % 8) & 1 == 1 {
            usage |= 1 << number;
        }
    }
    Some(usage)
}

pub const KU_KEY_CERT_SIGN: u16 = 1 << 5;

// ---- object identifiers, both spellings ---------------------------------

/// An OID's contents as the dotted text CryptoAPI hands around.
pub fn oid_text(body: &[u8]) -> Option<Vec<u8>> {
    if body.is_empty() || body[body.len() - 1] & 0x80 != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut value: u64 = 0;
    let mut first = true;
    let mut fresh = true;
    for &byte in body {
        if fresh && byte == 0x80 {
            // A leading 0x80 is a non-minimal encoding.
            return None;
        }
        fresh = false;
        if value > (u64::MAX >> 7) {
            return None;
        }
        value = (value << 7) | (byte & 0x7F) as u64;
        if byte & 0x80 == 0 {
            if first {
                let (a, b) = if value < 40 { (0, value) } else if value < 80 { (1, value - 40) } else { (2, value - 80) };
                push_number(&mut out, a);
                out.push(b'.');
                push_number(&mut out, b);
                first = false;
            } else {
                out.push(b'.');
                push_number(&mut out, value);
            }
            value = 0;
            fresh = true;
        }
    }
    Some(out)
}

fn push_number(out: &mut Vec<u8>, value: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut v = value;
    loop {
        at -= 1;
        digits[at] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

/// Dotted text to an OID's contents. None for anything that is not a
/// valid OID: fewer than two arcs, a first arc over 2, a second over 39
/// under 0 or 1, an empty arc or a leading zero.
pub fn oid_body(text: &[u8]) -> Option<Vec<u8>> {
    let mut arcs: Vec<u64> = Vec::new();
    for part in text.split(|&c| c == b'.') {
        if part.is_empty() || part.len() > 19 || (part.len() > 1 && part[0] == b'0') {
            return None;
        }
        let mut v = 0u64;
        for &c in part {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u64;
        }
        arcs.push(v);
    }
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] > 39) {
        return None;
    }
    let first = arcs[0].checked_mul(40)?.checked_add(arcs[1])?;
    let mut out = Vec::new();
    for value in core::iter::once(first).chain(arcs[2..].iter().copied()) {
        let mut chunk = [0u8; 10];
        let mut n = 0;
        let mut v = value;
        loop {
            chunk[n] = (v & 0x7F) as u8;
            n += 1;
            v >>= 7;
            if v == 0 {
                break;
            }
        }
        for i in (0..n).rev() {
            out.push(chunk[i] | if i > 0 { 0x80 } else { 0 });
        }
    }
    Some(out)
}
