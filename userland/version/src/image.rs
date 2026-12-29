//! The version resource in a program's file, found by reading the file:
//! the headers, the section the resources are in, and three levels of
//! directory - the type, the number, the language ([MS docs, "PE Format",
//! "The .rsrc Section"]). A few short reads, whatever the file's size.

use alloc::vec::Vec;
use core::ffi::c_void;

use crate::{ERROR_NOT_ENOUGH_MEMORY, ERROR_RESOURCE_DATA_NOT_FOUND, ERROR_RESOURCE_TYPE_NOT_FOUND, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetFilePointerEx(file: Handle, to: i64, now: *mut i64, from: u32) -> i32;
    fn ReadFile(file: Handle, into: *mut c_void, n: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
}

const RT_VERSION: u32 = 16;
/// The version of Muninn's build of a file is in American English, and
/// where a file has several this is the one taken.
const ENGLISH: u32 = 0x409;
/// The top bit of a directory's entry: it leads to another directory.
const DEEPER: u32 = 1 << 31;

/// What is at a place in the file, or that it is no program.
fn read(file: Handle, at: u64, into: &mut [u8]) -> Result<(), u32> {
    let mut got = 0;
    let ok = unsafe {
        SetFilePointerEx(file, at as i64, core::ptr::null_mut(), 0) != 0
            && ReadFile(file, into.as_mut_ptr() as *mut c_void, into.len() as u32, &mut got, core::ptr::null_mut()) != 0
    };
    if ok && got as usize == into.len() { Ok(()) } else { Err(ERROR_RESOURCE_DATA_NOT_FOUND) }
}

fn word(from: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([from[at], from[at + 1]]) as u32
}

fn long(from: &[u8], at: usize) -> u32 {
    word(from, at) | word(from, at + 2) << 16
}

/// The resources' section: where it is in the file and in memory, and how
/// much of it the file holds.
struct Section {
    offset: u32,
    address: u32,
    size: u32,
}

impl Section {
    /// Finds the section the resource directory's address is in. The
    /// address is the start of the directory, which need not be the
    /// section's; returned with it.
    fn find(file: Handle) -> Result<(Section, u32), u32> {
        let mut dos = [0u8; 64];
        read(file, 0, &mut dos)?;
        let pe = long(&dos, 60) as u64;
        let mut header = [0u8; 24];
        read(file, pe, &mut header)?;
        if &dos[..2] != b"MZ" || &header[..4] != b"PE\0\0" {
            return Err(ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        let optional = pe + 24;
        let mut magic = [0u8; 2];
        read(file, optional, &mut magic)?;
        // The directories follow the rest of the optional header, which
        // is 96 bytes in a 32-bit program and 112 in a 64-bit one.
        let directories = match word(&magic, 0) {
            0x10B => 96,
            0x20B => 112,
            _ => return Err(ERROR_RESOURCE_DATA_NOT_FOUND),
        };
        let mut resources = [0u8; 8];
        let (count, size) = (word(&header, 6), word(&header, 20));
        if size < directories + 24 {
            return Err(ERROR_RESOURCE_DATA_NOT_FOUND);
        }
        read(file, optional + directories as u64 + 16, &mut resources)?;
        let root = long(&resources, 0);
        if root == 0 {
            // A program with no resources of any kind.
            return Err(ERROR_RESOURCE_TYPE_NOT_FOUND);
        }
        for i in 0..count {
            let mut section = [0u8; 40];
            read(file, optional + size as u64 + 40 * i as u64, &mut section)?;
            let found = Section { offset: long(&section, 20), address: long(&section, 12), size: long(&section, 16) };
            if root >= found.address && root - found.address < found.size {
                return Ok((found, root));
            }
        }
        Err(ERROR_RESOURCE_DATA_NOT_FOUND)
    }

    /// What is at an address, if all of it is in the section.
    fn read(&self, file: Handle, address: u64, into: &mut [u8]) -> Result<(), u32> {
        match address.checked_sub(self.address as u64) {
            Some(at) if at + into.len() as u64 <= self.size as u64 => read(file, self.offset as u64 + at, into),
            _ => Err(ERROR_RESOURCE_DATA_NOT_FOUND),
        }
    }

    /// Where a directory's entry leads: the one numbered `want`, or with
    /// `any`, failing that, the first.
    fn entry(&self, file: Handle, root: u32, directory: u32, want: u32, any: bool) -> Result<u32, u32> {
        let at = root as u64 + directory as u64;
        let mut counts = [0u8; 16];
        self.read(file, at, &mut counts)?;
        let mut first = None;
        for i in 0..(word(&counts, 12) + word(&counts, 14)) as u64 {
            let mut entry = [0u8; 8];
            self.read(file, at + 16 + 8 * i, &mut entry)?;
            let to = long(&entry, 4);
            if long(&entry, 0) == want {
                return Ok(to);
            }
            first = first.or(Some(to));
        }
        first.filter(|_| any).ok_or(ERROR_RESOURCE_TYPE_NOT_FOUND)
    }
}

/// The version resource with a number: 1 for the file's own.
pub fn version(file: Handle, number: u32) -> Result<Vec<u8>, u32> {
    let (section, root) = Section::find(file)?;
    let mut place = 0;
    for (want, any) in [(RT_VERSION, false), (number, false), (ENGLISH, true)] {
        if place & DEEPER == 0 && place != 0 {
            return Err(ERROR_RESOURCE_TYPE_NOT_FOUND);
        }
        place = section.entry(file, root, place & !DEEPER, want, any)?;
    }
    let mut leaf = [0u8; 16];
    section.read(file, root as u64 + place as u64, &mut leaf)?;
    let mut length = [0u8; 2];
    section.read(file, long(&leaf, 0) as u64, &mut length)?;
    // The tree's own length, or the resource's if that is shorter.
    let n = word(&length, 0).min(long(&leaf, 4)) as usize;
    let mut tree = Vec::new();
    tree.try_reserve_exact(n).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    tree.resize(n, 0);
    section.read(file, long(&leaf, 0) as u64, &mut tree)?;
    Ok(tree)
}
