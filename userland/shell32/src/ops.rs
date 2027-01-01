//! Moving, copying and deleting files and whole folders: the work
//! itself, which `IFileOperation` and `SHFileOperation` (fileop.rs) are
//! two ways of asking for.
//!
//! Nothing here is the shell's way of speaking: a path in, a path out,
//! and an error as the file calls give it. What to do when the name is
//! taken is said by whoever asks - replace what is there, leave it and
//! fail, or find a free name beside it - and a folder onto a folder is
//! the two made one, each thing in it by the same rule.
//!
//! A move is a rename where the filesystem can do it as one, which it
//! can within a folder. Anywhere else - another folder, another volume -
//! it is a copy and then the original taken away, and a copy that fails
//! part way takes away what it made. Nothing is changed on the laptop's
//! Windows volume: the kernel refuses, and the refusal
//! (ERROR_WRITE_PROTECT) is passed on as it came.

use alloc::vec::Vec;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn FindFirstFileW(name: *const u16, into: *mut Found) -> *mut c_void;
    fn FindNextFileW(search: *mut c_void, into: *mut Found) -> i32;
    fn FindClose(search: *mut c_void) -> i32;
}

pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_PATH_NOT_FOUND: u32 = 3;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_FILE_EXISTS: u32 = 80;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
/// The thing and where it is to go are one and the same.
pub const SAME: u32 = 0x1_0001;
/// A folder was to go inside itself.
pub const INSIDE_ITSELF: u32 = 0x1_0002;

const SEPARATOR: u16 = b'\\' as u16;
const DIRECTORY: u32 = 0x10;
const MOVEFILE_REPLACE_EXISTING: u32 = 1;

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

/// What to do when the name a thing is to have is taken.
#[derive(Clone, Copy, PartialEq)]
pub enum Clash {
    /// What is there goes.
    Replace,
    /// What is there stays, and the thing is not moved or copied.
    Keep,
    /// A free name is found beside it: `name - Copy.txt`.
    Rename,
}

fn z(path: &[u16]) -> Vec<u16> {
    path.iter().copied().chain([0]).collect()
}

fn last_error() -> u32 {
    match unsafe { GetLastError() } {
        0 => ERROR_ACCESS_DENIED,
        e => e,
    }
}

/// Some(true) for a folder, Some(false) for a file, None for nothing.
pub fn kind(path: &[u16]) -> Option<bool> {
    match unsafe { GetFileAttributesW(z(path).as_ptr()) } {
        u32::MAX => None,
        a => Some(a & DIRECTORY != 0),
    }
}

pub fn join(folder: &[u16], name: &[u16]) -> Vec<u16> {
    let mut path = folder.to_vec();
    if path.last() != Some(&SEPARATOR) {
        path.push(SEPARATOR);
    }
    path.extend_from_slice(name);
    path
}

/// The folder a path is in, with the `\` of a root kept.
pub fn parent(path: &[u16]) -> &[u16] {
    match path.iter().rposition(|&c| c == SEPARATOR) {
        Some(at) if at <= 2 => &path[..at + 1],
        Some(at) => &path[..at],
        None => &[],
    }
}

pub fn name_of(path: &[u16]) -> &[u16] {
    match path.iter().rposition(|&c| c == SEPARATOR) {
        Some(at) => &path[at + 1..],
        None => path,
    }
}

fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}

pub fn same_path(a: &[u16], b: &[u16]) -> bool {
    let trim = |p: &[u16]| p.len() - (p.len() > 3 && p.last() == Some(&SEPARATOR)) as usize;
    let (a, b) = (&a[..trim(a)], &b[..trim(b)]);
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| lower(x) == lower(y))
}

/// Whether `inner` is `outer` or somewhere inside it.
pub fn within(outer: &[u16], inner: &[u16]) -> bool {
    same_path(outer, inner)
        || (inner.len() > outer.len() && inner[outer.len()] == SEPARATOR && same_path(outer, &inner[..outer.len()]))
}

/// The names in a folder.
fn names(folder: &[u16]) -> Vec<Vec<u16>> {
    let mut all = Vec::new();
    let mut found = Found { attributes: 0, times: [0; 6], size: [0; 2], reserved: [0; 2], name: [0; 260], short: [0; 14] };
    let search = unsafe { FindFirstFileW(z(&join(folder, &[b'*' as u16])).as_ptr(), &mut found) };
    if search as isize == -1 {
        return all;
    }
    loop {
        let n = found.name.iter().position(|&c| c == 0).unwrap_or(found.name.len());
        let name = &found.name[..n];
        if !(name.len() <= 2 && name.iter().all(|&c| c == b'.' as u16)) {
            all.push(name.to_vec());
        }
        if unsafe { FindNextFileW(search, &mut found) } == 0 {
            break;
        }
    }
    unsafe { FindClose(search) };
    all
}

/// What a name with `*` or `?` in its last part stands for: the things
/// in its folder that fit it - only the files, if asked.
pub fn fitting(pattern: &[u16], files_only: bool) -> Vec<Vec<u16>> {
    let folder = parent(pattern);
    let mut all = Vec::new();
    let mut found = Found { attributes: 0, times: [0; 6], size: [0; 2], reserved: [0; 2], name: [0; 260], short: [0; 14] };
    let search = unsafe { FindFirstFileW(z(pattern).as_ptr(), &mut found) };
    if search as isize == -1 {
        return all;
    }
    loop {
        let n = found.name.iter().position(|&c| c == 0).unwrap_or(found.name.len());
        let name = &found.name[..n];
        let itself = name.len() <= 2 && name.iter().all(|&c| c == b'.' as u16);
        if !itself && !(files_only && found.attributes & DIRECTORY != 0) {
            all.push(join(folder, name));
        }
        if unsafe { FindNextFileW(search, &mut found) } == 0 {
            break;
        }
    }
    unsafe { FindClose(search) };
    all
}

/// A name beside one that is taken, as Windows makes one:
/// `name - Copy.txt`, then `name - Copy (2).txt`, `name - Copy (3).txt`...
fn free_name(folder: &[u16], name: &[u16]) -> Option<Vec<u16>> {
    let dot = name.iter().rposition(|&c| c == b'.' as u16).filter(|&at| at > 0).unwrap_or(name.len());
    (1..1000u32).find_map(|n| {
        let mut new = name[..dot].to_vec();
        new.extend(" - Copy".encode_utf16());
        if n > 1 {
            new.extend_from_slice(&[b' ' as u16, b'(' as u16]);
            let digits = [n / 100, n / 10 % 10, n % 10];
            new.extend(digits.iter().skip_while(|&&d| d == 0).map(|&d| b'0' as u16 + d as u16));
            new.push(b')' as u16);
        }
        new.extend_from_slice(&name[dot..]);
        kind(&join(folder, &new)).is_none().then_some(new)
    })
}

/// Whoever is told of each file and folder as the work gets to it:
/// where it is, where it is to be (nothing, for one being deleted), and
/// None before it is done, what came of it after.
pub type Teller<'a> = &'a mut dyn FnMut(&[u16], &[u16], Option<Result<(), u32>>);

/// Takes a file or a whole folder away, for good; what is inside a
/// folder before the folder.
pub fn delete(path: &[u16], each: Teller) -> Result<(), u32> {
    each(path, &[], None);
    let done = match kind(path) {
        None => Err(ERROR_FILE_NOT_FOUND),
        Some(false) => match unsafe { DeleteFileW(z(path).as_ptr()) } {
            0 => Err(last_error()),
            _ => Ok(()),
        },
        Some(true) => {
            for name in names(path) {
                delete(&join(path, &name), each)?;
            }
            match unsafe { RemoveDirectoryW(z(path).as_ptr()) } {
                0 => Err(last_error()),
                _ => Ok(()),
            }
        }
    };
    each(path, &[], Some(done));
    done
}

/// The same, telling nobody.
fn remove(path: &[u16]) -> Result<(), u32> {
    delete(path, &mut |_, _, _| {})
}

/// Where a thing is to go, settled against what is there already: the
/// path, and whether a file there is to be replaced.
fn settle(from: &[u16], folder: &[u16], name: &[u16], clash: Clash) -> Result<(Vec<u16>, bool), u32> {
    let is_folder = kind(from).ok_or(if kind(parent(from)) == Some(true) { ERROR_FILE_NOT_FOUND } else { ERROR_PATH_NOT_FOUND })?;
    if kind(folder) != Some(true) {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let plain = !name.is_empty() && !name.iter().any(|&c| c < 0x20 || (c < 0x80 && b"\\/:*?\"<>|".contains(&(c as u8))));
    if !plain {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let to = join(folder, name);
    if is_folder && within(from, &to) && !same_path(from, &to) {
        return Err(INSIDE_ITSELF);
    }
    match kind(&to) {
        None => Ok((to, false)),
        Some(_) if same_path(from, &to) => Err(SAME),
        Some(_) if clash == Clash::Rename => {
            free_name(folder, name).map(|new| (join(folder, &new), false)).ok_or(ERROR_FILE_EXISTS)
        }
        Some(_) if clash == Clash::Keep => Err(ERROR_ALREADY_EXISTS),
        // A file does not replace a folder, nor a folder a file.
        Some(there) if there != is_folder => Err(ERROR_ACCESS_DENIED),
        Some(_) => Ok((to, true)),
    }
}

/// Copies one file, or a folder and all in it, to a path settled
/// already, a folder before what is in it. What was made is taken away
/// again if not all of it could be - but never what was there before it
/// began.
fn copy_tree(from: &[u16], to: &[u16], clash: Clash, each: Teller) -> Result<(), u32> {
    each(from, to, None);
    if kind(from) == Some(false) {
        let done = match unsafe { CopyFileW(z(from).as_ptr(), z(to).as_ptr(), (clash != Clash::Replace) as i32) } {
            0 => Err(last_error()),
            _ => Ok(()),
        };
        each(from, to, Some(done));
        return done;
    }
    let made = kind(to).is_none();
    if made && unsafe { CreateDirectoryW(z(to).as_ptr(), core::ptr::null_mut()) } == 0 {
        let why = last_error();
        each(from, to, Some(Err(why)));
        return Err(why);
    }
    each(from, to, Some(Ok(())));
    for name in names(from) {
        let inside = join(from, &name);
        let done = settle(&inside, to, &name, clash).and_then(|(into, _)| copy_tree(&inside, &into, clash, each));
        if let Err(why) = done {
            if made {
                let _ = remove(to);
            }
            return Err(why);
        }
    }
    Ok(())
}

/// Copies a file or a folder into a folder under a name. Where the copy
/// is.
pub fn copy(from: &[u16], folder: &[u16], name: &[u16], clash: Clash, each: Teller) -> Result<Vec<u16>, u32> {
    let (to, _) = settle(from, folder, name, clash)?;
    copy_tree(from, &to, clash, each)?;
    Ok(to)
}

/// Moves a file or a folder into a folder under a name. Where it is now.
pub fn move_to(from: &[u16], folder: &[u16], name: &[u16], clash: Clash) -> Result<Vec<u16>, u32> {
    let (to, replacing) = settle(from, folder, name, clash)?;
    let is_folder = kind(from) == Some(true);
    // A folder onto a folder: each thing in it moved in, and the empty
    // folder it leaves taken away.
    if is_folder && replacing {
        for inside in names(from) {
            move_to(&join(from, &inside), &to, &inside, clash)?;
        }
        return match unsafe { RemoveDirectoryW(z(from).as_ptr()) } {
            0 => Err(last_error()),
            _ => Ok(to),
        };
    }
    let flags = if replacing { MOVEFILE_REPLACE_EXISTING } else { 0 };
    if unsafe { MoveFileExW(z(from).as_ptr(), z(&to).as_ptr(), flags) } != 0 {
        return Ok(to);
    }
    match last_error() {
        // The filesystem renames within a folder and no further: to
        // another folder or another volume it is a copy, and then the
        // original taken away.
        ERROR_NOT_SUPPORTED => {
            copy_tree(from, &to, clash, &mut |_, _, _| {})?;
            match remove(from) {
                Ok(()) => Ok(to),
                Err(why) => {
                    // The original would not go: the copy does, so that
                    // there are not two.
                    let _ = remove(&to);
                    Err(why)
                }
            }
        }
        why => Err(why),
    }
}

/// Gives a file or a folder another name where it is.
pub fn rename(from: &[u16], name: &[u16], clash: Clash) -> Result<Vec<u16>, u32> {
    let folder = parent(from).to_vec();
    match move_to(from, &folder, name, clash) {
        // The name it has already, but for the case of its letters: that
        // is a rename too, and the filesystem's to make. Exactly the name
        // it has is nothing to do, and nothing wrong.
        Err(SAME) if name_of(from) != name => {
            let to = join(&folder, name);
            match unsafe { MoveFileExW(z(from).as_ptr(), z(&to).as_ptr(), 0) } {
                0 => Err(last_error()),
                _ => Ok(to),
            }
        }
        Err(SAME) => Ok(from.to_vec()),
        other => other,
    }
}

/// Makes a folder, and those it is in.
pub fn make_folder(path: &[u16]) -> Result<(), u32> {
    match kind(path) {
        Some(true) => return Ok(()),
        Some(false) => return Err(ERROR_ALREADY_EXISTS),
        None => {}
    }
    let above = parent(path);
    if above.len() >= path.len() || above.is_empty() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    make_folder(above)?;
    match unsafe { CreateDirectoryW(z(path).as_ptr(), core::ptr::null_mut()) } {
        0 => Err(last_error()),
        _ => Ok(()),
    }
}
