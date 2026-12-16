//! X.509: reading a certificate, and deciding whether to believe it.
//!
//! A certificate is a claim - "this public key belongs to this name" -
//! with a signature over the claim by somebody else. Verifying one means
//! following that somebody back to a key that was decided in advance to
//! be trustworthy, and checking at every step that the signature is
//! good, the dates are current, and the signer was allowed to sign
//! certificates at all.
//!
//! The order of those checks is not a matter of taste. A verifier that
//! checks the name on the leaf but not who signed it accepts a
//! certificate anybody can make. One that checks the signature but not
//! whether the signer was a certificate authority accepts a chain where
//! an ordinary web server's certificate signs a new one for a bank -
//! which is a real bug that shipped, in more than one library, and is
//! the reason basicConstraints is checked on every intermediate here
//! rather than assumed.
//!
//! What this does not do, stated rather than left to be discovered:
//! no revocation. A certificate that was issued honestly and later
//! withdrawn still verifies here. Checking would mean OCSP or a
//! certificate revocation list, which means fetching something over the
//! network during a handshake - and the usual answer, stapling, means
//! parsing a signed OCSP response. It is on the list and it is not here.
//! Also no name constraints, and no policy processing.

use crate::asn1::{self, Reader};
use crate::rsa::Hash;
use alloc::vec::Vec;

/// What kind of key a certificate carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Rsa,
    Ec(crate::ecdsa::Curve),
}

/// How something was signed. The hash and the padding both matter: the
/// same key and the same hash with different padding are different
/// signatures, and a verifier that tries both until one works accepts
/// about twice as much as it should.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    RsaPkcs1(Hash),
    RsaPss(Hash),
    Ecdsa(Hash),
}

impl Scheme {
    pub fn hash(&self) -> Hash {
        match self {
            Scheme::RsaPkcs1(h) | Scheme::RsaPss(h) | Scheme::Ecdsa(h) => *h,
        }
    }
}

/// Which bits of keyUsage matter here.
const KEY_CERT_SIGN: u16 = 1 << 5;
const DIGITAL_SIGNATURE: u16 = 1 << 0;

pub struct Certificate<'a> {
    /// The bytes the signature is over, exactly as they arrived. Kept
    /// rather than rebuilt - re-encoding would mean verifying a
    /// signature over something other than what was signed.
    pub tbs: &'a [u8],
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    pub not_before: u64,
    pub not_after: u64,
    pub key_kind: KeyKind,
    /// For RSA, the DER of RSAPublicKey. For EC, the uncompressed point.
    pub key: &'a [u8],
    /// None when the signature uses an algorithm this refuses - SHA-1,
    /// in practice. That is not a reason to reject the certificate: a
    /// root is trusted because it is in the store, and its own
    /// self-signature is decoration that nothing relies on. It is a
    /// reason to refuse to verify anything *with* that signature, which
    /// is what `signed_by` does.
    pub scheme: Option<Scheme>,
    pub signature: &'a [u8],
    pub is_ca: bool,
    pub path_length: Option<u32>,
    pub key_usage: Option<u16>,
    /// The contents of the subjectAltName extension, walked on demand.
    pub alt_names: Option<&'a [u8]>,
    /// False only when extKeyUsage is present and does not list server
    /// authentication. Absent means unrestricted, which is the default
    /// the standard gives.
    pub allows_server_auth: bool,
    /// An extension marked critical that this does not understand. Such
    /// a certificate must be refused rather than used while ignoring the
    /// part that was marked as mattering.
    pub unknown_critical: bool,
}

fn algorithm(body: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let mut reader = Reader::new(body);
    let oid = reader.expect(asn1::OID)?;
    let parameters = if reader.done() {
        None
    } else {
        let element = reader.element()?;
        Some(element.whole)
    };
    if !reader.done() {
        return None;
    }
    Some((oid, parameters))
}

/// Turns a signature algorithm identifier into a scheme.
fn scheme_of(oid: &[u8], parameters: Option<&[u8]>) -> Option<Scheme> {
    if asn1::is_oid(oid, asn1::RSA_SHA256) {
        return Some(Scheme::RsaPkcs1(Hash::Sha256));
    }
    if asn1::is_oid(oid, asn1::RSA_SHA384) {
        return Some(Scheme::RsaPkcs1(Hash::Sha384));
    }
    if asn1::is_oid(oid, asn1::RSA_SHA512) {
        return Some(Scheme::RsaPkcs1(Hash::Sha512));
    }
    if asn1::is_oid(oid, asn1::ECDSA_SHA256) {
        return Some(Scheme::Ecdsa(Hash::Sha256));
    }
    if asn1::is_oid(oid, asn1::ECDSA_SHA384) {
        return Some(Scheme::Ecdsa(Hash::Sha384));
    }
    if asn1::is_oid(oid, asn1::ECDSA_SHA512) {
        return Some(Scheme::Ecdsa(Hash::Sha512));
    }
    if asn1::is_oid(oid, asn1::RSA_PSS) {
        // PSS carries its hash in the parameters rather than in the
        // algorithm, so a certificate signed this way has to be read
        // before it is known which hash to use.
        let hash = pss_hash(parameters?)?;
        return Some(Scheme::RsaPss(hash));
    }
    // SHA-1 is deliberately absent. A signature over SHA-1 has been
    // forgeable since 2017 and every public authority stopped issuing
    // them years before that, so accepting one is accepting a signature
    // that can be moved to a different certificate.
    None
}

/// The hash out of RSASSA-PSS parameters.
fn pss_hash(parameters: &[u8]) -> Option<Hash> {
    let mut outer = Reader::new(parameters);
    let mut fields = outer.sequence()?;
    // [0] hashAlgorithm, explicitly tagged.
    let hash_field = fields.maybe(0xA0)?;
    let mut inner = Reader::new(hash_field);
    let identifier = inner.sequence()?;
    let mut identifier = identifier;
    let oid = identifier.expect(asn1::OID)?;
    if asn1::is_oid(oid, asn1::SHA256) {
        Some(Hash::Sha256)
    } else if asn1::is_oid(oid, asn1::SHA384) {
        Some(Hash::Sha384)
    } else if asn1::is_oid(oid, asn1::SHA512) {
        Some(Hash::Sha512)
    } else {
        None
    }
}

/// The salt length out of RSASSA-PSS parameters, which defaults to 20
/// when absent - a default that no modern signature uses and that must
/// still be honoured, since getting it wrong fails a valid signature.
fn pss_salt(parameters: &[u8]) -> usize {
    let mut outer = Reader::new(parameters);
    let Some(mut fields) = outer.sequence() else {
        return 20;
    };
    // Walk to [2], saltLength.
    let _ = fields.maybe(0xA0);
    let _ = fields.maybe(0xA1);
    let Some(salt_field) = fields.maybe(0xA2) else {
        return 20;
    };
    let mut inner = Reader::new(salt_field);
    let Some(body) = inner.expect(asn1::INTEGER) else {
        return 20;
    };
    let Some(digits) = asn1::unsigned(body) else {
        return 20;
    };
    if digits.len() > 2 {
        return 20;
    }
    let mut value = 0usize;
    for &byte in digits {
        value = (value << 8) | byte as usize;
    }
    value
}

pub fn parse(der: &[u8]) -> Option<Certificate<'_>> {
    let mut outer = Reader::new(der);
    let mut certificate = outer.sequence()?;
    if !outer.done() {
        return None;
    }

    let tbs_element = certificate.element()?;
    if tbs_element.tag != asn1::SEQUENCE {
        return None;
    }
    let tbs = tbs_element.whole;

    let outer_algorithm = certificate.expect(asn1::SEQUENCE)?;
    let (outer_oid, outer_parameters) = algorithm(outer_algorithm)?;
    let signature = asn1::bits(certificate.expect(asn1::BIT_STRING)?)?;
    if !certificate.done() {
        return None;
    }

    let mut fields = Reader::new(tbs_element.body);

    // version [0], optional, and v3 is the only one with extensions.
    let version = if let Some(body) = fields.maybe(0xA0) {
        let mut inner = Reader::new(body);
        let digits = inner.expect(asn1::INTEGER)?;
        if digits.len() != 1 {
            return None;
        }
        digits[0]
    } else {
        0
    };

    // serialNumber. Read and discarded: nothing here needs it, but it
    // has to be stepped over, and a certificate whose serial is not a
    // well-formed integer is malformed.
    fields.expect(asn1::INTEGER)?;

    // The algorithm, again. It must match the outer one. RFC 5280
    // requires it because the outer copy is not signed - so a verifier
    // that reads the algorithm from outside the signed part can be told
    // which algorithm to use by whoever is in the middle.
    let inner_algorithm = fields.expect(asn1::SEQUENCE)?;
    let (inner_oid, inner_parameters) = algorithm(inner_algorithm)?;
    if inner_oid != outer_oid || inner_parameters != outer_parameters {
        return None;
    }
    let scheme = scheme_of(outer_oid, outer_parameters);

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
    if not_after < not_before {
        return None;
    }

    let subject = fields.element()?;
    if subject.tag != asn1::SEQUENCE {
        return None;
    }

    let spki = fields.expect(asn1::SEQUENCE)?;
    let mut key_fields = Reader::new(spki);
    let key_algorithm = key_fields.expect(asn1::SEQUENCE)?;
    let (key_oid, key_parameters) = algorithm(key_algorithm)?;
    let key_bits = asn1::bits(key_fields.expect(asn1::BIT_STRING)?)?;
    if !key_fields.done() {
        return None;
    }

    let key_kind = if asn1::is_oid(key_oid, asn1::RSA_ENCRYPTION) {
        // The parameters must be NULL - present and empty. An absent or
        // a different one is a different algorithm.
        let parameters = key_parameters?;
        if parameters != [asn1::NULL, 0x00] {
            return None;
        }
        KeyKind::Rsa
    } else if asn1::is_oid(key_oid, asn1::EC_PUBLIC_KEY) {
        let parameters = key_parameters?;
        let mut curve_reader = Reader::new(parameters);
        let curve_oid = curve_reader.expect(asn1::OID)?;
        if asn1::is_oid(curve_oid, asn1::P256) {
            KeyKind::Ec(crate::ecdsa::Curve::P256)
        } else if asn1::is_oid(curve_oid, asn1::P384) {
            KeyKind::Ec(crate::ecdsa::Curve::P384)
        } else {
            return None;
        }
    } else {
        return None;
    };

    let mut is_ca = false;
    let mut path_length = None;
    let mut key_usage = None;
    let mut alt_names = None;
    let mut allows_server_auth = true;
    let mut unknown_critical = false;

    // The two optional unique identifiers, which nothing issues any more
    // and which still have to be stepped over if present.
    let _ = fields.maybe(0x81);
    let _ = fields.maybe(0x82);

    if let Some(extension_field) = fields.maybe(0xA3) {
        if version != 2 {
            // Extensions in anything but a v3 certificate.
            return None;
        }
        let mut wrapper = Reader::new(extension_field);
        let mut list = wrapper.sequence()?;
        if !wrapper.done() {
            return None;
        }
        while !list.done() {
            let body = list.expect(asn1::SEQUENCE)?;
            let mut extension = Reader::new(body);
            let oid = extension.expect(asn1::OID)?;
            let critical = match extension.peek() {
                Some(0x01) => {
                    let value = extension.expect(0x01)?;
                    // DER allows exactly one encoding of true.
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

            if asn1::is_oid(oid, asn1::BASIC_CONSTRAINTS) {
                let mut inner = Reader::new(value);
                let mut constraints = inner.sequence()?;
                if let Some(flag) = constraints.maybe(0x01) {
                    if flag.len() != 1 {
                        return None;
                    }
                    is_ca = flag[0] == 0xFF;
                }
                if let Some(depth) = constraints.maybe(asn1::INTEGER) {
                    let digits = asn1::unsigned(depth)?;
                    if digits.len() > 1 {
                        return None;
                    }
                    path_length = Some(if digits.is_empty() { 0 } else { digits[0] as u32 });
                }
            } else if asn1::is_oid(oid, asn1::KEY_USAGE) {
                let mut inner = Reader::new(value);
                let body = inner.expect(asn1::BIT_STRING)?;
                if body.is_empty() {
                    return None;
                }
                // A bit string with padding, and the bits are numbered
                // from the most significant end.
                let unused = body[0] as u32;
                if unused > 7 {
                    return None;
                }
                let mut usage = 0u16;
                for (index, &byte) in body[1..].iter().enumerate() {
                    for bit in 0..8 {
                        let number = index * 8 + bit;
                        if number >= (body.len() - 1) * 8 - unused as usize {
                            break;
                        }
                        if byte >> (7 - bit) & 1 == 1 {
                            usage |= 1 << number;
                        }
                    }
                }
                key_usage = Some(usage);
            } else if asn1::is_oid(oid, asn1::SUBJECT_ALT_NAME) {
                let mut inner = Reader::new(value);
                let names = inner.expect(asn1::SEQUENCE)?;
                alt_names = Some(names);
            } else if asn1::is_oid(oid, asn1::EXT_KEY_USAGE) {
                let mut inner = Reader::new(value);
                let mut purposes = inner.sequence()?;
                let mut found = false;
                while !purposes.done() {
                    let purpose = purposes.expect(asn1::OID)?;
                    // 2.5.29.37.0, anyExtendedKeyUsage, means every
                    // purpose including this one.
                    if asn1::is_oid(purpose, asn1::SERVER_AUTH)
                        || purpose == [0x55, 0x1D, 0x25, 0x00]
                    {
                        found = true;
                    }
                }
                allows_server_auth = found;
            } else if critical {
                unknown_critical = true;
            }
        }
    }
    if !fields.done() {
        return None;
    }

    // For RSA the key bits are themselves a SEQUENCE; for EC they are
    // the point. Either way they are checked for shape here rather than
    // at the moment a signature needs them.
    match key_kind {
        KeyKind::Rsa => {
            let mut inner = Reader::new(key_bits);
            let mut pair = inner.sequence()?;
            if !inner.done() {
                return None;
            }
            asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
            asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
            if !pair.done() {
                return None;
            }
        }
        KeyKind::Ec(curve) => {
            if key_bits.len() != 1 + 2 * curve.width() || key_bits[0] != 0x04 {
                return None;
            }
        }
    }

    Some(Certificate {
        tbs,
        issuer: issuer.whole,
        subject: subject.whole,
        not_before,
        not_after,
        key_kind,
        key: key_bits,
        scheme,
        signature,
        is_ca,
        path_length,
        key_usage,
        alt_names,
        allows_server_auth,
        unknown_critical,
    })
}

impl<'a> Certificate<'a> {
    /// Builds the RSA key, which costs a few hundred microseconds and is
    /// therefore done when needed rather than at parse time.
    fn rsa_key(&self) -> Option<alloc::boxed::Box<crate::rsa::PublicKey>> {
        let mut inner = Reader::new(self.key);
        let mut pair = inner.sequence()?;
        let modulus = asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
        let exponent = asn1::unsigned(pair.expect(asn1::INTEGER)?)?;
        Some(alloc::boxed::Box::new(crate::rsa::PublicKey::new(
            modulus, exponent,
        )?))
    }

    /// Verifies a signature made by this certificate's key.
    ///
    /// `salt` is only consulted for PSS. TLS fixes it at the hash
    /// length; a PSS certificate carries it in its parameters.
    pub fn verify(
        &self,
        scheme: Scheme,
        message: &[&[u8]],
        signature: &[u8],
        salt: usize,
    ) -> bool {
        match (self.key_kind, scheme) {
            (KeyKind::Rsa, Scheme::RsaPkcs1(hash)) => {
                let Some(key) = self.rsa_key() else {
                    return false;
                };
                crate::rsa::verify_pkcs1(&key, hash, message, signature)
            }
            (KeyKind::Rsa, Scheme::RsaPss(hash)) => {
                let Some(key) = self.rsa_key() else {
                    return false;
                };
                crate::rsa::verify_pss(&key, hash, message, signature, salt)
            }
            (KeyKind::Ec(curve), Scheme::Ecdsa(hash)) => {
                // The curve in the key decides which curve verifies, not
                // the signature algorithm - and the two have to agree,
                // or a P-256 key would be used to check a P-384
                // signature by reading past the end of its coordinates.
                let mut digest = [0u8; 64];
                let length = hash.digest(message, &mut digest);
                crate::ecdsa::verify(curve, self.key, &digest[..length], signature)
            }
            // Every other pairing is a key being used with padding it
            // was not made for.
            _ => false,
        }
    }

    /// Whether this certificate's signature was made by `issuer`.
    ///
    /// The key used is the issuer's. That sentence is the whole of this
    /// function and it was wrong for a day: it read `self.verify`, which
    /// checks a certificate's signature against its own key. Every
    /// self-signed root still passed, because for a root the two are the
    /// same certificate, and every real chain failed. A test where the
    /// subject and the issuer are the same object cannot tell the two
    /// apart - which is why there is now one that uses two.
    pub fn signed_by(&self, issuer: &Certificate) -> bool {
        let Some(scheme) = self.scheme else {
            return false;
        };
        let salt = match scheme {
            Scheme::RsaPss(hash) => {
                // The salt is in the algorithm parameters, which are
                // inside the tbs - re-read rather than carried, because
                // carrying it would mean a field that is meaningless for
                // every other scheme.
                let mut reader = Reader::new(self.tbs);
                let mut fields = match reader.sequence() {
                    Some(fields) => fields,
                    None => return false,
                };
                let _ = fields.maybe(0xA0);
                if fields.expect(asn1::INTEGER).is_none() {
                    return false;
                }
                match fields.expect(asn1::SEQUENCE).and_then(algorithm) {
                    Some((_, Some(parameters))) => pss_salt(parameters),
                    _ => hash.length(),
                }
            }
            _ => 0,
        };
        issuer.verify(scheme, &[self.tbs], self.signature, salt)
    }

    /// Whether the name asked for is one this certificate is for.
    pub fn is_for(&self, host: &str) -> bool {
        // No subjectAltName, no match. The common name used to be a
        // fallback and has not been one for years: it is a free-text
        // field with no structure, and every attack on name matching
        // went through it.
        let Some(names) = self.alt_names else {
            return false;
        };
        let mut reader = Reader::new(names);
        while !reader.done() {
            let Some(element) = reader.element() else {
                return false;
            };
            // [2], dNSName. The others - an email address, an IP, a URI
            // - cannot match a host name and are stepped over.
            if element.tag != 0x82 {
                continue;
            }
            let Ok(pattern) = core::str::from_utf8(element.body) else {
                continue;
            };
            if matches(pattern, host) {
                return true;
            }
        }
        false
    }
}

/// Host name matching, with one wildcard allowed.
///
/// A leading `*.` matches exactly one label, never a dot, and never the
/// whole name. So `*.example.com` covers `www.example.com` and does not
/// cover `example.com` or `a.b.example.com`. A wildcard anywhere else,
/// or more than one, is refused - the standard permits some of those and
/// no authority issues them, and accepting them is how `*.com` gets in.
pub fn matches(pattern: &str, host: &str) -> bool {
    if pattern.is_empty() || host.is_empty() {
        return false;
    }
    let equal = |a: &str, b: &str| {
        a.len() == b.len()
            && a.bytes()
                .zip(b.bytes())
                .all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
    };

    if let Some(rest) = pattern.strip_prefix("*.") {
        if rest.contains('*') || !rest.contains('.') {
            return false;
        }
        // The host must have a label to put in the wildcard's place.
        let Some(dot) = host.find('.') else {
            return false;
        };
        if dot == 0 {
            return false;
        }
        return equal(rest, &host[dot + 1..]);
    }
    if pattern.contains('*') {
        return false;
    }
    equal(pattern, host)
}

/// Why a chain was or was not believed. A verifier that returns a bare
/// false is a verifier nobody can debug, and the reason is the first
/// thing wanted when an honest site is refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Trusted,
    Empty,
    Malformed,
    /// The name asked for is not on the certificate.
    WrongName,
    /// Not yet valid, or expired.
    OutOfDate,
    /// Nothing in the chain or the root store signed it.
    NoIssuer,
    /// A signature did not check out.
    BadSignature,
    /// Something in the path was not allowed to sign certificates.
    NotAnAuthority,
    /// The chain is longer than a path length constraint allows.
    TooDeep,
    /// An extension marked critical that this does not implement.
    UnknownCritical,
    /// There is no clock, so the dates could not be checked.
    NoClock,
}

impl Verdict {
    pub fn text(&self) -> &'static str {
        match self {
            Verdict::Trusted => "trusted",
            Verdict::Empty => "the server sent no certificate",
            Verdict::Malformed => "a certificate did not parse",
            Verdict::WrongName => "the certificate is for a different name",
            Verdict::OutOfDate => "the certificate is expired or not yet valid",
            Verdict::NoIssuer => "nothing we trust signed it",
            Verdict::BadSignature => "a signature in the chain did not verify",
            Verdict::NotAnAuthority => "something in the chain was not allowed to sign",
            Verdict::TooDeep => "the chain is longer than allowed",
            Verdict::UnknownCritical => "a certificate requires something not implemented",
            Verdict::NoClock => "there is no clock to check the dates against",
        }
    }
}

/// The deepest chain accepted. Nothing public builds a longer one, and
/// a limit is what stops a server handing over a thousand certificates
/// and being verified for several seconds.
const MAX_DEPTH: usize = 8;

/// Verifies a chain, leaf first, against the root store.
///
/// `now` is seconds since 1970, or None when the machine has no clock -
/// in which case this refuses rather than skipping the dates, because
/// "we could not check" and "it is valid" are different answers.
pub fn verify_chain(chain: &[Vec<u8>], host: &str, now: Option<u64>) -> Verdict {
    verify_against(chain, host, now, crate::roots::ALL)
}

/// The same, against a given set of roots.
///
/// The store is a parameter rather than reached for directly so that the
/// refusals can be tested against certificates made for the purpose -
/// whose root must never be trusted by a real connection, and so is
/// never in `roots.rs`.
pub fn verify_against(
    chain: &[Vec<u8>],
    host: &str,
    now: Option<u64>,
    store: &[crate::roots::Root],
) -> Verdict {
    if chain.is_empty() {
        return Verdict::Empty;
    }
    let Some(now) = now else {
        return Verdict::NoClock;
    };

    let Some(leaf) = parse(&chain[0]) else {
        return Verdict::Malformed;
    };
    if leaf.unknown_critical {
        return Verdict::UnknownCritical;
    }
    if !leaf.is_for(host) {
        return Verdict::WrongName;
    }
    if !leaf.allows_server_auth {
        return Verdict::NotAnAuthority;
    }
    if let Some(usage) = leaf.key_usage {
        if usage & DIGITAL_SIGNATURE == 0 {
            return Verdict::NotAnAuthority;
        }
    }

    let mut current = leaf;
    let mut depth = 0usize;
    loop {
        if now < current.not_before || now > current.not_after {
            return Verdict::OutOfDate;
        }
        if depth > MAX_DEPTH {
            return Verdict::TooDeep;
        }

        // A root that signed this ends the walk. Checked before the rest
        // of the chain, so a chain that carries its own cross-signed
        // root above a root we already have stops at ours.
        let trusted = store
            .iter()
            .find(|root| root.subject == current.issuer)
            .map(|root| root.der);
        if let Some(root_der) = trusted {
            let Some(root) = parse(root_der) else {
                return Verdict::Malformed;
            };
            if now < root.not_before || now > root.not_after {
                return Verdict::OutOfDate;
            }
            if !current.signed_by(&root) {
                return Verdict::BadSignature;
            }
            return Verdict::Trusted;
        }

        // Otherwise the next certificate in the chain has to be the
        // issuer. Its position in the list is not taken on trust: the
        // subject has to match, since a server may send them in any
        // order or send ones that do not belong.
        depth += 1;
        if depth >= chain.len() {
            return Verdict::NoIssuer;
        }
        let Some(next) = parse(&chain[depth]) else {
            return Verdict::Malformed;
        };
        if next.subject != current.issuer {
            return Verdict::NoIssuer;
        }
        if next.unknown_critical {
            return Verdict::UnknownCritical;
        }
        // The signer must be a certificate authority. This is the check
        // whose absence let an ordinary certificate sign others.
        if !next.is_ca {
            return Verdict::NotAnAuthority;
        }
        if let Some(usage) = next.key_usage {
            if usage & KEY_CERT_SIGN == 0 {
                return Verdict::NotAnAuthority;
            }
        }
        if !next.allows_server_auth {
            return Verdict::NotAnAuthority;
        }
        // pathLenConstraint counts the intermediates allowed below this
        // one, not counting the leaf.
        if let Some(limit) = next.path_length {
            if (depth as u32) - 1 > limit {
                return Verdict::TooDeep;
            }
        }
        if !current.signed_by(&next) {
            return Verdict::BadSignature;
        }
        current = next;
    }
}

/// Checks the name matching, which is the part with the most rules and
/// the fewest ways to notice a mistake.
pub fn name_matching_agrees() -> bool {
    let yes: [(&str, &str); 6] = [
        ("www.google.com", "www.google.com"),
        ("WWW.Google.COM", "www.google.com"),
        ("*.google.com", "www.google.com"),
        ("*.google.com", "mail.google.com"),
        ("example.co.uk", "example.co.uk"),
        ("*.a.example.com", "b.a.example.com"),
    ];
    for (pattern, host) in yes {
        if !matches(pattern, host) {
            return false;
        }
    }
    let no: [(&str, &str); 10] = [
        ("*.google.com", "google.com"),
        ("*.google.com", "a.b.google.com"),
        ("*.com", "google.com"),
        ("*", "google.com"),
        ("*.*.com", "a.google.com"),
        ("www.google.com", "www.google.com.evil.com"),
        ("www.google.com", "google.com"),
        ("w*.google.com", "www.google.com"),
        ("*.google.com", ".google.com"),
        ("", "google.com"),
    ];
    for (pattern, host) in no {
        if matches(pattern, host) {
            return false;
        }
    }
    true
}
