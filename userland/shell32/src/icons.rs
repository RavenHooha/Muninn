//! Icons out of a program's or a library's file: `ExtractIconW`.
//!
//! A program asks for the icon a file carries - its own, to put on a
//! window, as VLC's video window does, or another's, to show beside its
//! name. The icons are in the file's resources: groups of pictures of one
//! icon at several sizes (RT_GROUP_ICON), and the pictures themselves
//! (RT_ICON). This reads them out of the file as it is on the disk - the
//! headers, then the one section the resources are in - so nothing of
//! the file is loaded or run, and makes the icon with user32, which
//! knows how to pick the picture that suits the usual size and how to
//! make an icon of it.
//!
//! What it answers is what this machine's Windows answered: the icon of
//! the group at that place in the file's own order; for -1, how many
//! groups there are; for any other negative number, the group with that
//! identifier; nothing, and no error, for a place past the last group and
//! for a file that is no program; nothing and the file system's error for
//! a file that is not there; nothing and ERROR_RESOURCE_TYPE_NOT_FOUND
//! for a program with resources and no icons among them, and
//! ERROR_RESOURCE_DATA_NOT_FOUND for one with no resources at all. Not here: an `.ico` file by itself, and
//! the other calls of the family (`ExtractIconEx`, `ExtractAssociatedIcon`).

use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

use crate::Handle;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(file: Handle, into: *mut u8, bytes: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn SetFilePointerEx(file: Handle, to: i64, now: *mut i64, from: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn SearchPathW(
        path: *const u16, name: *const u16, extension: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16,
    ) -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LookupIconIdFromDirectoryEx(group: *const u8, icon: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn CreateIconFromResourceEx(bits: *const u8, bytes: u32, icon: i32, version: u32, cx: i32, cy: i32, flags: u32) -> Handle;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LR_DEFAULTSIZE: u32 = 0x40;
/// An entry whose top bit is set leads to another table, not to data;
/// and a name with it set is text, not a number.
const DEEPER: u32 = 0x8000_0000;

/// So many bytes of a file from a place, or None if they are not all
/// there.
unsafe fn read(file: Handle, from: u64, bytes: usize) -> Option<Vec<u8>> {
    let mut out = alloc::vec![0u8; bytes];
    let mut got = 0u32;
    unsafe {
        if SetFilePointerEx(file, from as i64, null_mut(), 0) == 0
            || ReadFile(file, out.as_mut_ptr(), bytes as u32, &mut got, null_mut()) == 0
        {
            return None;
        }
    }
    (got as usize == bytes).then_some(out)
}

fn word(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn half(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as u32)
}

/// A file's resources: the section they are in, as it is in the file,
/// and where in the image that section and the resource tree begin.
struct Resources {
    section: Vec<u8>,
    section_rva: u32,
    /// The tree's root, from the section's start.
    root: usize,
}

/// What a file turned out to be.
enum Opened {
    /// Not there, or not to be read: the file system has said why.
    Missing,
    /// There, and not a program for this machine's Windows.
    NotAProgram,
    /// A program with no resources at all.
    NoResources,
    Program(Resources),
}

unsafe fn open(name: *const u16) -> Opened {
    const GENERIC_READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    unsafe {
        // As it is named, or where a bare name is found.
        let mut found = [0u16; 520];
        let n = SearchPathW(core::ptr::null(), name, core::ptr::null(), found.len() as u32, found.as_mut_ptr(), null_mut());
        let path = if n > 0 && (n as usize) < found.len() { found.as_ptr() } else { name };
        let file = CreateFileW(path, GENERIC_READ, 1, null_mut(), OPEN_EXISTING, 0, null_mut());
        if file.is_null() || file as isize == -1 {
            return Opened::Missing;
        }
        let opened = parse(file);
        CloseHandle(file);
        opened
    }
}

unsafe fn parse(file: Handle) -> Opened {
    unsafe {
        let Some(start) = read(file, 0, 0x40) else { return Opened::NotAProgram };
        if start[..2] != *b"MZ" {
            return Opened::NotAProgram;
        }
        let pe = word(&start, 0x3C).unwrap_or(0) as u64;
        let Some(head) = read(file, pe, 24) else { return Opened::NotAProgram };
        if head[..4] != *b"PE\0\0" {
            return Opened::NotAProgram;
        }
        let (sections, optional) = (half(&head, 6).unwrap_or(0) as usize, half(&head, 20).unwrap_or(0) as usize);
        let Some(rest) = read(file, pe + 24, optional + 40 * sections) else { return Opened::NotAProgram };
        // The data directories are 112 bytes into a 64-bit optional
        // header and 96 into a 32-bit one; the resources are the third.
        let directories = match half(&rest, 0) {
            Some(0x20B) => 112,
            Some(0x10B) => 96,
            _ => return Opened::NotAProgram,
        };
        let tree = match word(&rest, directories + 2 * 8) {
            Some(rva) if rva != 0 && directories + 3 * 8 <= optional => rva,
            _ => return Opened::NoResources,
        };
        for i in 0..sections {
            let at = optional + 40 * i;
            let (Some(size), Some(rva), Some(held), Some(place)) =
                (word(&rest, at + 8), word(&rest, at + 12), word(&rest, at + 16), word(&rest, at + 20))
            else {
                break;
            };
            if (rva..rva.saturating_add(size.max(held))).contains(&tree) {
                let Some(section) = read(file, place as u64, held.min(size.max(held)) as usize) else { break };
                return Opened::Program(Resources { section, section_rva: rva, root: (tree - rva) as usize });
            }
        }
        Opened::NoResources
    }
}

impl Resources {
    /// The entries of the table at a place in the tree: what each is
    /// called - a number, or with the top bit set the place of its name -
    /// and what it leads to.
    fn entries(&self, table: usize) -> impl Iterator<Item = (u32, u32)> + '_ {
        let at = self.root + table;
        let count = half(&self.section, at + 12).unwrap_or(0) + half(&self.section, at + 14).unwrap_or(0);
        (0..count as usize).filter_map(move |i| Some((word(&self.section, at + 16 + 8 * i)?, word(&self.section, at + 20 + 8 * i)?)))
    }

    /// The table under the entry of a table that has this number.
    fn under(&self, table: usize, number: u32) -> Option<usize> {
        self.entries(table).find(|&(name, to)| name == number && to & DEEPER != 0).map(|(_, to)| (to & !DEEPER) as usize)
    }

    /// The bytes of a resource given the table of its languages: the
    /// first language's.
    fn data(&self, languages: usize) -> Option<&[u8]> {
        let (_, leaf) = self.entries(languages).find(|&(_, to)| to & DEEPER == 0)?;
        let at = self.root + leaf as usize;
        let (rva, size) = (word(&self.section, at)?, word(&self.section, at + 4)? as usize);
        let from = rva.checked_sub(self.section_rva)? as usize;
        self.section.get(from..from.checked_add(size)?)
    }
}

fn fail(code: u32) -> Handle {
    unsafe { crate::folders::SetLastError(code) };
    null_mut()
}

/// The icon at a place in a file, or how many there are.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtractIconW(_instance: Handle, file: *const u16, index: u32) -> Handle {
    unsafe {
        if file.is_null() || file.read_unaligned() == 0 {
            return fail(ERROR_INVALID_PARAMETER);
        }
        let resources = match open(file) {
            Opened::Missing => return null_mut(),
            Opened::NotAProgram => return fail(0),
            Opened::NoResources => return fail(ERROR_RESOURCE_DATA_NOT_FOUND),
            Opened::Program(resources) => resources,
        };
        let Some(groups) = resources.under(0, RT_GROUP_ICON) else { return fail(ERROR_RESOURCE_TYPE_NOT_FOUND) };
        if index == u32::MAX {
            return resources.entries(groups).count() as Handle;
        }
        // A place in the file's order; or, negative, a group's own number.
        let chosen = if (index as i32) < 0 {
            resources.entries(groups).find(|&(name, _)| name == (index as i32).unsigned_abs())
        } else {
            resources.entries(groups).nth(index as usize)
        };
        let icon = chosen
            .filter(|&(_, to)| to & DEEPER != 0)
            .and_then(|(_, to)| resources.data((to & !DEEPER) as usize))
            // The group must hold all the entries it says it has.
            .filter(|group| group.len() >= 6 && group.len() >= 6 + 14 * half(group, 4).unwrap_or(0) as usize)
            .and_then(|group| {
                let picture = LookupIconIdFromDirectoryEx(group.as_ptr(), 1, 0, 0, LR_DEFAULTSIZE);
                let bits = resources.data(resources.under(resources.under(0, RT_ICON)?, picture as u32)?)?;
                let made = CreateIconFromResourceEx(bits.as_ptr(), bits.len() as u32, 1, 0x0003_0000, 0, 0, LR_DEFAULTSIZE);
                (!made.is_null()).then_some(made)
            });
        icon.unwrap_or_else(|| fail(0))
    }
}

/// The same with the file's name in the system's code page.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExtractIconA(instance: Handle, file: *const u8, index: u32) -> Handle {
    unsafe {
        if file.is_null() || file.read() == 0 {
            return fail(ERROR_INVALID_PARAMETER);
        }
        let mut wide = [0u16; 520];
        if MultiByteToWideChar(0, 0, file, -1, wide.as_mut_ptr(), wide.len() as i32) == 0 {
            return fail(ERROR_INVALID_PARAMETER);
        }
        ExtractIconW(instance, wide.as_ptr(), index)
    }
}
