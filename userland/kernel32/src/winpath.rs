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

/// The kernel's spelling of `path` (which has no NUL), written into
/// `into`; how many bytes that took, or the Windows error the call
/// should fail with.
///
/// `into` must hold `room_for(path.len())` bytes.
pub fn to_kernel(path: &[u16], rules: Rules, into: &mut [u8]) -> Result<usize, u32> {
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
    // One drive, so its letter says nothing. `C:name`, relative to the
    // drive's current directory, is relative to the root - which is the
    // only current directory there is.
    if rest.len() >= 2 && rest[1] == b':' as u16 && (rest[0] as u8 as u16 == rest[0])
        && (rest[0] as u8).is_ascii_alphabetic()
    {
        rest = &rest[2..];
    }

    let mut n = 0usize;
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

/// The next character of some UTF-8 and how many bytes it took. A byte
/// that does not begin a well-formed sequence is U+FFFD and one byte,
/// which is what Windows substitutes too.
pub fn next_char(from: &[u8]) -> (u32, usize) {
    let b = from[0] as u32;
    let (len, first) = match b {
        0x00..=0x7F => return (b, 1),
        0xC2..=0xDF => (2, b & 0x1F),
        0xE0..=0xEF => (3, b & 0x0F),
        0xF0..=0xF4 => (4, b & 0x07),
        _ => return (0xFFFD, 1),
    };
    if from.len() < len {
        return (0xFFFD, 1);
    }
    let mut c = first;
    for k in 1..len {
        let t = from[k] as u32;
        if t & 0xC0 != 0x80 {
            return (0xFFFD, 1);
        }
        c = (c << 6) | (t & 0x3F);
    }
    // Overlong forms and surrogates are not characters.
    let least = [0, 0, 0x80, 0x800, 0x10000][len];
    if c < least || c > 0x10FFFF || (0xD800..0xE000).contains(&c) {
        return (0xFFFD, 1);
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

/// Code page 437's upper half, as UTF-16: what this system's ANSI code
/// page is (`GetACP` says 437) and so what an `A` call's bytes above
/// 0x7F mean. The same table `kernel/src/fat.rs` reads short names with.
pub const CP437_HIGH: [u16; 128] = [
    0x00C7, 0x00FC, 0x00E9, 0x00E2, 0x00E4, 0x00E0, 0x00E5, 0x00E7,
    0x00EA, 0x00EB, 0x00E8, 0x00EF, 0x00EE, 0x00EC, 0x00C4, 0x00C5,
    0x00C9, 0x00E6, 0x00C6, 0x00F4, 0x00F6, 0x00F2, 0x00FB, 0x00F9,
    0x00FF, 0x00D6, 0x00DC, 0x00A2, 0x00A3, 0x00A5, 0x20A7, 0x0192,
    0x00E1, 0x00ED, 0x00F3, 0x00FA, 0x00F1, 0x00D1, 0x00AA, 0x00BA,
    0x00BF, 0x2310, 0x00AC, 0x00BD, 0x00BC, 0x00A1, 0x00AB, 0x00BB,
    0x2591, 0x2592, 0x2593, 0x2502, 0x2524, 0x2561, 0x2562, 0x2556,
    0x2555, 0x2563, 0x2551, 0x2557, 0x255D, 0x255C, 0x255B, 0x2510,
    0x2514, 0x2534, 0x252C, 0x251C, 0x2500, 0x253C, 0x255E, 0x255F,
    0x255A, 0x2554, 0x2569, 0x2566, 0x2560, 0x2550, 0x256C, 0x2567,
    0x2568, 0x2564, 0x2565, 0x2559, 0x2558, 0x2552, 0x2553, 0x256B,
    0x256A, 0x2518, 0x250C, 0x2588, 0x2584, 0x258C, 0x2590, 0x2580,
    0x03B1, 0x00DF, 0x0393, 0x03C0, 0x03A3, 0x03C3, 0x00B5, 0x03C4,
    0x03A6, 0x0398, 0x03A9, 0x03B4, 0x221E, 0x03C6, 0x03B5, 0x2229,
    0x2261, 0x00B1, 0x2265, 0x2264, 0x2320, 0x2321, 0x00F7, 0x2248,
    0x00B0, 0x2219, 0x00B7, 0x221A, 0x207F, 0x00B2, 0x25A0, 0x00A0,
];

/// One ANSI byte as UTF-16.
pub fn wide_from_ansi(b: u8) -> u16 {
    if b < 0x80 { b as u16 } else { CP437_HIGH[b as usize - 0x80] }
}

/// One UTF-16 unit as an ANSI byte, if the code page has it.
pub fn ansi_from_wide(u: u16) -> Option<u8> {
    if u < 0x80 {
        return Some(u as u8);
    }
    CP437_HIGH.iter().position(|&c| c == u).map(|i| 0x80 + i as u8)
}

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
