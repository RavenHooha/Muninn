//! Folders and what is in them.
//!
//! A path here is the kernel's spelling of one: from the root, `\`
//! between the parts, no drive. The file calls the picker has are the
//! Windows personality's, which take a drive, so `C:` is put in front on
//! the way to them and nowhere else.

use crate::text::{begins, fits, w};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FindFirstFileW(name: *const u16, into: *mut Found) -> *mut c_void;
    fn FindNextFileW(search: *mut c_void, into: *mut Found) -> i32;
    fn FindClose(search: *mut c_void) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn CompareStringOrdinal(a: *const u16, an: i32, b: *const u16, bn: i32, ignore_case: i32) -> i32;
    fn GetLogicalDrives() -> u32;
    fn FileTimeToLocalFileTime(time: *const u64, local: *mut u64) -> i32;
    fn FileTimeToSystemTime(time: *const u64, into: *mut [u16; 8]) -> i32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn muninn_writable(name: *const u16) -> i32;
}

const SEPARATOR: u16 = b'\\' as u16;
const HIDDEN: u32 = 0x2;
const DIRECTORY: u32 = 0x10;

/// WIN32_FIND_DATAW: attributes, three times each in two halves, the
/// size with its high half first, and the names.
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

/// One thing in a folder.
pub struct Entry {
    pub name: Vec<u16>,
    pub folder: bool,
    pub size: u64,
    /// When it was last written, in Windows' count of time; 0 for unknown.
    pub written: u64,
}

/// What a list is in order of.
#[derive(Clone, Copy, PartialEq)]
pub enum By {
    Name,
    Size,
    Written,
}

/// A path as the file calls take it, with its end.
fn win(path: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(path.len() + 3);
    out.extend_from_slice(&[b'C' as u16, b':' as u16]);
    out.extend_from_slice(path);
    out.push(0);
    out
}

/// A folder and a name in it.
pub fn join(folder: &[u16], name: &[u16]) -> Vec<u16> {
    let mut path = folder.to_vec();
    if path.last() != Some(&SEPARATOR) {
        path.push(SEPARATOR);
    }
    path.extend_from_slice(name);
    path
}

/// The folder a path is in; the root is in itself.
pub fn parent(path: &[u16]) -> Vec<u16> {
    match path.iter().rposition(|&c| c == SEPARATOR) {
        Some(0) | None => alloc::vec![SEPARATOR],
        Some(at) => path[..at].to_vec(),
    }
}

/// The last part of a path; nothing for the root.
pub fn last(path: &[u16]) -> &[u16] {
    match path.iter().rposition(|&c| c == SEPARATOR) {
        Some(at) => &path[at + 1..],
        None => path,
    }
}

/// Some(true) for a folder, Some(false) for a file, None for nothing.
pub fn kind(path: &[u16]) -> Option<bool> {
    match unsafe { GetFileAttributesW(win(path).as_ptr()) } {
        u32::MAX => None,
        a => Some(a & DIRECTORY != 0),
    }
}

/// Whether a file of this name could be written: false on the laptop's
/// Windows volume, which Muninn only reads, and for a folder that is
/// nowhere.
pub fn writable(path: &[u16]) -> bool {
    unsafe { muninn_writable(win(path).as_ptr()) == 1 }
}

/// Makes a folder, and those it is in. Whether it is there afterwards.
pub fn make(path: &[u16]) -> bool {
    if kind(path) == Some(true) {
        return true;
    }
    if path.len() <= 1 || !make(&parent(path)) {
        return false;
    }
    unsafe { CreateDirectoryW(win(path).as_ptr(), core::ptr::null_mut()) != 0 }
}

/// Why typed text is no path.
pub enum Wrong {
    /// A drive there is none of.
    Drive(u16),
    /// A letter no name can have.
    Letter,
}

/// What was typed, as a path: from `folder` unless it starts at the root.
/// `/` is taken for `\`, a drive in front is let go if it is one there
/// is, and `.` and `..` mean what they mean.
pub fn typed(folder: &[u16], text: &[u16]) -> Result<Vec<u16>, Wrong> {
    let mut text: Vec<u16> = text.iter().map(|&c| if c == b'/' as u16 { SEPARATOR } else { c }).collect();
    if text.len() >= 2 && text[1] == b':' as u16 && text[0] < 0x80 && (text[0] as u8).is_ascii_alphabetic() {
        let letter = (text[0] as u8).to_ascii_uppercase();
        if unsafe { GetLogicalDrives() } & (1 << (letter - b'A')) == 0 {
            return Err(Wrong::Drive(letter as u16));
        }
        text.drain(..2);
        // `C:name` is a name in the folder shown, as it would be with no
        // drive in front.
    }
    let mut parts: Vec<&[u16]> = Vec::new();
    if text.first() != Some(&SEPARATOR) {
        parts.extend(folder.split(|&c| c == SEPARATOR).filter(|p| !p.is_empty()));
    }
    for part in text.split(|&c| c == SEPARATOR) {
        // Windows takes the dots and spaces off the end of a name, and a
        // name typed with them means the one without.
        let end = part.iter().rposition(|&c| c != b' ' as u16 && c != b'.' as u16).map_or(0, |at| at + 1);
        let dots = part.iter().all(|&c| c == b'.' as u16);
        match part {
            [] => {}
            _ if dots && part.len() == 1 => {}
            _ if dots && part.len() == 2 => {
                parts.pop();
            }
            _ if end == 0 => return Err(Wrong::Letter),
            _ => {
                let part = &part[..end];
                if part.iter().any(|&c| c < 0x20 || (c < 0x80 && b"<>:\"|?*".contains(&(c as u8)))) {
                    return Err(Wrong::Letter);
                }
                parts.push(part);
            }
        }
    }
    let mut path = Vec::new();
    for part in &parts {
        path.push(SEPARATOR);
        path.extend_from_slice(part);
    }
    if path.is_empty() {
        path.push(SEPARATOR);
    }
    Ok(path)
}

fn order(a: &[u16], b: &[u16]) -> Ordering {
    // 1, 2 and 3 for less, equal and greater.
    match unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) } {
        1 => Ordering::Less,
        3 => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// What is in a folder: every folder, and the files that fit one of the
/// patterns - all of them when there are no patterns. Folders first,
/// then in the order asked for. None if the folder cannot be read.
pub fn list(folder: &[u16], patterns: &[Vec<u16>], hidden: bool, by: By, backwards: bool) -> Option<Vec<Entry>> {
    let mut all = Vec::new();
    let search = win(&join(folder, &[b'*' as u16]));
    let mut found = Found { attributes: 0, times: [0; 6], size: [0; 2], reserved: [0; 2], name: [0; 260], short: [0; 14] };
    let handle = unsafe { FindFirstFileW(search.as_ptr(), &mut found) };
    if handle as isize == -1 {
        // An empty folder has not even itself in it on some volumes.
        return (kind(folder) == Some(true)).then_some(all);
    }
    loop {
        let n = found.name.iter().position(|&c| c == 0).unwrap_or(found.name.len());
        let name = found.name[..n].to_vec();
        let folder = found.attributes & DIRECTORY != 0;
        let itself = name.len() <= 2 && name.iter().all(|&c| c == b'.' as u16);
        let seen = hidden || found.attributes & HIDDEN == 0;
        let fitting = folder || patterns.is_empty() || patterns.iter().any(|p| fits(p, &name));
        if !itself && seen && fitting {
            let size = if folder { 0 } else { (found.size[0] as u64) << 32 | found.size[1] as u64 };
            let written = (found.times[5] as u64) << 32 | found.times[4] as u64;
            all.push(Entry { name, folder, size, written });
        }
        if unsafe { FindNextFileW(handle, &mut found) } == 0 {
            break;
        }
    }
    unsafe { FindClose(handle) };
    all.sort_by(|a, b| {
        let within = match by {
            By::Name => Ordering::Equal,
            By::Size => a.size.cmp(&b.size),
            By::Written => a.written.cmp(&b.written),
        }
        .then_with(|| order(&a.name, &b.name));
        b.folder.cmp(&a.folder).then(if backwards { within.reverse() } else { within })
    });
    Some(all)
}

/// A time as `2026-12-31 14:05`, by the clock on the wall; nothing for a
/// time nobody knows.
pub fn when(written: u64) -> Vec<u16> {
    if written == 0 {
        return Vec::new();
    }
    let mut local = 0u64;
    let mut t = [0u16; 8];
    if unsafe { FileTimeToLocalFileTime(&written, &mut local) } == 0
        || unsafe { FileTimeToSystemTime(&local, &mut t) } == 0
    {
        return Vec::new();
    }
    let two = |out: &mut Vec<u16>, v: u16| {
        out.push(b'0' as u16 + v / 10 % 10);
        out.push(b'0' as u16 + v % 10);
    };
    let mut out = Vec::with_capacity(16);
    // Year, month, (day of the week), day, hour, minute.
    two(&mut out, t[0] / 100);
    two(&mut out, t[0] % 100);
    out.push(b'-' as u16);
    two(&mut out, t[1]);
    out.push(b'-' as u16);
    two(&mut out, t[3]);
    out.push(b' ' as u16);
    two(&mut out, t[4]);
    out.push(b':' as u16);
    two(&mut out, t[5]);
    out
}

/// The first thing in a list whose name begins with what was typed.
pub fn beginning(entries: &[Entry], typed: &[u16]) -> Option<usize> {
    if typed.is_empty() {
        return None;
    }
    entries.iter().position(|e| begins(&e.name, typed))
}

/// A place a person goes, by what it is called and where it is.
pub struct Place {
    pub label: Vec<u16>,
    pub path: Vec<u16>,
}

/// A path the Windows calls gave, as the kernel spells it: without its
/// drive, and without a `\` at the end unless it is the root.
fn kernel_spelling(path: &[u16]) -> Vec<u16> {
    let path = if path.len() >= 2 && path[1] == b':' as u16 { &path[2..] } else { path };
    let mut path = path.to_vec();
    while path.len() > 1 && path.last() == Some(&SEPARATOR) {
        path.pop();
    }
    if path.is_empty() {
        path.push(SEPARATOR);
    }
    path
}

/// The person's own folder: where their folders are.
pub fn home() -> Vec<u16> {
    let name: Vec<u16> = "USERPROFILE\0".encode_utf16().collect();
    let mut at = [0u16; 260];
    let n = unsafe { GetEnvironmentVariableW(name.as_ptr(), at.as_mut_ptr(), at.len() as u32) } as usize;
    if n == 0 || n >= at.len() {
        return alloc::vec![SEPARATOR];
    }
    kernel_spelling(&at[..n])
}

/// The places: the person's own folder, the folders in it that every
/// person has (userland/shell32/src/folders.rs has where they are, and
/// these are the same names under the same folder), and each volume
/// that is not the person's own folder already.
pub fn places() -> Vec<Place> {
    let home = home();
    let mut all = alloc::vec![Place { label: w("Home"), path: home.clone() }];
    for name in ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos"] {
        all.push(Place { label: w(name), path: join(&home, &w(name)) });
    }
    let drives = unsafe { GetLogicalDrives() };
    for letter in (0..26u16).filter(|l| drives & (1 << l) != 0) {
        // One drive, whose root is the root: the only one there is.
        if letter == 2 && home.len() > 1 {
            all.push(Place { label: w("Everything"), path: alloc::vec![SEPARATOR] });
        }
    }
    all
}
