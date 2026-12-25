//! Names: which host a certificate is for, and which names an authority
//! was allowed to vouch for.

use crate::asn1::{self, Reader};
use alloc::vec::Vec;

const RFC822: u8 = 0x81;
const DNS: u8 = 0x82;
const DIRECTORY: u8 = 0xA4;
const IP: u8 = 0x87;

/// Whether a GeneralNames list parses, element by element, with the
/// shapes RFC 5280 gives each form that is read anywhere here.
pub fn well_formed(names: &[u8]) -> bool {
    let mut reader = Reader::new(names);
    if reader.done() {
        return false;
    }
    while !reader.done() {
        let Some(name) = reader.element() else { return false };
        match name.tag {
            RFC822 | DNS | 0x86 => {
                if !name.body.iter().all(|&c| c.is_ascii() && c != 0) {
                    return false;
                }
            }
            IP => {
                if name.body.len() != 4 && name.body.len() != 16 {
                    return false;
                }
            }
            DIRECTORY => {
                let mut inner = Reader::new(name.body);
                if inner.expect(asn1::SEQUENCE).is_none() || !inner.done() {
                    return false;
                }
            }
            0xA0 | 0xA3 | 0xA5 | 0x88 => {}
            _ => return false,
        }
    }
    true
}

// ---- the host a certificate is for -------------------------------------

/// What the caller asked to talk to.
pub enum Host {
    Dns(Vec<u8>),
    Ip(Vec<u8>),
}

/// Reads a server name as given to the SSL policy. An IPv4 or IPv6
/// literal is an address; anything else must be an ASCII host name (an
/// internationalised name arrives as its xn-- form). A trailing dot is
/// dropped. None for a name that cannot match anything.
pub fn host(name: &[u8]) -> Option<Host> {
    let mut name = name;
    if let Some(stripped) = name.strip_prefix(b"[").and_then(|n| n.strip_suffix(b"]")) {
        return ipv6(stripped).map(|a| Host::Ip(Vec::from(&a[..])));
    }
    if let Some(a) = ipv4(name) {
        return Some(Host::Ip(Vec::from(&a[..])));
    }
    if let Some(a) = ipv6(name) {
        return Some(Host::Ip(Vec::from(&a[..])));
    }
    if name.last() == Some(&b'.') {
        name = &name[..name.len() - 1];
    }
    if name.is_empty() || name.len() > 253 {
        return None;
    }
    for label in name.split(|&c| c == b'.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if !label.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
            return None;
        }
    }
    Some(Host::Dns(name.to_ascii_lowercase()))
}

fn ipv4(text: &[u8]) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut count = 0;
    for part in text.split(|&c| c == b'.') {
        if count == 4 || part.is_empty() || part.len() > 3 || (part.len() > 1 && part[0] == b'0') {
            return None;
        }
        let mut v = 0u32;
        for &c in part {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u32;
        }
        if v > 255 {
            return None;
        }
        out[count] = v as u8;
        count += 1;
    }
    if count == 4 { Some(out) } else { None }
}

fn ipv6(text: &[u8]) -> Option<[u8; 16]> {
    if !text.contains(&b':') {
        return None;
    }
    let mut head: Vec<u16> = Vec::new();
    let mut tail: Vec<u16> = Vec::new();
    let mut gap = false;
    // Split on "::" once.
    let (left, right) = match find(text, b"::") {
        Some(at) => {
            gap = true;
            (&text[..at], &text[at + 2..])
        }
        None => (text, &text[..0]),
    };
    for (side, into) in [(left, &mut head), (right, &mut tail)] {
        if side.is_empty() {
            continue;
        }
        for group in side.split(|&c| c == b':') {
            if group.is_empty() || group.len() > 4 {
                return None;
            }
            let mut v = 0u16;
            for &c in group {
                let d = (c as char).to_digit(16)? as u16;
                v = (v << 4) | d;
            }
            into.push(v);
        }
    }
    let total = head.len() + tail.len();
    if (gap && total > 7) || (!gap && total != 8) {
        return None;
    }
    let mut groups = [0u16; 8];
    groups[..head.len()].copy_from_slice(&head);
    groups[8 - tail.len()..].copy_from_slice(&tail);
    let mut out = [0u8; 16];
    for i in 0..8 {
        out[2 * i..2 * i + 2].copy_from_slice(&groups[i].to_be_bytes());
    }
    Some(out)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Whether the certificate's subjectAltName names this host.
///
/// Only the alternative names are read. The subject's common name was a
/// fallback once, and Windows still consults it when a certificate has
/// no DNS names; this does not. Every certificate a public authority has
/// issued since 2012 carries its names here (the CA/Browser Forum's
/// rules require it), so the difference refuses only certificates
/// nothing current issues - and the common name is free text that every
/// attack on name matching has gone through.
pub fn alt_names_cover(alt_names: Option<&[u8]>, host: &Host) -> bool {
    let Some(names) = alt_names else { return false };
    let mut reader = Reader::new(names);
    while let Some(name) = reader.element() {
        match (host, name.tag) {
            (Host::Dns(h), DNS) => {
                if dns_matches(name.body, h) {
                    return true;
                }
            }
            (Host::Ip(a), IP) => {
                if name.body == &a[..] {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// One dNSName against a host, with one wildcard allowed: a leftmost
/// label of exactly `*`, standing for exactly one label, never for a
/// dot and never at fewer than two labels from the end. So `*.a.com`
/// covers `b.a.com` and not `a.com`, `c.b.a.com` or `com`; `*.com`
/// covers nothing; `f*.a.com` covers nothing.
pub fn dns_matches(pattern: &[u8], host: &[u8]) -> bool {
    let mut pattern = pattern;
    if pattern.last() == Some(&b'.') {
        pattern = &pattern[..pattern.len() - 1];
    }
    if pattern.is_empty() || host.is_empty() {
        return false;
    }
    if let Some(rest) = pattern.strip_prefix(b"*.") {
        if rest.contains(&b'*') || !rest.contains(&b'.') {
            return false;
        }
        let Some(dot) = host.iter().position(|&c| c == b'.') else { return false };
        if dot == 0 {
            return false;
        }
        return rest.eq_ignore_ascii_case(&host[dot + 1..]);
    }
    if pattern.contains(&b'*') {
        return false;
    }
    pattern.eq_ignore_ascii_case(host)
}

// ---- name constraints ----------------------------------------------------

/// What checking a certificate's names against an authority's
/// constraints found. The flags are the CERT_TRUST_* values.
pub const INVALID_NAME_CONSTRAINTS: u32 = 0x0000_0800;
pub const NOT_SUPPORTED_NAME_CONSTRAINT: u32 = 0x0000_1000;
pub const NOT_PERMITTED_NAME_CONSTRAINT: u32 = 0x0000_4000;
pub const EXCLUDED_NAME_CONSTRAINT: u32 = 0x0000_8000;

pub struct Constraints<'a> {
    permitted: Vec<(u8, &'a [u8])>,
    excluded: Vec<(u8, &'a [u8])>,
}

/// Reads a nameConstraints extension's contents. The second value is a
/// flag for the authority itself: a constraint of a form this does not
/// implement (otherName, x400Address, ediPartyName, URI, registeredID)
/// or a malformed one. Either refuses the chain: a constraint that is
/// not understood cannot be honoured, and ignoring it would let the
/// authority issue for names it was forbidden.
pub fn constraints(body: &[u8]) -> (Constraints<'_>, u32) {
    let mut out = Constraints { permitted: Vec::new(), excluded: Vec::new() };
    let mut problem = 0u32;
    let mut reader = Reader::new(body);
    if reader.done() {
        problem |= INVALID_NAME_CONSTRAINTS;
    }
    while !reader.done() {
        let Some(group) = reader.element() else {
            return (out, problem | INVALID_NAME_CONSTRAINTS);
        };
        let into = match group.tag {
            0xA0 => &mut out.permitted,
            0xA1 => &mut out.excluded,
            _ => return (out, problem | INVALID_NAME_CONSTRAINTS),
        };
        let mut subtrees = Reader::new(group.body);
        if subtrees.done() {
            problem |= INVALID_NAME_CONSTRAINTS;
        }
        while !subtrees.done() {
            let Some(subtree) = subtrees.expect(asn1::SEQUENCE) else {
                return (out, problem | INVALID_NAME_CONSTRAINTS);
            };
            let mut fields = Reader::new(subtree);
            let Some(base) = fields.element() else {
                return (out, problem | INVALID_NAME_CONSTRAINTS);
            };
            // minimum must be 0 (absent) and maximum absent, as RFC
            // 5280 requires of every use of the extension.
            if !fields.done() {
                problem |= INVALID_NAME_CONSTRAINTS;
            }
            match base.tag {
                RFC822 | DNS => {
                    if !base.body.is_ascii() {
                        problem |= INVALID_NAME_CONSTRAINTS;
                    }
                    into.push((base.tag, base.body));
                }
                IP => {
                    if base.body.len() != 8 && base.body.len() != 32 {
                        problem |= INVALID_NAME_CONSTRAINTS;
                    }
                    into.push((base.tag, base.body));
                }
                DIRECTORY => {
                    let mut inner = Reader::new(base.body);
                    match inner.expect(asn1::SEQUENCE) {
                        Some(name) if inner.done() => into.push((DIRECTORY, name)),
                        _ => problem |= INVALID_NAME_CONSTRAINTS,
                    }
                }
                _ => problem |= NOT_SUPPORTED_NAME_CONSTRAINT,
            }
        }
    }
    (out, problem)
}

/// Checks one certificate's names against an authority's constraints.
/// `subject` is the whole encoded Name; `alt_names` the GeneralNames.
pub fn check(constraints: &Constraints, subject: &[u8], alt_names: Option<&[u8]>) -> u32 {
    let mut result = 0u32;
    let mut one = |tag: u8, value: &[u8]| {
        let permitted: Vec<&[u8]> = constraints.permitted.iter().filter(|(t, _)| *t == tag).map(|(_, v)| *v).collect();
        if !permitted.is_empty() && !permitted.iter().any(|base| within(tag, value, base)) {
            result |= NOT_PERMITTED_NAME_CONSTRAINT;
        }
        if constraints.excluded.iter().any(|(t, base)| *t == tag && excluded(tag, value, base)) {
            result |= EXCLUDED_NAME_CONSTRAINT;
        }
    };
    // The subject, as a directory name - an empty one names nothing.
    let subject_contents = {
        let mut r = Reader::new(subject);
        r.expect(asn1::SEQUENCE).unwrap_or(&[])
    };
    if !subject_contents.is_empty() {
        one(DIRECTORY, subject_contents);
    }
    // Any email address in the subject is held to rfc822Name constraints
    // too, as RFC 5280 says.
    for email in subject_emails(subject_contents) {
        one(RFC822, email);
    }
    if let Some(names) = alt_names {
        let mut reader = Reader::new(names);
        while let Some(name) = reader.element() {
            match name.tag {
                RFC822 | DNS | IP => one(name.tag, name.body),
                DIRECTORY => {
                    let mut inner = Reader::new(name.body);
                    if let Some(n) = inner.expect(asn1::SEQUENCE) {
                        one(DIRECTORY, n);
                    }
                }
                _ => {}
            }
        }
    }
    result
}

/// Whether a name is caught by an excluded subtree. Wider than `within`
/// in the two places where a name can stand for others: a wildcard
/// dNSName `*.p` is excluded if the subtree is `p` or under it, since it
/// would cover names inside the subtree (found by the review); and a
/// directory name is excluded if it matches after ignoring string types
/// and ASCII case, so spelling an excluded name in a different string
/// type does not slip past it. Permitted subtrees keep the strict
/// comparison: for them, strict is what refuses.
fn excluded(tag: u8, name: &[u8], base: &[u8]) -> bool {
    if within(tag, name, base) {
        return true;
    }
    match tag {
        DNS => match name.strip_prefix(b"*.") {
            Some(parent) => {
                let base = base.strip_prefix(b".").unwrap_or(base);
                !base.is_empty() && within(DNS, base, parent)
            }
            None => false,
        },
        DIRECTORY => {
            let mut names = Reader::new(name);
            let mut bases = Reader::new(base);
            while !bases.done() {
                match (bases.expect(asn1::SET), names.expect(asn1::SET)) {
                    (Some(b), Some(n)) if loose_rdn(b) == loose_rdn(n) => {}
                    _ => return false,
                }
            }
            true
        }
        _ => false,
    }
}

/// An RDN's attributes as (type, value lower-cased and trimmed), sorted,
/// with the value's string type dropped.
fn loose_rdn(rdn: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut attributes = Reader::new(rdn);
    while let Some(attribute) = attributes.expect(asn1::SEQUENCE) {
        let mut fields = Reader::new(attribute);
        let oid = fields.expect(asn1::OID).unwrap_or(&[]).to_vec();
        let value = fields.element().map(|v| v.body).unwrap_or(&[]);
        let trimmed: Vec<u8> = value.trim_ascii().to_ascii_lowercase();
        out.push((oid, trimmed));
    }
    out.sort();
    out
}

/// emailAddress attributes (1.2.840.113549.1.9.1) in a Name.
fn subject_emails(name: &[u8]) -> Vec<&[u8]> {
    const EMAIL: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x01];
    let mut out = Vec::new();
    let mut rdns = Reader::new(name);
    while let Some(rdn) = rdns.expect(asn1::SET) {
        let mut attributes = Reader::new(rdn);
        while let Some(attribute) = attributes.expect(asn1::SEQUENCE) {
            let mut fields = Reader::new(attribute);
            if fields.expect(asn1::OID) == Some(EMAIL) {
                if let Some(value) = fields.element() {
                    out.push(value.body);
                }
            }
        }
    }
    out
}

/// Whether a name falls under a constraint's base, per RFC 5280's rules
/// for each form.
fn within(tag: u8, name: &[u8], base: &[u8]) -> bool {
    match tag {
        DNS => {
            // An empty base is every name. Otherwise the name is the
            // base or ends in "." + base; a base with a leading dot is
            // subdomains only.
            if base.is_empty() {
                return true;
            }
            let name = name.strip_suffix(b".").unwrap_or(name);
            if let Some(stripped) = base.strip_prefix(b".") {
                return name.len() > base.len() && ends_with_ci(name, base) && !stripped.is_empty();
            }
            if name.eq_ignore_ascii_case(base) {
                return true;
            }
            name.len() > base.len() && ends_with_ci(name, base) && name[name.len() - base.len() - 1] == b'.'
        }
        RFC822 => {
            // "user@host" is that mailbox; "host" any mailbox at that
            // host; ".domain" any mailbox at a host under it.
            let Some(at) = name.iter().rposition(|&c| c == b'@') else { return false };
            let host = &name[at + 1..];
            if base.contains(&b'@') {
                return name.eq_ignore_ascii_case(base);
            }
            if base.first() == Some(&b'.') {
                return host.len() > base.len() && ends_with_ci(host, base);
            }
            host.eq_ignore_ascii_case(base)
        }
        IP => {
            let half = base.len() / 2;
            if name.len() != half {
                return false;
            }
            (0..half).all(|i| name[i] & base[half + i] == base[i] & base[half + i])
        }
        DIRECTORY => {
            // The base's RDNs are a prefix of the name's, compared as
            // encoded. Byte comparison is stricter than RFC 5280's
            // string-preparation rules: a name that would match after
            // case folding but is spelled differently is refused, never
            // wrongly accepted.
            let mut names = Reader::new(name);
            let mut bases = Reader::new(base);
            while !bases.done() {
                match (bases.element(), names.element()) {
                    (Some(b), Some(n)) if b.whole == n.whole => {}
                    _ => return false,
                }
            }
            true
        }
        _ => false,
    }
}

fn ends_with_ci(name: &[u8], suffix: &[u8]) -> bool {
    name.len() >= suffix.len() && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// The host-matching rules, against cases worked out by hand - the yes
/// cases and, more importantly, the no cases.
pub fn agree() -> bool {
    let yes: [(&[u8], &[u8]); 5] = [
        (b"www.example.com", b"www.example.com"),
        (b"WWW.Example.COM", b"www.example.com"),
        (b"*.example.com", b"www.example.com"),
        (b"*.a.example.com", b"b.a.example.com"),
        (b"example.co.uk.", b"example.co.uk"),
    ];
    for (p, h) in yes {
        if !dns_matches(p, h) {
            return false;
        }
    }
    let no: [(&[u8], &[u8]); 9] = [
        (b"*.example.com", b"example.com"),
        (b"*.example.com", b"a.b.example.com"),
        (b"*.com", b"example.com"),
        (b"*", b"example.com"),
        (b"*.*.com", b"a.example.com"),
        (b"www.example.com", b"www.example.com.evil.com"),
        (b"w*.example.com", b"www.example.com"),
        (b"*.example.com", b".example.com"),
        (b"", b"example.com"),
    ];
    for (p, h) in no {
        if dns_matches(p, h) {
            return false;
        }
    }
    // Constraints: a subtree and what is and is not under it.
    if !within(DNS, b"a.muninn.test", b"muninn.test") || !within(DNS, b"muninn.test", b"muninn.test") {
        return false;
    }
    if within(DNS, b"evilmuninn.test", b"muninn.test") || within(DNS, b"muninn.test", b".muninn.test") {
        return false;
    }
    if !excluded(DNS, b"*.example.com", b"evil.example.com") || excluded(DNS, b"*.example.org", b"evil.example.com") {
        return false;
    }
    if !within(IP, &[10, 0, 2, 2], &[10, 0, 0, 0, 255, 0, 0, 0]) || within(IP, &[11, 0, 2, 2], &[10, 0, 0, 0, 255, 0, 0, 0]) {
        return false;
    }
    matches!(host(b"10.0.2.2"), Some(Host::Ip(ref a)) if a[..] == [10, 0, 2, 2])
        && matches!(host(b"::1"), Some(Host::Ip(ref a)) if a.len() == 16 && a[15] == 1)
        && host(b"bad host").is_none()
        && host(b"a..b").is_none()
}
