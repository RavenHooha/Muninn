//! `version.dll`: the version a file says it is, read from its version
//! resource.
//!
//! A version resource is a tree of blocks - `VS_VERSIONINFO`, with the
//! numbers as its value, `StringFileInfo` and `VarFileInfo` under it -
//! that the linker puts in a program's `.rsrc` section
//! ([MS docs, `VS_VERSIONINFO`]). `image` finds it in the file, without
//! loading the file as a program; `tree` walks it. A caller gets a copy
//! of it from `GetFileVersionInfo`, and asks that copy for a value by
//! path: `\StringFileInfo\040904B0\ProductVersion`.
//!
//! The copy is twice as big as the tree. The second half is where the `A`
//! calls put the text they convert, at the place matching the original's,
//! after a mark (`FE2X`) that says the room is there. Windows 11 does the
//! same, and the sizes, the errors and the edges here were read off it.
//!
//! Muninn's own libraries have the resource because tools/stamp.py puts
//! it there. All but one: kernel32, ntdll and kernelbase are one image
//! that is not a file of the usual kind (tools/mkshim.py), so its version
//! is kept in this library's file, as the version resource numbered 2.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/heap.rs"]
mod heap;
mod image;
mod tree;

use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

type Handle = *mut c_void;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetLastError() -> u32;
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *const c_void, how: u32, flags: u32, like: Handle,
    ) -> Handle;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, from: *const u16, n: i32, to: *mut u8, room: i32, unknown: *const u8, used: *mut i32,
    ) -> i32;
}

fn fail(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    0
}

const SLASH: u16 = b'\\' as u16;

fn is_slash(c: u16) -> bool {
    c == SLASH || c == b'/' as u16
}

/// Text up to its NUL, which is not part of it. Read volatile, or
/// the compiler sees `wcslen`, which there is not.
unsafe fn text<'a>(at: *const u16) -> &'a [u16] {
    let mut n = 0;
    unsafe {
        while at.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(at, n)
    }
}

/// An `A` call's name, in UTF-16 with its NUL.
unsafe fn widened(name: *const u8) -> Option<Vec<u16>> {
    unsafe {
        let n = MultiByteToWideChar(0, 0, name, -1, null_mut(), 0).max(0) as usize;
        let mut wide = Vec::new();
        wide.try_reserve_exact(n + 1).ok()?;
        wide.resize(n + 1, 0);
        MultiByteToWideChar(0, 0, name, -1, wide.as_mut_ptr(), n as i32);
        Some(wide)
    }
}

// ---- finding the file ------------------------------------------------------

/// An open file, closed when done with.
struct File(Handle);

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open(path: &[u16]) -> Result<File, u32> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const SHARE_READ_AND_DELETE: u32 = 5;
    const OPEN_EXISTING: u32 = 3;
    const ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let mut name = Vec::new();
    name.try_reserve_exact(path.len() + 1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    name.extend_from_slice(path);
    name.push(0);
    unsafe {
        let attributes = GetFileAttributesW(name.as_ptr());
        if attributes != u32::MAX && attributes & ATTRIBUTE_DIRECTORY != 0 {
            return Err(ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        let file =
            CreateFileW(name.as_ptr(), GENERIC_READ, SHARE_READ_AND_DELETE, null_mut(), OPEN_EXISTING, 0, null_mut());
        if file as isize != -1 {
            return Ok(File(file));
        }
        Err(match GetLastError() {
            ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME => ERROR_FILE_NOT_FOUND,
            error => error,
        })
    }
}

/// The directory of a module's file, with the `\` after it.
fn directory_of(module: Handle) -> ([u16; 520], usize) {
    let mut path = [0u16; 520];
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), 520) } as usize;
    let end = path[..n.min(520)].iter().rposition(|&c| is_slash(c)).map_or(0, |k| k + 1);
    (path, end)
}

/// A name is looked for as a library is: `.dll` is understood when it has
/// no extension, and one with no directory is looked for beside the
/// program, then in the system's directory, then where the program is.
fn find(name: &[u16]) -> Result<File, u32> {
    let last = name.iter().rposition(|&c| is_slash(c)).map_or(0, |k| k + 1);
    let bare = last == 0 && name.get(1) != Some(&(b':' as u16));
    let mut whole = Vec::new();
    whole.try_reserve_exact(name.len() + 4).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    whole.extend_from_slice(name);
    let extension = name[last..].contains(&(b'.' as u16));
    if !extension {
        whole.extend(b".dll".iter().map(|&b| b as u16));
    }
    if bare {
        let (program, n) = directory_of(null_mut());
        let mut system = [0u16; 520];
        let mut m = (unsafe { GetSystemDirectoryW(system.as_mut_ptr(), 519) } as usize).min(519);
        if m > 0 && !is_slash(system[m - 1]) {
            system[m] = SLASH;
            m += 1;
        }
        for directory in [&program[..n], &system[..m]] {
            let mut path = Vec::new();
            path.try_reserve_exact(directory.len() + whole.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            path.extend_from_slice(directory);
            path.extend_from_slice(&whole);
            match open(&path) {
                Err(ERROR_FILE_NOT_FOUND) => {}
                other => return other,
            }
        }
    }
    match open(&whole) {
        Err(ERROR_FILE_NOT_FOUND) if !extension => open(name),
        other => other,
    }
}

macro_rules! wide {
    ($text:literal) => {{
        const N: usize = $text.len();
        const W: [u16; N] = {
            let mut w = [0u16; N];
            let mut i = 0;
            while i < N {
                w[i] = $text[i] as u16;
                i += 1;
            }
            w
        };
        W.as_ptr()
    }};
}

/// Whether a name is one that kernel32's image answers to. The loader
/// says: such a name has kernel32's handle. A name with a directory is
/// the system's own file only when it is in the system's directory.
fn is_kernel32(name: *const u16) -> bool {
    unsafe {
        let kernel32 = GetModuleHandleW(wide!(b"kernel32.dll\0"));
        if GetModuleHandleW(name) != kernel32 {
            return false;
        }
        let name = text(name);
        let end = name.iter().rposition(|&c| is_slash(c)).map_or(0, |k| k + 1);
        let (own, n) = directory_of(kernel32);
        // Only a file that is not of the usual kind needs this.
        let mut path = [0u16; 520];
        let m = (GetModuleFileNameW(kernel32, path.as_mut_ptr(), 520) as usize).min(520);
        let shim = path[..m].ends_with(&[b'.' as u16, b'S' as u16, b'H' as u16, b'M' as u16]);
        shim && (end == 0 || same(&name[..end], &own[..n]))
    }
}

fn same(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(&a, &b)| tree::upper(a) == tree::upper(b) || (is_slash(a) && is_slash(b)))
}

/// A file's version resource.
unsafe fn resource(name: *const u16) -> Result<Vec<u8>, u32> {
    unsafe {
        if name.is_null() || name.read() == 0 {
            return Err(ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        if is_kernel32(name) {
            let mut own = [0u16; 520];
            let own_module = GetModuleHandleW(wide!(b"version.dll\0"));
            let n = GetModuleFileNameW(own_module, own.as_mut_ptr(), 520) as usize;
            return image::version(open(&own[..n.min(520)])?.0, 2);
        }
        image::version(find(text(name))?.0, 1)
    }
}

// ---- the copy ----------------------------------------------------------------

/// The mark after the tree, saying that there is as much room again.
const ROOM_FOLLOWS: [u8; 4] = *b"FE2X";

/// The tree's length, a multiple of four.
fn length(tree: &[u8]) -> usize {
    (tree.len() + 3) & !3
}

unsafe fn size(name: *const u16, handle: *mut u32) -> u32 {
    unsafe {
        if !handle.is_null() {
            handle.write_unaligned(0);
        }
        match resource(name) {
            Ok(tree) => {
                SetLastError(0);
                (2 * length(&tree) + 4) as u32
            }
            Err(e) => fail(e) as u32,
        }
    }
}

/// As much of the tree as half the room holds. A program that gives less
/// than it was told to gets a tree cut short, and what is past the cut is
/// not found in it.
unsafe fn info(name: *const u16, room: u32, into: *mut u8) -> i32 {
    /// The mark, and twice the numbers' block less its last word.
    const LEAST: u32 = 96;
    unsafe {
        let tree = match resource(name) {
            Ok(tree) => tree,
            Err(e) => return fail(e),
        };
        if room < LEAST {
            return fail(ERROR_INSUFFICIENT_BUFFER);
        }
        let n = length(&tree).min((room as usize - 4) / 2 & !3);
        for i in 0..n {
            into.add(i).write(tree.get(i).copied().unwrap_or(0));
        }
        (into as *mut u16).write_unaligned(n as u16);
        (into.add(n) as *mut [u8; 4]).write(ROOM_FOLLOWS);
        SetLastError(0);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32 {
    unsafe { size(name, handle) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoSizeA(name: *const u8, handle: *mut u32) -> u32 {
    unsafe {
        if name.is_null() {
            return size(null_mut(), handle);
        }
        match widened(name) {
            Some(name) => size(name.as_ptr(), handle),
            None => fail(ERROR_NOT_ENOUGH_MEMORY) as u32,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoW(name: *const u16, _handle: u32, room: u32, into: *mut u8) -> i32 {
    unsafe { info(name, room, into) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoA(name: *const u8, _handle: u32, room: u32, into: *mut u8) -> i32 {
    unsafe {
        if name.is_null() {
            return info(null_mut(), room, into);
        }
        match widened(name) {
            Some(name) => info(name.as_ptr(), room, into),
            None => fail(ERROR_NOT_ENOUGH_MEMORY),
        }
    }
}

// The flags say whether to look in the file for the user's language
// (`x.dll.mui`) or in the file itself. Muninn's files are whole.

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoSizeExW(_flags: u32, name: *const u16, handle: *mut u32) -> u32 {
    unsafe { GetFileVersionInfoSizeW(name, handle) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoSizeExA(_flags: u32, name: *const u8, handle: *mut u32) -> u32 {
    unsafe { GetFileVersionInfoSizeA(name, handle) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoExW(
    _flags: u32, name: *const u16, handle: u32, room: u32, into: *mut u8,
) -> i32 {
    unsafe { GetFileVersionInfoW(name, handle, room, into) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetFileVersionInfoExA(
    _flags: u32, name: *const u8, handle: u32, room: u32, into: *mut u8,
) -> i32 {
    unsafe { GetFileVersionInfoA(name, handle, room, into) }
}

// ---- asking the copy ------------------------------------------------------------

/// A value by its path. What is not there leaves the pointer alone and
/// says the length is nothing.
unsafe fn query(copy: *mut u8, path: &[u16], out: *mut *mut c_void, count: *mut u32, narrow: bool) -> i32 {
    unsafe {
        let n = (copy as *const u16).read_unaligned() as usize;
        let tree = core::slice::from_raw_parts(copy, n);
        let give = |n: usize| {
            if !count.is_null() {
                count.write_unaligned(n as u32);
            }
        };
        let Some(value) = tree::find(tree, path) else {
            give(0);
            return fail(if n == 0 { ERROR_INVALID_DATA } else { ERROR_RESOURCE_TYPE_NOT_FOUND });
        };
        give(value.count);
        let mut at = copy.add(value.at);
        if narrow && value.text && value.held > 0 {
            // A tree a program found for itself has no room marked, and
            // was half the size again when Windows was sixteen bits wide.
            let marked = (copy.add(n) as *const [u8; 4]).read() == ROOM_FOLLOWS;
            let to = copy.add(if marked { n + 4 + value.at } else { n + value.at / 2 });
            let (from, units) = (at as *const u16, value.held as i32);
            give(WideCharToMultiByte(0, 0, from, units, to, 2 * units, null_mut(), null_mut()) as usize);
            at = to;
        }
        if !out.is_null() {
            out.write_unaligned(at as *mut c_void);
        }
        SetLastError(0);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VerQueryValueW(
    copy: *mut u8, path: *const u16, out: *mut *mut c_void, count: *mut u32,
) -> i32 {
    unsafe { query(copy, text(path), out, count, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn VerQueryValueA(
    copy: *mut u8, path: *const u8, out: *mut *mut c_void, count: *mut u32,
) -> i32 {
    unsafe {
        match widened(path) {
            Some(path) => query(copy, text(path.as_ptr()), out, count, true),
            None => fail(ERROR_NOT_ENOUGH_MEMORY),
        }
    }
}
