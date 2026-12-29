//! Certificate names as text: what `CertGetNameStringW` picks out of a
//! certificate, and a whole distinguished name written on one line the
//! way `CertNameToStr` writes it.
//!
//! Only for people and for searching by text. Nothing is decided to be
//! trusted, or to be for a host, from what comes out of here: names.rs
//! compares names as they are encoded.
//!
//! Punycode is left as it is. CERT_NAME_STR_ENABLE_PUNYCODE_FLAG asks
//! for `xn--` host names to be turned back into the letters they stand
//! for; there is no decoder here, and the encoded name is still the
//! right name.

use crate::asn1::{self, Reader};
use alloc::string::String;
use alloc::vec::Vec;

const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const ORGANIZATION: &[u8] = &[0x55, 0x04, 0x0A];
const ORGANIZATIONAL_UNIT: &[u8] = &[0x55, 0x04, 0x0B];
const EMAIL_ADDRESS: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x01];
/// szOID_NT_PRINCIPAL_NAME, 1.3.6.1.4.1.311.20.2.3.
const PRINCIPAL_NAME: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x14, 0x02, 0x03];

/// The short names of attributes, as the documentation for
/// `CertNameToStr` and RFC 1779 give them. State is `S`, not `ST`.
const SHORT: [(&[u8], &str); 14] = [
    (COMMON_NAME, "CN"),
    (&[0x55, 0x04, 0x04], "SN"),
    (&[0x55, 0x04, 0x05], "SERIALNUMBER"),
    (&[0x55, 0x04, 0x06], "C"),
    (&[0x55, 0x04, 0x07], "L"),
    (&[0x55, 0x04, 0x08], "S"),
    (&[0x55, 0x04, 0x09], "STREET"),
    (ORGANIZATION, "O"),
    (ORGANIZATIONAL_UNIT, "OU"),
    (&[0x55, 0x04, 0x0C], "T"),
    (&[0x55, 0x04, 0x2A], "G"),
    (&[0x55, 0x04, 0x2B], "I"),
    (EMAIL_ADDRESS, "E"),
    (&[0x09, 0x92, 0x26, 0x89, 0x93, 0xF2, 0x2C, 0x64, 0x01, 0x19], "DC"),
];

pub const SIMPLE: u32 = 1;
const OID_NAME: u32 = 2;
const X500_NAME: u32 = 3;
const SEMICOLON: u32 = 0x4000_0000;
const NO_PLUS: u32 = 0x2000_0000;
const NO_QUOTING: u32 = 0x1000_0000;
const CRLF: u32 = 0x0800_0000;
const REVERSE: u32 = 0x0200_0000;
/// Also CERT_NAME_DISABLE_IE4_UTF8_FLAG, the same bit for the same thing.
const NOT_UTF8: u32 = 0x0001_0000;

struct Attribute<'a> {
    oid: &'a [u8],
    tag: u8,
    value: &'a [u8],
}

/// A Name, taken apart: its RDNs in order, each with its attributes.
fn rdns(name: &[u8]) -> Option<Vec<Vec<Attribute<'_>>>> {
    let mut outer = Reader::new(name);
    let mut list = outer.sequence()?;
    if !outer.done() {
        return None;
    }
    let mut out = Vec::new();
    while !list.done() {
        let mut set = Reader::new(list.expect(asn1::SET)?);
        let mut attributes = Vec::new();
        while !set.done() {
            let mut fields = Reader::new(set.expect(asn1::SEQUENCE)?);
            let oid = fields.expect(asn1::OID)?;
            let value = fields.element()?;
            if !fields.done() {
                return None;
            }
            attributes.push(Attribute { oid, tag: value.tag, value: value.body });
        }
        out.push(attributes);
    }
    Some(out)
}

/// Bytes that are one character each, ASCII and Latin-1.
fn narrow(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// An attribute's value as text, by the string type it is encoded in.
/// None for one that is not a string.
fn text(tag: u8, value: &[u8], flags: u32) -> Option<String> {
    Some(match tag {
        // NumericString, PrintableString, IA5String, VisibleString,
        // GeneralString.
        0x12 | 0x13 | 0x16 | 0x1A | 0x1B => narrow(value),
        // UTF8String.
        0x0C => String::from_utf8_lossy(value).into_owned(),
        // T61String: UTF-8 if it is, because that is what was put in
        // them, and otherwise a character a byte.
        0x14 => match core::str::from_utf8(value) {
            Ok(s) if flags & NOT_UTF8 == 0 => String::from(s),
            _ => narrow(value),
        },
        // BMPString, UTF-16 with the high byte first.
        0x1E if value.len() % 2 == 0 => {
            let units = value.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
            char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
        }
        // UniversalString, four bytes each.
        0x1C if value.len() % 4 == 0 => value
            .chunks_exact(4)
            .map(|c| char::from_u32(u32::from_be_bytes([c[0], c[1], c[2], c[3]])).unwrap_or('\u{FFFD}'))
            .collect(),
        _ => return None,
    })
}

/// The same for a whole name, where a value that is not a string is
/// written in hexadecimal after a `#`.
fn shown(a: &Attribute, flags: u32) -> (String, bool) {
    if let Some(t) = text(a.tag, a.value, flags) {
        return (t, true);
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::from("#");
    for b in a.value {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    (out, false)
}

/// A distinguished name on one line. `style` is CertNameToStr's
/// dwStrType: how much to say of what each part is, and how to separate
/// them. A name that does not decode is an empty string.
pub fn name_text(name: &[u8], style: u32) -> String {
    let Some(mut list) = rdns(name) else { return String::new() };
    if style & REVERSE != 0 {
        list.reverse();
    }
    let between = if style & CRLF != 0 { "\r\n" } else if style & SEMICOLON != 0 { "; " } else { ", " };
    let plus = if style & NO_PLUS != 0 { " " } else { " + " };
    let mut out = String::new();
    for (i, attributes) in list.iter().enumerate() {
        if i > 0 {
            out.push_str(between);
        }
        for (k, a) in attributes.iter().enumerate() {
            if k > 0 {
                out.push_str(plus);
            }
            let short = SHORT.iter().find(|s| s.0 == a.oid);
            match (style & 0xFFFF, short) {
                (X500_NAME, Some(s)) => {
                    out.push_str(s.1);
                    out.push('=');
                }
                (OID_NAME | X500_NAME, _) => {
                    if style & 0xFFFF == X500_NAME {
                        out.push_str("OID.");
                    }
                    out.push_str(&crate::cert::oid_text(a.oid).map(|t| narrow(&t)).unwrap_or_default());
                    out.push('=');
                }
                _ => {}
            }
            let (value, is_text) = shown(a, style);
            if is_text && style & NO_QUOTING == 0 && needs_quotes(&value) {
                out.push('"');
                for c in value.chars() {
                    if c == '"' {
                        out.push('"');
                    }
                    out.push(c);
                }
                out.push('"');
            } else {
                out.push_str(&value);
            }
        }
    }
    out
}

fn needs_quotes(value: &str) -> bool {
    value.is_empty()
        || value.starts_with(char::is_whitespace)
        || value.ends_with(char::is_whitespace)
        || value.contains([',', '+', '=', '"', '\n', '<', '>', '#', ';'])
}

/// The last attribute of a kind in a name: names run from the general to
/// the particular, and where Windows is asked for one of several it gives
/// the last (tools/certcheck holds this to it).
fn attribute(name: &[u8], oid: &[u8], flags: u32) -> Option<String> {
    let list = rdns(name)?;
    let a = list.iter().flatten().filter(|a| a.oid == oid).last()?;
    Some(shown(a, flags).0)
}

/// The names in a GeneralNames list, by tag.
fn alternatives<'a>(alt: Option<&'a [u8]>, tag: u8) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut reader = Reader::new(alt.unwrap_or_default());
    while !reader.done() {
        let Some(e) = reader.element() else { break };
        if e.tag == tag {
            out.push(e.body);
        }
    }
    out
}

/// One side of a certificate, subject or issuer: its distinguished name
/// and the contents of its alternative names, if it has them.
pub struct Party<'a> {
    pub name: &'a [u8],
    pub alt: Option<&'a [u8]>,
}

const RFC822: u8 = 0x81;
const DNS: u8 = 0x82;
const URL: u8 = 0x86;
const DIRECTORY: u8 = 0xA4;
const OTHER: u8 = 0xA0;

/// What `CertGetNameStringW` is asked for, by its dwType.
pub enum Wanted<'a> {
    Email,
    /// The whole name, in a style.
    Rdn(u32),
    Attribute(&'a [u8]),
    SimpleDisplay,
    Dns,
    Url,
    Principal,
}

/// The string of a kind, or None if the certificate has none.
pub fn find(party: &Party, wanted: &Wanted, flags: u32) -> Option<String> {
    let first = |tag: u8| alternatives(party.alt, tag).first().map(|b| narrow(b));
    // The name, or if that is empty the first directory name among the
    // alternatives.
    let empty = rdns(party.name).is_none_or(|l| l.is_empty());
    let directory = alternatives(party.alt, DIRECTORY).first().copied();
    let name = if empty { directory.unwrap_or(party.name) } else { party.name };
    match wanted {
        Wanted::Email => first(RFC822).or_else(|| attribute(party.name, EMAIL_ADDRESS, flags)),
        Wanted::Rdn(style) => Some(name_text(name, *style)),
        Wanted::Attribute(oid) => attribute(name, oid, flags),
        Wanted::SimpleDisplay => [COMMON_NAME, ORGANIZATIONAL_UNIT, ORGANIZATION, EMAIL_ADDRESS]
            .iter()
            .find_map(|oid| attribute(name, oid, flags))
            .or_else(|| first(RFC822))
            .or_else(|| rdns(name)?.iter().flatten().next().map(|a| shown(a, flags).0)),
        Wanted::Dns => first(DNS).or_else(|| attribute(party.name, COMMON_NAME, flags)),
        Wanted::Url => first(URL),
        Wanted::Principal => alternatives(party.alt, OTHER).iter().find_map(|body| {
            // OtherName: the identifier, then [0] around the value.
            let mut fields = Reader::new(body);
            if fields.expect(asn1::OID)? != PRINCIPAL_NAME {
                return None;
            }
            let mut inner = Reader::new(fields.expect(0xA0)?);
            let value = inner.element()?;
            text(value.tag, value.body, flags)
        }),
    }
}

/// Every DNS name, for CERT_NAME_SEARCH_ALL_NAMES_FLAG: those among the
/// alternatives, or the common name when there are none.
pub fn all_dns(party: &Party, flags: u32) -> Vec<String> {
    let list = alternatives(party.alt, DNS);
    if list.is_empty() {
        return attribute(party.name, COMMON_NAME, flags).into_iter().collect();
    }
    list.iter().map(|b| narrow(b)).collect()
}
