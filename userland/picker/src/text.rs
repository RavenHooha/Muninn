//! Text as the picker holds it: UTF-16, because that is what the window
//! and file calls it is built on take, and UTF-8 on the wire.

use alloc::vec::Vec;

/// UTF-8 as UTF-16. Bytes that are not UTF-8 become U+FFFD, one each.
pub fn wide(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match core::str::from_utf8(rest) {
            Ok(s) => {
                out.extend(s.encode_utf16());
                break;
            }
            Err(e) => {
                let good = e.valid_up_to();
                // Checked a moment ago.
                out.extend(unsafe { core::str::from_utf8_unchecked(&rest[..good]) }.encode_utf16());
                out.push(0xFFFD);
                rest = &rest[good + e.error_len().unwrap_or(rest.len() - good).max(1)..];
            }
        }
    }
    out
}

/// UTF-16 as UTF-8. Half of a pair on its own becomes U+FFFD.
pub fn narrow(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    for c in char::decode_utf16(units.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        let mut four = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut four).as_bytes());
    }
    out
}

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// A letter as its small form, for the letters a file name is likely to
/// have: ASCII, Latin-1 and the rest of Latin, Greek and Cyrillic where
/// the two forms are a fixed distance apart. Enough to match a name typed
/// in the other case; the order files are listed in is the system's
/// (`CompareStringOrdinal`), not this.
pub fn lower(c: u16) -> u16 {
    match c {
        0x41..=0x5A | 0xC0..=0xD6 | 0xD8..=0xDE | 0x391..=0x3A1 | 0x3A3..=0x3AB | 0x410..=0x42F => c + 32,
        0x400..=0x40F => c + 80,
        0x100..=0x17F if c & 1 == 0 && !(0x138..=0x148).contains(&c) && c != 0x130 && c != 0x178 => c + 1,
        _ => c,
    }
}

pub fn same(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| lower(x) == lower(y))
}

pub fn begins(text: &[u16], with: &[u16]) -> bool {
    text.len() >= with.len() && same(&text[..with.len()], with)
}

/// Whether a name fits a pattern: `*` for any run of letters, `?` for any
/// one, everything else itself whatever its case. `*.*` fits a name with
/// no dot in it too, as it always has.
pub fn fits(pattern: &[u16], name: &[u16]) -> bool {
    const STAR: u16 = b'*' as u16;
    const ANY: u16 = b'?' as u16;
    if pattern == [STAR, b'.' as u16, STAR] {
        return true;
    }
    // Where to go back to when what follows a star does not fit.
    let (mut p, mut n) = (0, 0);
    let mut back: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == STAR {
            back = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == ANY || lower(pattern[p]) == lower(name[n])) {
            p += 1;
            n += 1;
        } else if let Some((bp, bn)) = back {
            back = Some((bp, bn + 1));
            p = bp + 1;
            n = bn + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == STAR)
}

/// A number as text.
pub fn number(mut v: u64) -> Vec<u16> {
    let mut digits = Vec::new();
    loop {
        digits.push(b'0' as u16 + (v % 10) as u16);
        v /= 10;
        if v == 0 {
            break;
        }
    }
    digits.reverse();
    digits
}

/// A number from text that is nothing but digits.
pub fn parsed(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text.len() > 18 || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(text.iter().fold(0u64, |v, &d| v * 10 + (d - b'0') as u64))
}

/// A size as a person reads one: bytes up to a thousand, then one place
/// of kilo-, mega- and gigabytes of 1024.
pub fn size(bytes: u64) -> Vec<u16> {
    if bytes < 1000 {
        let mut t = number(bytes);
        t.extend(w(" B"));
        return t;
    }
    let (mut unit, mut tenths) = (0, bytes * 10 / 1024);
    while tenths >= 10000 && unit < 3 {
        tenths /= 1024;
        unit += 1;
    }
    let mut t = number(tenths / 10);
    if tenths < 1000 {
        t.push(b'.' as u16);
        t.push(b'0' as u16 + (tenths % 10) as u16);
    }
    t.extend(w([" KB", " MB", " GB", " TB"][unit]));
    t
}
