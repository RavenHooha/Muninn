//! The condition of a conditional entry: `(@User.Title == "PM" && (Exists
//! a))` into the bytes an entry carries ([MS-DTYP] 2.4.4.17).
//!
//! The bytes are `artx`, then the expression with every operator after
//! its operands, padded to four bytes. What is a name, what is a value and
//! what may stand where was settled against Windows, whose own parser is
//! narrower than the published grammar in places (`Exists` does not take
//! `@User.`; a plain name cannot be compared with another plain name) and
//! wider in others (`1a` is a name).
//!
//! Nothing here evaluates one: no access is checked.

use super::*;
use alloc::vec::Vec;

pub const SIGNATURE: &[u8] = b"artx";

/// Parentheses inside parentheses. Windows stops at 253.
const DEEPEST: u32 = 253;

type Parsed<T> = Result<T, u32>;
const BAD: u32 = ERROR_INVALID_ACL;

struct Parser<'a> {
    text: &'a [u16],
    at: usize,
    out: Vec<u8>,
    depth: u32,
}

/// What an operand turned out to be, for what may follow it.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    /// An attribute alone: it can still be compared.
    Attribute,
    /// Something that is true or false.
    Condition,
}

/// The operators written as words, and whether they stand between two
/// operands.
const WORDS: &[(&str, u8)] = &[
    ("Exists", 0x87), ("Not_Exists", 0x8D),
    ("Member_of", 0x89), ("Device_Member_of", 0x8A), ("Member_of_Any", 0x8B), ("Device_Member_of_Any", 0x8C),
    ("Not_Member_of", 0x90), ("Not_Device_Member_of", 0x91), ("Not_Member_of_Any", 0x92),
    ("Not_Device_Member_of_Any", 0x93),
];
const BETWEEN: &[(&str, u8)] = &[("Contains", 0x86), ("Any_of", 0x88), ("Not_Contains", 0x8E), ("Not_Any_of", 0x8F)];

pub fn space(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(char::is_whitespace)
}

/// What may follow an operator that is a word.
fn ends_word(next: Option<&u16>) -> bool {
    next.is_none_or(|&c| space(c) || b"(){".iter().any(|&b| b as u16 == c))
}

fn letter_or_digit(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(char::is_alphanumeric)
}

/// A character of a plain name.
fn plain(c: u16) -> bool {
    letter_or_digit(c) || b"./:@_".iter().any(|&b| b as u16 == c)
}

/// A character that may stand for itself after `@User.`, and in a
/// resource attribute's name. The others are written `%` and four digits.
fn literal(c: u16) -> bool {
    letter_or_digit(c) || b"#$'*+,-./:;?@[\\]^_`{}~".iter().any(|&b| b as u16 == c)
}

/// One character of such a name, and how much text it took.
pub fn name_character(text: &[u16]) -> Option<(u16, usize)> {
    let c = *text.first()?;
    if literal(c) {
        return Some((c, 1));
    }
    if c != b'%' as u16 {
        return None;
    }
    let mut v = 0;
    for &d in text.get(1..5)? {
        v = v << 4 | char::from_u32(d as u32)?.to_digit(16)?;
    }
    // Only what cannot be written plainly.
    (!literal(v as u16)).then_some((v as u16, 5))
}

/// Pairs of hexadecimal digits, after any number of `#`, which each
/// count as a zero digit; an odd one gets a zero in front.
pub fn octets(text: &[u16]) -> Option<Vec<u8>> {
    let mut digits = Vec::with_capacity(text.len() + 1);
    let hashes = text.iter().take_while(|&&c| c == b'#' as u16).count();
    for (i, &c) in text.iter().enumerate() {
        digits.push(if i < hashes { 0 } else { char::from_u32(c as u32)?.to_digit(16)? as u8 });
    }
    if digits.len() % 2 != 0 {
        digits.insert(0, 0);
    }
    Some(digits.chunks_exact(2).map(|p| p[0] << 4 | p[1]).collect())
}

/// The condition `text` starts with, and how much of it that is. The
/// parentheses around it are part of it.
pub fn parse(text: &[u16]) -> Parsed<(Vec<u8>, usize)> {
    let mut p = Parser { text, at: 0, out: SIGNATURE.to_vec(), depth: 0 };
    if !p.take(b'(') {
        return Err(BAD);
    }
    p.expression()?;
    p.close()?;
    let mut out = p.out;
    out.resize(out.len().next_multiple_of(4), 0);
    Ok((out, p.at))
}

impl Parser<'_> {
    fn peek(&self) -> u16 {
        self.text.get(self.at).copied().unwrap_or(0)
    }

    fn spaces(&mut self) {
        while space(self.peek()) {
            self.at += 1;
        }
    }

    fn take(&mut self, c: u8) -> bool {
        let is = self.peek() == c as u16;
        self.at += is as usize;
        is
    }

    fn take_two(&mut self, c: u8) -> bool {
        let is = self.text.get(self.at..self.at + 2) == Some(&[c as u16, c as u16]);
        self.at += 2 * is as usize;
        is
    }

    fn close(&mut self) -> Parsed<()> {
        self.spaces();
        self.take(b')').then_some(()).ok_or(BAD)
    }

    fn deeper(&mut self) -> Parsed<()> {
        self.depth += 1;
        (self.depth < DEEPEST).then_some(()).ok_or(BAD)
    }

    fn counted(&mut self, kind: u8, bytes: &[u8]) {
        self.out.push(kind);
        self.out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        self.out.extend_from_slice(bytes);
    }

    /// `a && b || c`: `&&` binds closer.
    fn expression(&mut self) -> Parsed<Is> {
        let mut is = self.all_of()?;
        loop {
            self.spaces();
            if !self.take_two(b'|') {
                return Ok(is);
            }
            self.all_of()?;
            self.out.push(0xA1);
            is = Is::Condition;
        }
    }

    fn all_of(&mut self) -> Parsed<Is> {
        let mut is = self.term()?;
        loop {
            self.spaces();
            if !self.take_two(b'&') {
                return Ok(is);
            }
            self.term()?;
            self.out.push(0xA0);
            is = Is::Condition;
        }
    }

    fn term(&mut self) -> Parsed<Is> {
        self.spaces();
        if self.take(b'!') {
            // Of a comparison, an attribute or a parenthesis: neither of
            // another `!` nor of a word.
            self.spaces();
            self.comparison(false)?;
            self.out.push(0xA2);
            return Ok(Is::Condition);
        }
        self.comparison(true)
    }

    fn comparison(&mut self, words: bool) -> Parsed<Is> {
        let left = if self.take(b'(') {
            self.deeper()?;
            let is = self.expression()?;
            self.close()?;
            self.depth -= 1;
            is
        } else {
            if let Some(operator) = self.word(WORDS) {
                if !words {
                    return Err(BAD);
                }
                self.operand_in_parentheses(|p| {
                    if matches!(operator, 0x87 | 0x8D) { p.attribute(false) } else { p.value() }
                })?;
                self.out.push(operator);
                return Ok(Is::Condition);
            }
            self.attribute(true)?;
            Is::Attribute
        };
        if left != Is::Attribute {
            return Ok(left);
        }
        self.spaces();
        let Some(operator) = self.comparator() else {
            return Ok(left);
        };
        self.operand_in_parentheses(Self::value)?;
        self.out.push(operator);
        Ok(Is::Condition)
    }

    fn comparator(&mut self) -> Option<u8> {
        const SIGNS: &[(&[u8], u8)] = &[
            (b"==", 0x80), (b"!=", 0x81), (b"<=", 0x83), (b">=", 0x85), (b"<", 0x82), (b">", 0x84),
        ];
        for (sign, operator) in SIGNS {
            let here = self.text.get(self.at..self.at + sign.len());
            if here.is_some_and(|h| h.iter().zip(*sign).all(|(&a, &b)| a == b as u16)) {
                self.at += sign.len();
                return Some(*operator);
            }
        }
        self.word(BETWEEN)
    }

    /// An operator that is a word: whole, and with a space, a `{` or a `(`
    /// after it.
    fn word(&mut self, words: &[(&str, u8)]) -> Option<u8> {
        let rest = &self.text[self.at..];
        let n = rest.iter().take_while(|&&c| plain(c)).count();
        let &(_, operator) = words.iter().find(|(w, _)| is(&rest[..n], w))?;
        // `exists==1` is about an attribute of that name.
        if !ends_word(rest.get(n)) {
            return None;
        }
        self.at += n;
        Some(operator)
    }

    fn operand_in_parentheses(&mut self, inner: impl Fn(&mut Self) -> Parsed<()> + Copy) -> Parsed<()> {
        self.spaces();
        let mut open = 0;
        while self.take(b'(') {
            self.deeper()?;
            open += 1;
            self.spaces();
        }
        inner(self)?;
        for _ in 0..open {
            self.close()?;
            self.depth -= 1;
        }
        Ok(())
    }

    /// `name`, `@User.name`, `@Resource.name` or `@Device.name`; after
    /// `Exists`, only the first and third.
    fn attribute(&mut self, any: bool) -> Parsed<()> {
        let start = self.at;
        let mut name = Vec::new();
        let kind = if self.take(b'@') {
            let rest = &self.text[self.at..];
            let (kind, n) = [("User.", 0xF9u8), ("Resource.", 0xFA), ("Device.", 0xFB)].iter()
                .find(|(w, _)| rest.get(..w.len()).is_some_and(|r| is(r, w)))
                .map(|(w, k)| (*k, w.len()))
                .ok_or(BAD)?;
            if !any && kind != 0xFA {
                return Err(BAD);
            }
            self.at += n;
            while let Some((c, n)) = name_character(&self.text[self.at..]) {
                name.extend_from_slice(&c.to_le_bytes());
                self.at += n;
            }
            kind
        } else {
            while plain(self.peek()) && !(name.is_empty() && self.peek() == b'@' as u16) {
                name.extend_from_slice(&self.peek().to_le_bytes());
                self.at += 1;
            }
            0xF8
        };
        // An operator's word is a name where a sign follows it at once.
        let plainly = &self.text[start..self.at];
        let reserved = WORDS.iter().chain(BETWEEN).any(|(w, _)| is(plainly, w));
        if name.is_empty() || reserved && ends_word(self.text.get(self.at)) {
            return Err(BAD);
        }
        self.counted(kind, &name);
        Ok(())
    }

    /// The right side of a comparison: a value, several in braces, or an
    /// attribute with its `@`.
    fn value(&mut self) -> Parsed<()> {
        if self.peek() == b'@' as u16 {
            return self.attribute(true);
        }
        if !self.take(b'{') {
            return self.literal();
        }
        self.out.push(0x50);
        let length = self.out.len();
        self.out.extend_from_slice(&[0; 4]);
        loop {
            self.spaces();
            self.literal()?;
            self.spaces();
            if self.take(b'}') {
                break;
            }
            if !self.take(b',') {
                return Err(BAD);
            }
        }
        let n = (self.out.len() - length - 4) as u32;
        self.out[length..length + 4].copy_from_slice(&n.to_le_bytes());
        Ok(())
    }

    fn literal(&mut self) -> Parsed<()> {
        let rest = &self.text[self.at..];
        match self.peek() as u8 {
            _ if self.peek() > 127 => Err(BAD),
            b'"' => {
                let n = rest[1..].iter().position(|&c| c == b'"' as u16).ok_or(BAD)?;
                let bytes: Vec<u8> = rest[1..1 + n].iter().flat_map(|c| c.to_le_bytes()).collect();
                self.counted(0x10, &bytes);
                self.at += n + 2;
                Ok(())
            }
            b'#' => {
                let n = rest.iter().take_while(|&&c| c == b'#' as u16 || letter_or_digit(c)).count();
                if n < 2 {
                    return Err(BAD);
                }
                // The first says what this is; the rest are digits.
                let bytes = octets(&rest[1..n]).ok_or(BAD)?;
                self.counted(0x18, &bytes);
                self.at += n;
                Ok(())
            }
            b'S' | b's' => {
                if !rest.get(..3).is_some_and(|r| is(r, "SID")) {
                    return Err(BAD);
                }
                self.at += 3;
                self.spaces();
                if !self.take(b'(') {
                    return Err(BAD);
                }
                let rest = &self.text[self.at..];
                let n = rest.iter().take_while(|&&c| letter_or_digit(c) || c == b'-' as u16).count();
                let sid = sid::parse(&rest[..n]).map_err(|_| BAD)?;
                self.at += n;
                self.close()?;
                self.counted(0x51, &sid);
                Ok(())
            }
            _ => self.integer(),
        }
    }

    /// Eight bytes, how the sign was written, and the base it was written
    /// in, so that it can be written the same way again.
    fn integer(&mut self) -> Parsed<()> {
        let sign = if self.take(b'+') { 1u8 } else if self.take(b'-') { 2 } else { 3 };
        let rest = &self.text[self.at..];
        let n = rest.iter().take_while(|&&c| letter_or_digit(c)).count();
        let digits = &rest[..n];
        let (digits, base, how) = match digits {
            [z, x, d @ ..] if *z == b'0' as u16 && (*x == b'x' as u16 || *x == b'X' as u16) => (d, 16, 3u8),
            [z, ..] if *z == b'0' as u16 => (digits, 8, 1),
            _ => (digits, 10, 2),
        };
        if digits.is_empty() {
            return Err(BAD);
        }
        let mut v = 0u64;
        for &c in digits {
            let d = char::from_u32(c as u32).and_then(|c| c.to_digit(base)).ok_or(BAD)?;
            v = v.checked_mul(base as u64).and_then(|v| v.checked_add(d as u64)).ok_or(BAD)?;
        }
        if sign == 2 {
            if v > i64::MAX as u64 {
                return Err(BAD);
            }
            v = v.wrapping_neg();
        }
        self.at += n;
        self.out.push(4);
        self.out.extend_from_slice(&v.to_le_bytes());
        self.out.extend_from_slice(&[sign, how]);
        Ok(())
    }
}
