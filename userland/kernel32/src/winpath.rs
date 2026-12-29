//! Paths and names as a Windows program spells them, turned into the
//! one spelling the kernel takes.
//!
//! The kernel takes a path as UTF-8, rooted, with `\` between the parts
//! and nothing it has to interpret: no drive letter, no `.` or `..`, no
//! `\\?\`. Everything a Windows program may write instead is settled
//! here, once, for every call that takes a name - which used to be done
//! by each call on its own, into a 64-byte buffer, refusing anything
//! past ASCII. A game whose files sit four directories deep under names
//! sixty characters long could open none of them.
//!
//! UTF-8 at the boundary because the kernel's names were already Rust
//! strings and the FAT driver turns them into the UTF-16 a long-name
//! record holds; converting twice in the kernel to save converting once
//! here would gain nothing. The one thing UTF-8 cannot carry is a lone
//! surrogate, which NTFS would store and FAT's own tools mangle - such a
//! name is refused as invalid rather than stored as something else.
//!
//! Nothing in here touches memory it was not handed or makes a system
//! call, so `tools/pathcheck` builds this file on the host and tests it
//! as it is.

/// The longest path an unprefixed path may name, NUL included - what
/// Windows holds a program to unless it has opted into long paths. The
/// narrow calls are held to it the same way and no further: Windows 11
/// converts a narrow `\\?\` path whole and lets it be long.
pub const MAX_PATH: usize = 260;

/// The longest a `\\?\` path may be, in UTF-16 units: what fits a
/// UNICODE_STRING, whose length is a byte count in sixteen bits.
pub const LONGEST_PATH: usize = 32_767;

/// The longest one name may be, in UTF-16 units. FAT's long names stop
/// here and so does every Windows filesystem.
pub const NAME_UNITS: usize = 255;

pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_PATH_NOT_FOUND: u32 = 3;
pub const ERROR_BAD_NETPATH: u32 = 53;
pub const ERROR_INVALID_NAME: u32 = 123;
pub const ERROR_FILENAME_EXCED_RANGE: u32 = 206;

/// How a path is to be checked.
#[derive(Clone, Copy)]
pub struct Rules {
    /// The last part may hold `*` and `?`: a search pattern.
    pub pattern: bool,
    /// Refuse characters no Windows name may hold, and names over
    /// `NAME_UNITS`. `GetFullPathName` does neither - it only rewrites.
    pub check: bool,
    /// The most an unprefixed path may be once it is whole, NUL
    /// included. `MAX_PATH`, or twelve less for `CreateDirectory`,
    /// which keeps room for an 8.3 name inside the directory it makes.
    /// Zero for no limit.
    pub limit: usize,
}

pub const OPEN: Rules = Rules { pattern: false, check: true, limit: MAX_PATH };
pub const SEARCH: Rules = Rules { pattern: true, check: true, limit: MAX_PATH };
pub const MAKE_DIRECTORY: Rules = Rules { pattern: false, check: true, limit: MAX_PATH - 12 };
pub const REWRITE: Rules = Rules { pattern: true, check: false, limit: 0 };

/// How many bytes the kernel's spelling of a path of `units` UTF-16
/// units can need: three a unit at most (a surrogate pair is two units
/// and four bytes), one for the root, and one for a NUL.
pub fn room_for(units: usize) -> usize {
    units * 3 + 2
}

fn is_separator(u: u16) -> bool {
    u == b'\\' as u16 || u == b'/' as u16
}

fn starts_with(path: &[u16], text: &[u8]) -> bool {
    path.len() >= text.len()
        && path.iter().zip(text).all(|(&u, &b)| {
            let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
            lower(u) == lower(b as u16)
        })
}

/// Whether a path is in the `\\?\` (or `\??\`) namespace, which Windows
/// hands to the filesystem without rewriting: no `/` for `\`, no `.` or
/// `..`, no trimming, and no MAX_PATH.
pub fn verbatim(path: &[u16]) -> bool {
    starts_with(path, b"\\\\?\\") || starts_with(path, b"\\??\\")
}

/// The drive a path begins with, as a capital, if it begins with one.
fn drive(path: &[u16]) -> Option<u8> {
    match path {
        [letter, colon, ..] if *colon == b':' as u16 && *letter < 0x80 && (*letter as u8).is_ascii_alphabetic() => {
            Some((*letter as u8).to_ascii_uppercase())
        }
        _ => None,
    }
}

/// Whether a path starts from the current directory: `a`, `..\a`, and
/// `C:a`, but not `\a` or `C:\a`. Another drive's current directory is its
/// root.
pub fn relative(path: &[u16]) -> bool {
    let rest = match drive(path) {
        Some(b'C') => &path[2..],
        Some(_) => return false,
        None => path,
    };
    !verbatim(path) && !rest.first().is_some_and(|&c| is_separator(c))
}

/// The kernel's spelling of `path` (which has no NUL), written into
/// `into`; how many bytes that took, or the Windows error the call
/// should fail with. `from` is where a relative one starts, as the kernel
/// spells it; nothing is the root.
///
/// `into` must hold `room_for(path.len())` bytes, and `from`'s.
pub fn to_kernel(path: &[u16], from: &[u8], rules: Rules, into: &mut [u8]) -> Result<usize, u32> {
    let literal = verbatim(path);
    let mut rest = path;
    if literal {
        // STATUS_NAME_TOO_LONG, which is what a path that will not fit
        // its UNICODE_STRING fails with.
        if path.len() > LONGEST_PATH {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
        rest = &path[4..];
        if starts_with(rest, b"UNC\\") {
            return Err(ERROR_BAD_NETPATH);
        }
    } else if path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]) {
        // `\\server\share`, and `\\.\name` for a device the caller did
        // not recognise. There is no network filesystem here.
        return Err(ERROR_BAD_NETPATH);
    }
    // One drive, so its letter says nothing more than where a relative
    // name starts.
    if drive(rest).is_some() {
        rest = &rest[2..];
    }

    let mut n = 0usize;
    if relative(path) {
        n = from.len();
        into[..n].copy_from_slice(from);
    }
    let mut parts = rest.split(|&u| if literal { u == b'\\' as u16 } else { is_separator(u) }).peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        if part.is_empty() {
            continue;
        }
        let dot = part == [b'.' as u16];
        let dotdot = part == [b'.' as u16, b'.' as u16];
        if literal {
            // Passed to the filesystem as names, and no Windows
            // filesystem has a file called either.
            if (dot || dotdot) && rules.check {
                return Err(ERROR_INVALID_NAME);
            }
        } else {
            if dot {
                continue;
            }
            if dotdot {
                // Up one, and nowhere above the root.
                n = into[..n].iter().rposition(|&b| b == b'\\').unwrap_or(0);
                continue;
            }
        }
        // Windows drops trailing dots and spaces from a name it rewrites,
        // which is why `notes.txt.` opens `notes.txt`. Not from a
        // verbatim one, which reaches the filesystem as it was written.
        let part = if literal {
            part
        } else {
            let keep = part.iter().rposition(|&u| u != b'.' as u16 && u != b' ' as u16);
            match keep {
                Some(k) => &part[..=k],
                None => continue,
            }
        };
        if rules.check {
            // STATUS_OBJECT_NAME_INVALID, which is what a Windows
            // filesystem says of a name it cannot hold.
            if part.len() > NAME_UNITS {
                return Err(ERROR_INVALID_NAME);
            }
            for &u in part {
                let wild = u == b'*' as u16 || u == b'?' as u16;
                if u < 0x20 || (u < 0x80 && b"\"<>|:/".contains(&(u as u8)))
                    || (wild && !(rules.pattern && last))
                {
                    return Err(ERROR_INVALID_NAME);
                }
            }
        }
        into[n] = b'\\';
        n += 1;
        n += utf8_from_utf16(part, &mut into[n..]).ok_or(ERROR_INVALID_NAME)?;
    }
    if n == 0 {
        into[0] = b'\\';
        n = 1;
    }
    // The whole path, drive and NUL included, against what an unprefixed
    // path may be. Measured after the rewriting, because that is what
    // Windows measures: `a\..\b` is as long as `b`.
    //
    // Past MAX_PATH Windows says the path was not found - checked against
    // Windows 11 itself by `userland/pathtest`, which expected "too long"
    // and was corrected. Only `CreateDirectory`'s twelve characters of
    // room below that say "too long".
    if !literal && rules.limit != 0 {
        let whole = 2 + utf16_len(&into[..n]) + 1;
        if whole > MAX_PATH {
            return Err(ERROR_PATH_NOT_FOUND);
        }
        if whole > rules.limit {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
    }
    Ok(n)
}

/// The directory part of a kernel path and the name after it: `\a\b`
/// gives `\a` and `b`, `\b` gives `\` and `b`, `\` gives `\` and nothing.
pub fn split_last(path: &[u8]) -> (&[u8], &[u8]) {
    match path.iter().rposition(|&b| b == b'\\') {
        Some(0) => (&path[..1], &path[1..]),
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (b"\\", path),
    }
}

// ---- UTF-8 and UTF-16 --------------------------------------------------

/// UTF-16 to UTF-8, into a buffer three bytes a unit long. `None` for a
/// lone surrogate, which has no UTF-8 spelling.
pub fn utf8_from_utf16(from: &[u16], into: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut i = 0;
    while i < from.len() {
        let u = from[i] as u32;
        let c = if (0xD800..0xDC00).contains(&u) {
            let low = *from.get(i + 1)? as u32;
            if !(0xDC00..0xE000).contains(&low) {
                return None;
            }
            i += 1;
            0x10000 + ((u - 0xD800) << 10) + (low - 0xDC00)
        } else if (0xDC00..0xE000).contains(&u) {
            return None;
        } else {
            u
        };
        i += 1;
        n += put_utf8(c, &mut into[n..]);
    }
    Some(n)
}

fn put_utf8(c: u32, into: &mut [u8]) -> usize {
    if c < 0x80 {
        into[0] = c as u8;
        1
    } else if c < 0x800 {
        into[0] = 0xC0 | (c >> 6) as u8;
        into[1] = 0x80 | (c & 0x3F) as u8;
        2
    } else if c < 0x10000 {
        into[0] = 0xE0 | (c >> 12) as u8;
        into[1] = 0x80 | ((c >> 6) & 0x3F) as u8;
        into[2] = 0x80 | (c & 0x3F) as u8;
        3
    } else {
        into[0] = 0xF0 | (c >> 18) as u8;
        into[1] = 0x80 | ((c >> 12) & 0x3F) as u8;
        into[2] = 0x80 | ((c >> 6) & 0x3F) as u8;
        into[3] = 0x80 | (c & 0x3F) as u8;
        4
    }
}

/// The next character of some UTF-8 and how many bytes it took. Bytes
/// that begin a character and do not finish it are one U+FFFD between
/// them, and so are a first and second byte that no character has
/// together (an overlong form, a surrogate, past U+10FFFF); any other
/// byte out of place is one of its own. Asked of Windows.
pub fn next_char(from: &[u8]) -> (u32, usize) {
    let b = from[0] as u32;
    let (len, first) = match b {
        0x00..=0x7F => return (b, 1),
        0xC2..=0xDF => (2, b & 0x1F),
        0xE0..=0xEF => (3, b & 0x0F),
        0xF0..=0xF4 => (4, b & 0x07),
        _ => return (0xFFFD, 1),
    };
    let mut c = first;
    for k in 1..len {
        let t = match from.get(k) {
            Some(&t) if t & 0xC0 == 0x80 => t as u32,
            _ => return (0xFFFD, k),
        };
        if k == 1 && matches!((b, t), (0xE0, ..0xA0) | (0xED, 0xA0..) | (0xF0, ..0x90) | (0xF4, 0x90..)) {
            return (0xFFFD, 2);
        }
        c = (c << 6) | (t & 0x3F);
    }
    (c, len)
}

/// How many UTF-16 units some UTF-8 is.
pub fn utf16_len(from: &[u8]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < from.len() {
        let (c, len) = next_char(&from[i..]);
        n += if c >= 0x10000 { 2 } else { 1 };
        i += len;
    }
    n
}

/// UTF-8 to UTF-16. Returns how many units it is; writes as many as fit.
pub fn utf16_from_utf8(from: &[u8], into: &mut [u16]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < from.len() {
        let (c, len) = next_char(&from[i..]);
        i += len;
        if c >= 0x10000 {
            let v = c - 0x10000;
            if n + 1 < into.len() {
                into[n] = 0xD800 + (v >> 10) as u16;
                into[n + 1] = 0xDC00 + (v & 0x3FF) as u16;
            }
            n += 2;
        } else {
            if n < into.len() {
                into[n] = c as u16;
            }
            n += 1;
        }
    }
    n
}

// ---- the ANSI code page ----------------------------------------------

// ---- comparing names -------------------------------------------------

/// One character upper-cased the way FAT names are compared: the same
/// folding as `kernel/src/fat.rs`'s `upcase` (ASCII, Latin-1 bar `ß`
/// and `µ`, Latin Extended-A bar the dotless `ı`), so that a search
/// pattern matches exactly the names an open of the same text would.
pub fn upcase(u: u32) -> u32 {
    match u {
        0x61..=0x7A => u - 0x20,
        0xE0..=0xFE if u != 0xF7 => u - 0x20,
        0xFF => 0x178,
        0x100..=0x137 | 0x14A..=0x177 if u & 1 == 1 && u != 0x131 => u - 1,
        0x139..=0x148 | 0x179..=0x17E if u & 1 == 0 => u - 1,
        _ => u,
    }
}

/// Whether a name matches a search pattern, ignoring case: `*` is any
/// run of characters and `?` any one. `*.*` and `*` match everything,
/// a name with no dot included, as they do on Windows.
pub fn matches(pattern: &[u16], name: &[u16]) -> bool {
    let star = b'*' as u16;
    if pattern == [star] || pattern == [star, b'.' as u16, star] {
        return true;
    }
    let fold = |u: u16| upcase(u as u32);
    let (mut p, mut s) = (0usize, 0usize);
    let mut back: Option<(usize, usize)> = None;
    while s < name.len() {
        if p < pattern.len() && pattern[p] == star {
            back = Some((p, s));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == b'?' as u16 || fold(pattern[p]) == fold(name[s])) {
            p += 1;
            s += 1;
        } else if let Some((bp, bs)) = back {
            p = bp + 1;
            s = bs + 1;
            back = Some((bp, bs + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == star {
        p += 1;
    }
    p == pattern.len()
}

/// Whether two kernel paths name the same thing, by the folding above.
pub fn same_path(a: &[u8], b: &[u8]) -> bool {
    let (mut i, mut k) = (0, 0);
    while i < a.len() && k < b.len() {
        let (x, n) = next_char(&a[i..]);
        let (y, m) = next_char(&b[k..]);
        if upcase(x) != upcase(y) {
            return false;
        }
        i += n;
        k += m;
    }
    i == a.len() && k == b.len()
}
