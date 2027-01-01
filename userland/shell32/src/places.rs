//! Places in the shell's tree: the desktop at the top, the drives below
//! it, and their folders and files below them.
//!
//! On Windows the tree starts with things that are not files - This PC,
//! the Recycle Bin, the control panel. There are none here, so the
//! drives hang from the desktop directly, and everything else in the
//! tree is a file or a folder with a path.
//!
//! A path is taken the way the shell takes one, which is stricter than
//! the way a file is opened: a full path with a drive, `\` between the
//! parts, no `.` or `..`, no empty part and no wildcard, and every part
//! has to be there. What comes back is spelled as the disk spells it,
//! so the same file always has the same name whatever the program
//! typed.

use crate::com::E_INVALIDARG;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FindFirstFileW(name: *const u16, into: *mut Found) -> *mut c_void;
    fn FindNextFileW(search: *mut c_void, into: *mut Found) -> i32;
    fn FindClose(search: *mut c_void) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetLogicalDrives() -> u32;
    fn CompareStringOrdinal(a: *const u16, an: i32, b: *const u16, bn: i32, ignore_case: i32) -> i32;
}

/// HRESULT_FROM_WIN32 of ERROR_FILE_NOT_FOUND, ERROR_INVALID_DRIVE and
/// ERROR_BAD_NET_NAME.
pub const NOT_FOUND: i32 = 0x8007_0002u32 as i32;
const NO_DRIVE: i32 = 0x8007_000Fu32 as i32;
const NO_NETWORK: i32 = 0x8007_0043u32 as i32;

pub const READ_ONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
pub const DIRECTORY: u32 = 0x10;

const SEPARATOR: u16 = b'\\' as u16;
const COLON: u16 = b':' as u16;

/// WIN32_FIND_DATAW.
#[repr(C)]
struct Found {
    attributes: u32,
    times: [u32; 6],
    size: [u32; 2],
    reserved: [u32; 2],
    name: [u16; 260],
    short: [u16; 14],
}

const _: () = assert!(size_of::<Found>() == 592);

impl Found {
    const EMPTY: Found =
        Found { attributes: 0, times: [0; 6], size: [0; 2], reserved: [0; 2], name: [0; 260], short: [0; 14] };

    fn name(&self) -> &[u16] {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(self.name.len());
        &self.name[..n]
    }
}

/// The longest text any of these calls reads: what a UNICODE_STRING can
/// hold, and so the longest path there can be.
const LONGEST: usize = 32767;

/// A string of the caller's; null is an empty one.
pub unsafe fn wide<'a>(at: *const u16) -> &'a [u16] {
    if at.is_null() {
        return &[];
    }
    let mut n = 0;
    while n < LONGEST && unsafe { *at.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(at, n) }
}

pub fn with_zero(text: &[u16]) -> Vec<u16> {
    let mut all = Vec::with_capacity(text.len() + 1);
    all.extend_from_slice(text);
    all.push(0);
    all
}

pub fn has_drive(letter: u16) -> bool {
    let Ok(letter) = u8::try_from(letter) else { return false };
    letter.is_ascii_alphabetic() && unsafe { GetLogicalDrives() } & (1 << (letter.to_ascii_uppercase() - b'A')) != 0
}

/// One entry of a directory: its name as the disk has it, and its
/// attributes.
#[derive(Clone)]
pub struct Entry {
    pub name: Vec<u16>,
    pub attributes: u32,
}

/// A place: the parts of its path, none for the desktop, the first a
/// drive (`C:`). The attributes are those of the last part as they were
/// when it was looked up.
#[derive(Clone)]
pub struct Place {
    pub parts: Vec<Vec<u16>>,
    pub attributes: u32,
}

fn same_or(a: &[u16], b: &[u16]) -> Ordering {
    // 1, 2 and 3 for less, equal and greater; 0 would be a failure,
    // which two lengths under 32768 cannot be.
    match unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) } {
        1 => Ordering::Less,
        3 => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

impl Place {
    pub const DESKTOP: Place = Place { parts: Vec::new(), attributes: DIRECTORY };

    pub fn is_desktop(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn is_folder(&self) -> bool {
        self.attributes & DIRECTORY != 0
    }

    /// The path, `C:\` for a drive and without a last `\` for the rest.
    pub fn path(&self) -> Vec<u16> {
        let mut path = self.parts.join(&SEPARATOR);
        if self.parts.len() == 1 {
            path.push(SEPARATOR);
        }
        path
    }

    /// The last part, which is what the place is called where it is.
    pub fn name(&self) -> Vec<u16> {
        self.parts.last().cloned().unwrap_or_else(|| "Desktop".encode_utf16().collect())
    }

    pub fn parent(&self) -> Option<Place> {
        let (_, above) = self.parts.split_last()?;
        Some(Place { parts: above.to_vec(), attributes: DIRECTORY })
    }

    /// What a part of this place is, when it is there.
    pub fn child(&self, name: &[u16]) -> Result<Place, i32> {
        let wrong = name.is_empty()
            || name.iter().any(|&c| c < 0x20 || (c < 0x80 && b"\\/:*?\"<>|".contains(&(c as u8))))
            || name.iter().all(|&c| c == b'.' as u16) && name.len() <= 2;
        if self.is_desktop() {
            // A drive, whose colon is the one that is allowed.
            let [letter, COLON] = *name else { return Err(NOT_FOUND) };
            if !has_drive(letter) {
                return Err(NO_DRIVE);
            }
            let upper = (letter as u8).to_ascii_uppercase() as u16;
            return Ok(Place { parts: alloc::vec![alloc::vec![upper, COLON]], attributes: DIRECTORY });
        }
        if wrong || !self.is_folder() {
            return Err(E_INVALIDARG);
        }
        let mut path = self.path();
        if path.last() != Some(&SEPARATOR) {
            path.push(SEPARATOR);
        }
        path.extend_from_slice(name);
        path.push(0);
        let mut found = Found::EMPTY;
        let search = unsafe { FindFirstFileW(path.as_ptr(), &mut found) };
        if search as isize == -1 {
            return Err(NOT_FOUND);
        }
        unsafe { FindClose(search) };
        Ok(self.with(found.name(), found.attributes))
    }

    fn with(&self, name: &[u16], attributes: u32) -> Place {
        let mut parts = self.parts.clone();
        parts.push(name.to_vec());
        Place { parts, attributes }
    }

    /// Follows a path from here. One `\` may end it.
    pub fn down(&self, path: &[u16]) -> Result<Place, i32> {
        let path = path.strip_suffix(&[SEPARATOR]).unwrap_or(path);
        let mut at = self.clone();
        for part in path.split(|&c| c == SEPARATOR) {
            at = at.child(part)?;
        }
        Ok(at)
    }

    /// The place a full path or a `file:` address names.
    pub fn parse(text: &[u16]) -> Result<Place, i32> {
        if text.is_empty() {
            return Ok(Place::DESKTOP);
        }
        let unescaped;
        let text = match from_address(text) {
            Some(path) => {
                unescaped = path;
                &unescaped[..]
            }
            None => text,
        };
        match *text {
            [letter, COLON, ..] if (letter as u8 as u16) == letter && (letter as u8).is_ascii_alphabetic() => {
                if !has_drive(letter) {
                    return Err(NO_DRIVE);
                }
                if text.len() > 2 && text[2] != SEPARATOR {
                    return Err(E_INVALIDARG);
                }
                Place::DESKTOP.down(text)
            }
            // Another machine's: `\\server\share`, but not `\\?\`.
            [SEPARATOR, SEPARATOR, c, ..] if c != b'?' as u16 && c != b'.' as u16 && c != SEPARATOR => Err(NO_NETWORK),
            _ if text.iter().any(|&c| c < 0x80 && b"\\/:*?\"<>|".contains(&(c as u8))) => Err(E_INVALIDARG),
            [c] | [c, _] if c == b'.' as u16 => Err(E_INVALIDARG),
            // A name with no folder is looked for on the desktop, which
            // has only drives on it.
            _ => Err(NOT_FOUND),
        }
    }

    /// The place a full path names whether or not it is all there: the
    /// parts that are, as the disk spells them, and the rest as written.
    /// What a save dialog hands back is one of these - a file that has
    /// a name and is not yet a file. The drive must be one there is.
    pub fn named(text: &[u16]) -> Result<Place, i32> {
        if let Ok(place) = Place::parse(text) {
            return Ok(place);
        }
        let [letter, COLON, SEPARATOR, rest @ ..] = text else { return Err(E_INVALIDARG) };
        let mut at = Place::DESKTOP.child(&[*letter, COLON])?;
        let rest = rest.strip_suffix(&[SEPARATOR]).unwrap_or(rest);
        let mut parts = rest.split(|&c| c == SEPARATOR).peekable();
        let mut there = true;
        while let Some(part) = parts.next() {
            let wrong = part.is_empty()
                || part.iter().any(|&c| c < 0x20 || (c < 0x80 && b"\\/:*?\"<>|".contains(&(c as u8))))
                || part.iter().all(|&c| c == b'.' as u16) && part.len() <= 2;
            if wrong {
                return Err(E_INVALIDARG);
            }
            match if there { at.child(part).ok() } else { None } {
                Some(found) => at = found,
                None => {
                    there = false;
                    // What is not there is a folder if something is
                    // named inside it, and a file if it is the last.
                    at = at.with(part, if parts.peek().is_some() { DIRECTORY } else { 0 });
                }
            }
        }
        Ok(at)
    }

    /// Whether it is still there.
    pub fn attributes_now(&self) -> Option<u32> {
        match self.parts.len() {
            0 => Some(DIRECTORY),
            1 => has_drive(self.parts[0][0]).then_some(DIRECTORY),
            _ => match unsafe { GetFileAttributesW(with_zero(&self.path()).as_ptr()) } {
                u32::MAX => None,
                a => Some(a),
            },
        }
    }

    /// Hands everything in a folder to `each` until that says stop.
    fn walk(&self, mut each: impl FnMut(Entry) -> bool) {
        if self.is_desktop() {
            for letter in (b'A'..=b'Z').map(u16::from).filter(|&l| has_drive(l)) {
                if !each(Entry { name: alloc::vec![letter, COLON], attributes: DIRECTORY }) {
                    return;
                }
            }
            return;
        }
        let mut path = self.path();
        if path.last() != Some(&SEPARATOR) {
            path.push(SEPARATOR);
        }
        path.extend_from_slice(&[b'*' as u16, 0]);
        let mut found = Found::EMPTY;
        let search = unsafe { FindFirstFileW(path.as_ptr(), &mut found) };
        if search as isize == -1 {
            return;
        }
        loop {
            let name = found.name();
            let itself = name.len() <= 2 && name.iter().all(|&c| c == b'.' as u16);
            if !itself && !each(Entry { name: name.to_vec(), attributes: found.attributes }) {
                break;
            }
            if unsafe { FindNextFileW(search, &mut found) } == 0 {
                break;
            }
        }
        unsafe { FindClose(search) };
    }

    pub fn entries(&self) -> Vec<Entry> {
        let mut all = Vec::new();
        self.walk(|e| {
            all.push(e);
            true
        });
        all
    }

    pub fn has_folders(&self) -> bool {
        let mut any = false;
        self.walk(|e| {
            any = e.attributes & DIRECTORY != 0;
            !any
        });
        any
    }

    /// The order the shell shows things in: what is inside a folder
    /// after the folder, folders before files, and then by name without
    /// regard to case.
    pub fn order(&self, other: &Place) -> Ordering {
        for (i, (a, b)) in self.parts.iter().zip(&other.parts).enumerate() {
            let by_name = same_or(a, b);
            if by_name != Ordering::Equal {
                let folder = |p: &Place| i + 1 < p.parts.len() || p.is_folder();
                return folder(other).cmp(&folder(self)).then(by_name);
            }
        }
        self.parts.len().cmp(&other.parts.len())
    }

    /// As a `file:` address: `/` between the parts, and what an address
    /// gives a meaning of its own to, or cannot hold, as `%` and two
    /// digits. Letters outside ASCII stay as they are.
    pub fn address(&self) -> Vec<u16> {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
        let mut out: Vec<u16> = "file:///".encode_utf16().collect();
        for c in self.path() {
            match u8::try_from(c) {
                Ok(b'\\') => out.push(b'/' as u16),
                Ok(b) if b" \"#%&{}[]^`".contains(&b) => {
                    out.extend([b'%', DIGITS[b as usize >> 4], DIGITS[b as usize & 15]].map(u16::from));
                }
                _ => out.push(c),
            }
        }
        out
    }
}

/// The path in a `file:///C:/...` address, or nothing for other text.
/// Escaped bytes are UTF-8, or Latin-1 where they are not valid as that.
fn from_address(text: &[u16]) -> Option<Vec<u16>> {
    const START: &[u8] = b"file:///";
    if text.len() < START.len()
        || !text.iter().zip(START).all(|(&c, &s)| c < 0x80 && (c as u8).eq_ignore_ascii_case(&s))
    {
        return None;
    }
    let digit = |c: u16| char::from_u32(c as u32).and_then(|c| c.to_digit(16));
    let mut path = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    let settle = |bytes: &mut Vec<u8>, path: &mut Vec<u16>| {
        match core::str::from_utf8(bytes) {
            Ok(s) => path.extend(s.encode_utf16()),
            Err(_) => path.extend(bytes.iter().map(|&b| b as u16)),
        }
        bytes.clear();
    };
    let mut rest = &text[START.len()..];
    while let [c, after @ ..] = rest {
        if *c == b'%' as u16
            && let [a, b, beyond @ ..] = after
            && let (Some(a), Some(b)) = (digit(*a), digit(*b))
        {
            bytes.push((a * 16 + b) as u8);
            rest = beyond;
            continue;
        }
        settle(&mut bytes, &mut path);
        path.push(if *c == b'/' as u16 { SEPARATOR } else { *c });
        rest = after;
    }
    settle(&mut bytes, &mut path);
    Some(path)
}
