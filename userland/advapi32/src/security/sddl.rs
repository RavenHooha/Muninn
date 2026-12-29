//! Security descriptors as text: `O:BAG:SYD:P(A;OICI;GA;;;WD)`.
//!
//! An owner, a group, a DACL and a SACL, each at most once and in any
//! order; a list is its flags and then its entries, each
//! `(type;flags;rights;object;inherited object;trustee)` with a condition
//! or an attribute after it for the types that have one. What is not said
//! by the documentation - what is an error, which one, and what is let
//! pass - is as Windows 11 answers it, with two differences: text with
//! more than one thing wrong may name another of them, and a few things
//! Windows lets pass by accident (`D:(`, `S-1- 5-18`, `S-0-5-18`) are
//! refused.

use super::*;
use acl::*;
use alloc::vec::Vec;
use core::ffi::c_void;

type Parsed<T> = Result<T, u32>;

/// A list as read: `None` for NO_ACCESS_CONTROL, which is a list that is
/// there and is NULL.
struct List {
    control: u16,
    acl: Option<Vec<u8>>,
}

#[derive(Default)]
struct Parts {
    owner: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
    dacl: Option<List>,
    sacl: Option<List>,
}

const SPACE: u16 = b' ' as u16;

/// Without the spaces in front.
fn after_spaces(text: &[u16]) -> &[u16] {
    &text[text.iter().take_while(|&&c| c == SPACE).count()..]
}

/// Without the spaces behind.
fn before_spaces(text: &[u16]) -> &[u16] {
    &text[..text.len() - text.iter().rev().take_while(|&&c| c == SPACE).count()]
}

fn trimmed(text: &[u16]) -> &[u16] {
    before_spaces(after_spaces(text))
}

/// Where the next `X:` starts, or the end.
fn next_part(text: &[u16]) -> usize {
    text.iter().position(|&c| c == b':' as u16).map_or(text.len(), |n| n.saturating_sub(1))
}

/// The self-relative descriptor `text` describes.
pub fn parse(text: &[u16]) -> Parsed<Vec<u8>> {
    let mut parts = Parts::default();
    let mut rest = text;
    loop {
        rest = after_spaces(rest);
        let [letter, colon, after @ ..] = rest else {
            if rest.is_empty() {
                break;
            }
            return Err(ERROR_INVALID_PARAMETER);
        };
        if *colon != b':' as u16 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        rest = match u8::try_from(*letter).unwrap_or(0) {
            b'O' => {
                let (sid, rest) = part_sid(after, parts.owner.is_some())?;
                parts.owner = Some(sid);
                rest
            }
            b'G' => {
                let (sid, rest) = part_sid(after, parts.group.is_some())?;
                parts.group = Some(sid);
                rest
            }
            b'D' if parts.dacl.is_none() => {
                let (list, rest) = part_list(after, false)?;
                parts.dacl = Some(list);
                rest
            }
            b'S' if parts.sacl.is_none() => {
                let (list, rest) = part_list(after, true)?;
                parts.sacl = Some(list);
                rest
            }
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
    }
    Ok(descriptor(&parts))
}

/// Header, then the SACL, the DACL, the owner and the group: the order
/// Windows writes them in.
fn descriptor(parts: &Parts) -> Vec<u8> {
    let mut control = descriptor::SELF_RELATIVE;
    let mut out = alloc::vec![0u8; descriptor::RELATIVE_HEADER];
    let mut put = |field: usize, bytes: Option<&[u8]>| {
        let Some(bytes) = bytes else { return };
        let at = out.len() as u32;
        out[field..field + 4].copy_from_slice(&at.to_le_bytes());
        out.extend_from_slice(bytes);
    };
    for (field, list, present) in
        [(12, &parts.sacl, descriptor::SACL_PRESENT), (16, &parts.dacl, descriptor::DACL_PRESENT)]
    {
        if let Some(list) = list {
            control |= present | list.control;
            put(field, list.acl.as_deref());
        }
    }
    put(4, parts.owner.as_deref());
    put(8, parts.group.as_deref());
    out[0] = 1;
    out[2..4].copy_from_slice(&control.to_le_bytes());
    out
}

fn part_sid(text: &[u16], again: bool) -> Parsed<(Vec<u8>, &[u16])> {
    if again {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if text.len() < 2 {
        return Err(ERROR_NONE_MAPPED);
    }
    if let Some(sid) = text.get(..2).and_then(sid::named) {
        return Ok((sid, &text[2..]));
    }
    let end = next_part(text);
    Ok((sid::parse(&text[..end])?, &text[end..]))
}

fn part_list(text: &[u16], sacl: bool) -> Parsed<(List, &[u16])> {
    use descriptor::*;
    let mut rest = text;
    let mut control = 0;
    let mut null = false;
    let shift = sacl as u32;
    loop {
        rest = after_spaces(rest);
        const FLAGS: &[(&str, u16)] = &[
            ("NO_ACCESS_CONTROL", 0), ("AR", DACL_AUTO_INHERIT_REQ), ("AI", DACL_AUTO_INHERITED), ("P", DACL_PROTECTED),
        ];
        let found = FLAGS.iter().find(|(word, _)| rest.get(..word.len()).is_some_and(|r| is(r, word)));
        let Some((word, bit)) = found else { break };
        if null {
            return Err(ERROR_INVALID_PARAMETER);
        }
        control |= bit << shift;
        null |= *bit == 0;
        rest = &rest[word.len()..];
    }
    let conditional = scan(rest)?;
    let mut aces = Vec::new();
    let (mut count, mut spare, mut revision) = (0, 0, REVISION);
    while rest.first() == Some(&(b'(' as u16)) {
        if null {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let entry = ace_text(&rest[1..], sacl, conditional)?;
        aces.extend_from_slice(&entry.ace);
        if aces.len() > MOST {
            return Err(ERROR_ALLOTTED_SPACE_EXCEEDED);
        }
        count += 1;
        if entry.about_objects {
            revision = REVISION_OBJECTS;
            // Windows sets four bytes aside for an object entry's flags
            // and leaves them at the end of the list when there turn out
            // to be no GUIDs to flag.
            spare += if matches!(entry.ace[0], ALLOWED | DENIED | AUDIT) { 4 } else { 0 };
        }
        rest = entry.rest;
        rest = after_spaces(rest);
    }
    // Up to the next part. After the entries anything but another entry
    // is passed over; before them it is an error.
    let end = next_part(rest);
    if rest[..end].contains(&(b'(' as u16)) {
        return Err(ERROR_UNKNOWN_ACE_TYPE);
    }
    if count == 0 && end != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Unless it is what is left of an entry.
    if rest[..end].iter().any(|&c| c == b';' as u16 || c == b')' as u16) {
        return Err(ERROR_INVALID_ACL);
    }
    let acl = if null { None } else { Some(list(revision, &aces, count, spare)?) };
    Ok((List { control, acl }, &rest[end..]))
}

// ---- one entry ---------------------------------------------------------------

struct Entry<'a> {
    ace: Vec<u8>,
    /// Its type is one of those that can name a kind of object.
    about_objects: bool,
    rest: &'a [u16],
}

struct Kind {
    letters: &'static str,
    plain: u8,
    /// The type when a GUID is given, for those that can have one.
    object: Option<u8>,
    sacl: bool,
}

impl Kind {
    /// It has a condition or an attribute after the trustee.
    fn has_more(&self) -> bool {
        matches!(self.plain, ALLOWED_CALLBACK | DENIED_CALLBACK | AUDIT_CALLBACK | FILTER | ATTRIBUTE)
    }
}

const fn kind(letters: &'static str, plain: u8, object: Option<u8>, sacl: bool) -> Kind {
    Kind { letters, plain, object, sacl }
}

const KINDS: &[Kind] = &[
    kind("A", ALLOWED, None, false),
    kind("D", DENIED, None, false),
    kind("OA", ALLOWED, Some(ALLOWED_OBJECT), false),
    kind("OD", DENIED, Some(DENIED_OBJECT), false),
    kind("AU", AUDIT, None, true),
    kind("OU", AUDIT, Some(AUDIT_OBJECT), true),
    kind("XA", ALLOWED_CALLBACK, None, false),
    kind("XD", DENIED_CALLBACK, None, false),
    kind("ZA", ALLOWED_CALLBACK, Some(ALLOWED_CALLBACK_OBJECT), false),
    kind("XU", AUDIT_CALLBACK, None, true),
    kind("ML", LABEL, None, true),
    kind("RA", ATTRIBUTE, None, true),
    kind("SP", POLICY, None, true),
    kind("TL", TRUST, None, true),
    kind("FL", FILTER, None, true),
];

/// Alarms, which were never made: Windows knows the names and refuses
/// them.
const ALARMS: [&str; 3] = ["AL", "OL", "XL"];

const FLAGS: &[(&str, u8)] = &[("OI", 1), ("CI", 2), ("NP", 4), ("IO", 8), ("ID", INHERITED)];

const RIGHTS: &[(&str, u32)] = &[
    ("GA", 0x1000_0000), ("GX", 0x2000_0000), ("GW", 0x4000_0000), ("GR", 0x8000_0000),
    ("RC", 0x2_0000), ("SD", 0x1_0000), ("WD", 0x4_0000), ("WO", 0x8_0000),
    ("CC", 1), ("DC", 2), ("LC", 4), ("SW", 8), ("RP", 0x10), ("WP", 0x20), ("DT", 0x40), ("LO", 0x80), ("CR", 0x100),
    ("FA", 0x1F_01FF), ("FR", 0x12_0089), ("FW", 0x12_0116), ("FX", 0x12_00A0),
    ("KA", 0xF_003F), ("KR", 0x2_0019), ("KW", 0x2_0006), ("KX", 0x2_0019),
];
/// What a mandatory label's rights are: not what may be done, but what
/// may not be by something of lower integrity.
const LABEL_RIGHTS: &[(&str, u32)] = &[("NW", 1), ("NR", 2), ("NX", 4)];

/// The text of an entry after its `(`, into its bytes.
fn ace_text(text: &[u16], sacl: bool, conditional: bool) -> Parsed<Entry<'_>> {
    if !text.contains(&(b')' as u16)) {
        return Err(ERROR_INVALID_ACL);
    }
    let mut rest = text;
    let mut field = || -> Option<&[u16]> {
        let end = rest.iter().position(|&c| c == b';' as u16 || c == b')' as u16 || c == b'(' as u16)?;
        let (field, after) = rest.split_at(end);
        rest = after.strip_prefix(&[b';' as u16])?;
        Some(after_spaces(field))
    };
    let kind_text = field().ok_or(ERROR_INVALID_PARAMETER)?;
    if sacl && ALARMS.iter().any(|a| is(kind_text, a)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Something that only starts like a type is a type with something
    // wrong after it.
    let starts = |k: &&Kind| k.sacl == sacl && kind_text.get(..k.letters.len()).is_some_and(|t| is(t, k.letters));
    let Some(kind) = KINDS.iter().find(|k| is(kind_text, k.letters)) else {
        return Err(if KINDS.iter().any(|k| starts(&k)) { ERROR_INVALID_ACL } else { ERROR_UNKNOWN_ACE_TYPE });
    };
    if kind.sacl != sacl && !matches!(kind.letters, "AU" | "OU") {
        return Err(ERROR_UNKNOWN_ACE_TYPE);
    }
    let flags = flags(field().ok_or(ERROR_INVALID_ACL)?, kind)?;
    let mask = rights(field().ok_or(ERROR_INVALID_ACL)?, kind)?;
    let (object, inherited) = (field().ok_or(ERROR_INVALID_ACL)?, field().ok_or(ERROR_INVALID_ACL)?);
    let end = rest.iter().position(|&c| c == b';' as u16 || c == b')' as u16).ok_or(ERROR_INVALID_ACL)?;
    let trustee = after_spaces(&rest[..end]);
    rest = &rest[end..];

    if kind.plain == AUDIT && !sacl {
        return Err(ERROR_INVALID_ACL);
    }
    if kind.object.is_none() && !(object.is_empty() && inherited.is_empty()) {
        return Err(ERROR_INVALID_ACL);
    }
    let guids = [guid(object)?, guid(inherited)?];
    if trustee.is_empty() {
        return Err(if conditional { ERROR_INVALID_SID } else { ERROR_NONE_MAPPED });
    }
    // Two letters may have spaces after them, and a SID not.
    let sid = match trustee.get(..2).and_then(sid::named) {
        Some(sid) if after_spaces(&trustee[2..]).is_empty() => sid,
        _ => sid::parse(trustee)?,
    };
    let fits = match kind.plain {
        LABEL => sid::authority(&sid) == 16 && mask & !7 == 0,
        POLICY => sid::authority(&sid) == 17 && mask == 0,
        TRUST => sid::authority(&sid) == 19 && mask & !0xFF_FFFF == 0,
        FILTER => {
            let whose = if flags & TRUST_PROTECTED != 0 { sid::authority(&sid) == 19 } else { sid == sid::EVERYONE };
            whose && mask & !0xFF_FFFF == 0
        }
        _ => true,
    };
    if !fits {
        return Err(ERROR_INVALID_PARAMETER);
    }

    // What some types have after the trustee, and the others must not.
    let extra = match kind.plain {
        _ if kind.has_more() => {
            let after = rest.strip_prefix(&[b';' as u16]).ok_or(ERROR_INVALID_ACL)?;
            let after = after_spaces(after);
            let (bytes, used) = if kind.plain == ATTRIBUTE {
                if mask != 0 || sid != sid::EVERYONE {
                    return Err(ERROR_INVALID_ACL);
                }
                attribute(after)?
            } else {
                condition::parse(after)?
            };
            rest = after_spaces(&after[used..]);
            // Its end, and not one parenthesis more.
            let close = |t: &[u16]| t.first() == Some(&(b')' as u16));
            if !close(rest) || close(after_spaces(&rest[1..])) {
                return Err(ERROR_INVALID_ACL);
            }
            bytes
        }
        _ => Vec::new(),
    };
    let rest = rest.strip_prefix(&[b')' as u16]).ok_or(ERROR_INVALID_PARAMETER)?;

    let ace = match kind.object {
        Some(object) if guids.iter().any(Option::is_some) => {
            let present = guids[0].is_some() as u32 * TYPE_PRESENT + guids[1].is_some() as u32 * INHERITED_TYPE_PRESENT;
            let bytes = |g: &Option<[u8; 16]>| g.map_or(Vec::new(), |g| g.to_vec());
            ace(object, flags, mask,
                &[&present.to_le_bytes(), &bytes(&guids[0]), &bytes(&guids[1]), &sid, &extra])?
        }
        // Room for the flags that say which GUIDs there are, which with
        // none is not used: inside an entry with a condition, and after
        // one without (see `spare`).
        Some(_) if !extra.is_empty() => ace(kind.plain, flags, mask, &[&sid, &extra, &[0; 4]])?,
        _ => ace(kind.plain, flags, mask, &[&sid, &extra])?,
    };
    Ok(Entry { ace, about_objects: kind.object.is_some(), rest })
}

/// A list with a condition or an attribute anywhere in it is looked over
/// for its parentheses before anything in it is read: every entry ends
/// where its `(` is closed, with no other `)` after. Whether it is such a
/// list.
fn scan(mut text: &[u16]) -> Parsed<bool> {
    let mut conditional = false;
    while text.first() == Some(&(b'(' as u16)) {
        let letters = after_spaces(&text[1..]);
        let more = KINDS.iter().any(|k| k.has_more() && letters.get(..2).is_some_and(|t| is(t, k.letters)));
        conditional |= more;
        let (mut depth, mut quoted, mut end) = (0, false, None);
        for (i, &c) in text.iter().enumerate() {
            match u8::try_from(c).unwrap_or(0) {
                b'"' if more => quoted = !quoted,
                b'(' if !quoted => depth += 1,
                b')' if !quoted => depth -= 1,
                _ => (),
            }
            if depth == 0 {
                end = Some(i + 1);
                break;
            }
        }
        match end {
            Some(end) => text = after_spaces(&text[end..]),
            None if conditional => return Err(ERROR_INVALID_ACL),
            None => return Ok(false),
        }
        if conditional && text.first() == Some(&(b')' as u16)) {
            return Err(ERROR_INVALID_ACL);
        }
    }
    Ok(conditional)
}

/// Only an audit has the bits for what it audits, only an entry that
/// allows is critical, and TRUST_PROTECTED_FILTER, which is the bit of
/// SUCCESSFUL_ACCESS, is a filter's.
const TRUST_PROTECTED: u8 = 0x40;
const CRITICAL: u8 = 0x20;

fn flags(mut text: &[u16], kind: &Kind) -> Parsed<u8> {
    let mut flags = 0;
    while let Some(&c) = text.first() {
        if c == SPACE {
            text = after_spaces(text);
        }
        let two = text.get(..2).ok_or(ERROR_INVALID_FLAGS)?;
        let bit = match kind.plain {
            FILTER if is(two, "TP") => TRUST_PROTECTED,
            AUDIT | AUDIT_CALLBACK if is(two, "SA") => 0x40,
            AUDIT | AUDIT_CALLBACK if is(two, "FA") => 0x80,
            ALLOWED if kind.object.is_none() && is(two, "CR") => CRITICAL,
            _ => FLAGS.iter().find(|(l, _)| is(two, l)).ok_or(ERROR_INVALID_FLAGS)?.1,
        };
        flags |= bit;
        text = &text[2..];
    }
    Ok(flags)
}

/// Pairs of letters and numbers, in any mixture, all of them together.
fn rights(mut text: &[u16], kind: &Kind) -> Parsed<u32> {
    let names = if kind.plain == LABEL { LABEL_RIGHTS } else { RIGHTS };
    let mut mask = 0;
    while let Some(&c) = text.first() {
        if c == SPACE {
            text = after_spaces(text);
            if text.is_empty() {
                return Err(ERROR_INVALID_ACL);
            }
        } else if let Some((v, used)) = number(text) {
            mask |= v;
            text = &text[used..];
        } else {
            let two = text.get(..2).ok_or(ERROR_INVALID_ACL)?;
            mask |= names.iter().find(|(l, _)| is(two, l)).ok_or(ERROR_INVALID_ACL)?.1;
            text = &text[2..];
        }
    }
    Ok(mask)
}

/// A number as C reads one: a sign, `0x` for hexadecimal, `0` for octal,
/// as many digits as follow, and the largest for one that is too large.
fn number(text: &[u16]) -> Option<(u32, usize)> {
    let digit = |i: usize, base: u32| {
        text.get(i).and_then(|&c| char::from_u32(c as u32)).filter(char::is_ascii).and_then(|c| c.to_digit(base))
    };
    let negative = text.first() == Some(&(b'-' as u16));
    let signed = negative || text.first() == Some(&(b'+' as u16));
    let mut i = signed as usize;
    digit(i, 10)?;
    let mut base = 10;
    if digit(i, 10) == Some(0) {
        base = 8;
        if text.get(i + 1).is_some_and(|&c| c == b'x' as u16 || c == b'X' as u16) && digit(i + 2, 16).is_some() {
            base = 16;
            i += 2;
        }
    }
    let (mut v, mut over) = (0u32, false);
    while let Some(d) = digit(i, base) {
        match v.checked_mul(base).and_then(|v| v.checked_add(d)) {
            Some(more) => v = more,
            None => over = true,
        }
        i += 1;
    }
    let v = if over { u32::MAX } else { v };
    Some((if negative { v.wrapping_neg() } else { v }, i))
}

/// `bf967aba-0de6-11d0-a285-00aa003049e2`, without braces.
fn guid(text: &[u16]) -> Parsed<Option<[u8; 16]>> {
    if text.is_empty() {
        return Ok(None);
    }
    let bad = RPC_S_INVALID_STRING_UUID;
    if text.len() != 36 {
        return Err(bad);
    }
    // Where each byte's two digits are, the first three fields backwards.
    const AT: [usize; 16] = [6, 4, 2, 0, 11, 9, 16, 14, 19, 21, 24, 26, 28, 30, 32, 34];
    if [8, 13, 18, 23].iter().any(|&i| text[i] != b'-' as u16) {
        return Err(bad);
    }
    let digit = |i: usize| char::from_u32(text[i] as u32).and_then(|c| c.to_digit(16)).ok_or(bad);
    let mut guid = [0u8; 16];
    for (byte, at) in guid.iter_mut().zip(AT) {
        *byte = (digit(at)? << 4 | digit(at + 1)?) as u8;
    }
    Ok(Some(guid))
}

/// `("Project",TS,0,"Windows","SQL")` as a resource attribute's entry
/// holds it, and how much text that was.
fn attribute(text: &[u16]) -> Parsed<(Vec<u8>, usize)> {
    const BAD: u32 = ERROR_INVALID_ACL;
    let mut at = 0;
    let spaces = |at: &mut usize| *at += text[*at..].iter().take_while(|&&c| condition::space(c)).count();
    let take = |at: &mut usize, c: u8| {
        spaces(at);
        let is = text.get(*at) == Some(&(c as u16));
        *at += is as usize;
        is.then_some(()).ok_or(BAD)
    };
    // A value or a word: up to the comma or the parenthesis after it.
    let word = |at: &mut usize| {
        spaces(at);
        let n = text[*at..].iter().take_while(|&&c| c != b',' as u16 && c != b')' as u16).count();
        let word = &text[*at..*at + n];
        *at += n;
        trimmed(word)
    };
    take(&mut at, b'(')?;
    take(&mut at, b'"')?;
    let mut name = Vec::new();
    while let Some((c, n)) = condition::name_character(&text[at..]) {
        name.push(c);
        at += n;
    }
    if name.is_empty() {
        return Err(BAD);
    }
    // The name ends where a NUL was written into it.
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    name.truncate(end);
    name.push(0);
    if text.get(at) != Some(&(b'"' as u16)) {
        return Err(BAD);
    }
    at += 1;
    take(&mut at, b',')?;
    const TYPES: &[(&str, u16)] = &[("TI", 1), ("TU", 2), ("TS", 3), ("TD", 5), ("TB", 6), ("TX", 0x10)];
    let letters = word(&mut at);
    let kind = TYPES.iter().find(|(l, _)| is(letters, l)).ok_or(BAD)?.1;
    take(&mut at, b',')?;
    let flags = wide_number(word(&mut at))?;
    if flags.1 || flags.0 > u32::MAX as u64 {
        return Err(if flags.1 { BAD } else { ERROR_ARITHMETIC_OVERFLOW });
    }
    let flags = flags.0 as u32;
    if flags & 0xFFC0 != 0 {
        return Err(BAD);
    }

    let mut values: Vec<Vec<u8>> = Vec::new();
    while take(&mut at, b',').is_ok() {
        values.push(match kind {
            1 | 2 | 6 => {
                let (v, negative) = wide_number(word(&mut at))?;
                let v = match kind {
                    1 if v > i64::MAX as u64 + negative as u64 => return Err(ERROR_ARITHMETIC_OVERFLOW),
                    6 if v > 1 || negative && v != 0 => return Err(BAD),
                    _ if negative => v.wrapping_neg(),
                    _ => v,
                };
                v.to_le_bytes().to_vec()
            }
            3 => {
                take(&mut at, b'"')?;
                let n = text[at..].iter().position(|&c| c == b'"' as u16).ok_or(BAD)?;
                let s = &text[at..at + n];
                at += n + 1;
                s.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect()
            }
            _ => {
                let word = word(&mut at);
                if word.contains(&(b'(' as u16)) {
                    return Err(BAD);
                }
                let bytes = if kind == 5 { sid::parse(word)? } else { condition::octets(word).ok_or(BAD)? };
                let mut counted = (bytes.len() as u32).to_le_bytes().to_vec();
                counted.extend_from_slice(&bytes);
                counted
            }
        });
    }
    take(&mut at, b')')?;
    if values.is_empty() {
        return Err(BAD);
    }

    let mut offset = 16 + 4 * values.len();
    let mut out = Vec::new();
    out.extend_from_slice(&(offset as u32).to_le_bytes());
    out.extend_from_slice(&(kind as u32).to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
    offset += name.len() * 2;
    for v in &values {
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += v.len();
    }
    out.extend(name.iter().flat_map(|c| c.to_le_bytes()));
    for v in &values {
        out.extend_from_slice(v);
    }
    if out.len() > MOST {
        return Err(ERROR_ALLOTTED_SPACE_EXCEEDED);
    }
    Ok((out, at))
}

/// A whole word as a number of up to 64 bits, and whether it had a minus.
fn wide_number(text: &[u16]) -> Parsed<(u64, bool)> {
    let (negative, digits) = match text {
        [c, rest @ ..] if *c == b'-' as u16 => (true, rest),
        [c, rest @ ..] if *c == b'+' as u16 => (false, rest),
        _ => (false, text),
    };
    let (digits, base) = match digits {
        [z, x, rest @ ..] if *z == b'0' as u16 && (*x == b'x' as u16 || *x == b'X' as u16) => (rest, 16),
        [z, _, ..] if *z == b'0' as u16 => (digits, 8),
        _ => (digits, 10),
    };
    if digits.is_empty() {
        return Err(ERROR_INVALID_ACL);
    }
    let mut v = 0u64;
    for &c in digits {
        let d = char::from_u32(c as u32).and_then(|c| c.to_digit(base)).ok_or(ERROR_INVALID_ACL)?;
        v = v.checked_mul(base as u64).and_then(|v| v.checked_add(d as u64)).ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    }
    Ok((v, negative))
}

// ---- the call --------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
    text: *const u16, revision: u32, out: *mut *mut c_void, size: *mut u32,
) -> i32 {
    if text.is_null() || out.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if revision != 1 {
        return no(ERROR_UNKNOWN_REVISION);
    }
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    let mut length = 0;
    let done = parse(unsafe { wide(text) }).and_then(|bytes| {
        let copy = local_copy(&bytes);
        if copy.is_null() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        length = bytes.len() as u32;
        unsafe { out.write_unaligned(copy as *mut c_void) };
        Ok(())
    });
    if !size.is_null() {
        unsafe { size.write_unaligned(length) };
    }
    answer(done)
}
