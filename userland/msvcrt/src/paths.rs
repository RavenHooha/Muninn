//! Files by name, with the name wide: `_wstat64`, `_wmkdir`, `_wrename`,
//! `_wunlink`, `_waccess`, `_wgetcwd`, `_wfullpath`, the `_wfindfirst`
//! family and their neighbours.
//!
//! Each is kernel32's call for the same thing with the C runtime's way of
//! saying what went wrong: -1 or null, and `errno`. Which `errno` each
//! failure leaves - a directory that is not empty, a name that is a file
//! where a directory was meant, a rename onto something that exists - is
//! what this machine's Windows left when its msvcrt.dll was put through
//! the same failures, and `crttest` holds those answers.
//!
//! The structures a program compiles against are msvcrt.dll's own for
//! sixty-four bits, read off the bytes Windows wrote into a buffer:
//! `_wfinddata_t` with eight-byte times and a four-byte size, `__stat64`
//! with eight-byte times and size, and `_wstat`'s with a four-byte size.

use super::*;

const ERANGE: i32 = 34;
const ENOTEMPTY: i32 = 41;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const INVALID: u32 = u32::MAX;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    fn GetFileAttributesExW(name: *const u16, level: u32, into: *mut u8) -> i32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn GetCurrentDirectoryW(room: u32, into: *mut u16) -> u32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16) -> u32;
    fn FindFirstFileW(pattern: *const u16, into: *mut u8) -> *mut c_void;
    fn FindNextFileW(find: *mut c_void, into: *mut u8) -> i32;
    fn FindClose(find: *mut c_void) -> i32;
    fn WideCharToMultiByte(
        code_page: u32, flags: u32, wide: *const u16, wide_len: i32, narrow: *mut u8, narrow_len: i32,
        default: *const u8, used_default: *mut i32,
    ) -> i32;
    fn SetFileTime(handle: *mut c_void, created: *const u64, accessed: *const u64, written: *const u64) -> i32;
}

/// The C error for a Win32 one, for the calls here.
fn errno_of(win32: u32) -> i32 {
    match win32 {
        2 | 3 | 15 | 18 | 53 | 67 | 123 | 161 => ENOENT, // not found, in its several spellings
        5 | 32 | 33 | 19 => EACCES,
        80 | 183 => EEXIST,
        145 => ENOTEMPTY,
        267 => EINVAL, // the name is not a directory's
        8 | 14 => ENOMEM,
        112 => 28, // ENOSPC
        206 => ENAMETOOLONG,
        _ => EINVAL,
    }
}

/// -1 and the C error for what kernel32 just refused.
unsafe fn refused() -> i32 {
    unsafe { failed(errno_of(GetLastError()), -1) }
}

/// A FILETIME as seconds since 1970. A FILETIME of nought is no time at
/// all - a volume that keeps none says it - and stays nought: a time a
/// program can see is missing, and not a date in 1601.
fn seconds_of(filetime: u64) -> i64 {
    if filetime == 0 { 0 } else { (filetime / 10_000_000) as i64 - 11_644_473_600 }
}

// ---- making, removing, renaming ------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wmkdir(name: *const u16) -> i32 {
    unsafe { if CreateDirectoryW(name, core::ptr::null_mut()) != 0 { 0 } else { refused() } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wrmdir(name: *const u16) -> i32 {
    unsafe { if RemoveDirectoryW(name) != 0 { 0 } else { refused() } }
}

/// Removes a file. A directory is not one, and a file marked read-only is
/// not removed: both are EACCES.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wunlink(name: *const u16) -> i32 {
    unsafe { if DeleteFileW(name) != 0 { 0 } else { refused() } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wremove(name: *const u16) -> i32 {
    unsafe { _wunlink(name) }
}

/// A new name for a file or a directory. Onto a name that is there
/// already is refused, EEXIST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wrename(from: *const u16, to: *const u16) -> i32 {
    unsafe { if MoveFileExW(from, to, 0) != 0 { 0 } else { refused() } }
}

/// Whether a name is there, and with a mode asking to write, whether it
/// may be written: a file marked read-only may not, EACCES. A directory
/// may always.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _waccess(name: *const u16, mode: i32) -> i32 {
    unsafe {
        let attributes = GetFileAttributesW(name);
        if attributes == INVALID {
            return refused();
        }
        if mode & 2 != 0 && attributes & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY) == FILE_ATTRIBUTE_READONLY {
            return failed(EACCES, -1);
        }
        0
    }
}

/// The one permission Windows keeps for a file: without the owner's
/// write bit it is marked read-only, and with it the mark is taken off.
///
/// Nothing under kernel32 sets a file's attributes yet, so a change of
/// the mark is refused there and the refusal is this call's: -1. Asking
/// for what the file already is succeeds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wchmod(name: *const u16, mode: i32) -> i32 {
    unsafe {
        const S_IWRITE: i32 = 0x80;
        let attributes = GetFileAttributesW(name);
        if attributes == INVALID {
            return refused();
        }
        let wanted = if mode & S_IWRITE != 0 {
            attributes & !FILE_ATTRIBUTE_READONLY
        } else {
            attributes | FILE_ATTRIBUTE_READONLY
        };
        if wanted != attributes && SetFileAttributesW(name, wanted) == 0 {
            return refused();
        }
        0
    }
}

// ---- where a name is -----------------------------------------------------

/// The current directory. With no buffer one is made, as long as the
/// directory needs or as long as was asked for, whichever is more; a
/// buffer too short for it is ERANGE.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wgetcwd(into: *mut u16, size: i32) -> *mut u16 {
    unsafe {
        let needed = GetCurrentDirectoryW(0, core::ptr::null_mut()) as usize;
        if needed == 0 {
            return failed(errno_of(GetLastError()), core::ptr::null_mut());
        }
        let into = if into.is_null() {
            let made = malloc(needed.max(size.max(0) as usize) * 2) as *mut u16;
            if made.is_null() {
                return failed(ENOMEM, core::ptr::null_mut());
            }
            made
        } else if (size.max(0) as usize) < needed {
            return failed(ERANGE, core::ptr::null_mut());
        } else {
            into
        };
        GetCurrentDirectoryW(needed as u32, into);
        into
    }
}

/// The current drive: one for A, three for C.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _getdrive() -> i32 {
    unsafe {
        let mut here = [0u16; 4];
        let mut whole = [0u16; 520];
        GetCurrentDirectoryW(whole.len() as u32, whole.as_mut_ptr());
        here[..2].copy_from_slice(&whole[..2]);
        drive_of(here.as_ptr()).map_or(0, |d| d as i32 + 1)
    }
}

/// The current directory on a drive (nought for the current one, one for
/// A). There is one current directory here, so another drive's is its
/// root.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wgetdcwd(drive: i32, into: *mut u16, size: i32) -> *mut u16 {
    unsafe {
        if drive == 0 || drive == _getdrive() {
            return _wgetcwd(into, size);
        }
        if !(1..=26).contains(&drive) {
            return failed(EACCES, core::ptr::null_mut());
        }
        let root = [b'A' as u16 + drive as u16 - 1, b':' as u16, b'\\' as u16, 0];
        if GetFileAttributesW(root.as_ptr()) == INVALID {
            return failed(EACCES, core::ptr::null_mut());
        }
        let into = if into.is_null() {
            let made = malloc(4usize.max(size.max(0) as usize) * 2) as *mut u16;
            if made.is_null() {
                return failed(ENOMEM, core::ptr::null_mut());
            }
            made
        } else if size < 4 {
            return failed(ERANGE, core::ptr::null_mut());
        } else {
            into
        };
        wcscpy(into, root.as_ptr());
        into
    }
}

/// A name as its whole path from the drive down, `.` and `..` worked out.
/// No name, or an empty one, is the current directory. With no buffer one
/// is made; one too short is ERANGE.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfullpath(into: *mut u16, name: *const u16, size: usize) -> *mut u16 {
    unsafe {
        if name.is_null() || *name == 0 {
            return _wgetcwd(into, size.min(i32::MAX as usize) as i32);
        }
        let needed = GetFullPathNameW(name, 0, core::ptr::null_mut(), core::ptr::null_mut()) as usize;
        if needed == 0 {
            return failed(errno_of(GetLastError()), core::ptr::null_mut());
        }
        let into = if into.is_null() {
            let made = malloc(needed * 2) as *mut u16;
            if made.is_null() {
                return failed(ENOMEM, core::ptr::null_mut());
            }
            made
        } else if size < needed {
            return failed(ERANGE, core::ptr::null_mut());
        } else {
            into
        };
        GetFullPathNameW(name, needed as u32, into, core::ptr::null_mut());
        into
    }
}

// ---- what a name is ------------------------------------------------------

/// The drive a path starts with, nought for A; None if it names none.
unsafe fn drive_of(path: *const u16) -> Option<u32> {
    unsafe {
        let letter = *path | 0x20;
        ((b'a' as u16..=b'z' as u16).contains(&letter) && *path.add(1) == b':' as u16)
            .then(|| (letter - b'a' as u16) as u32)
    }
}

/// What `stat` says of a name, before it is laid out for whichever
/// structure was asked for.
struct Facts {
    drive: u32,
    mode: u16,
    size: u64,
    accessed: i64,
    modified: i64,
    created: i64,
}

/// Looks a name up. A pattern is not a name, and neither is a file's name
/// with a separator after it: both are ENOENT, as a name that is not
/// there is.
unsafe fn facts(name: *const u16) -> Option<Facts> {
    unsafe {
        if name.is_null() {
            return failed(EINVAL, None);
        }
        let n = wcslen(name);
        let text = core::slice::from_raw_parts(name, n);
        if text.iter().any(|&c| c == b'*' as u16 || c == b'?' as u16) {
            return failed(ENOENT, None);
        }
        // WIN32_FILE_ATTRIBUTE_DATA: the attributes, three times, and the
        // size in two halves with the high one first.
        let mut data = [0u8; 36];
        if GetFileAttributesExW(name, 0, data.as_mut_ptr()) == 0 {
            return failed(errno_of(GetLastError()), None);
        }
        let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let time = |at: usize| word(at) as u64 | (word(at + 4) as u64) << 32;
        let attributes = word(0);
        let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if !directory && text.last().is_some_and(|&c| c == b'\\' as u16 || c == b'/' as u16) {
            return failed(ENOENT, None);
        }
        // The drive is the name's own, or the current directory's.
        let mut whole = [0u16; 520];
        let got = GetFullPathNameW(name, whole.len() as u32, whole.as_mut_ptr(), core::ptr::null_mut()) as usize;
        let drive = if got > 0 && got < whole.len() { drive_of(whole.as_ptr()) } else { None };
        let drive = drive.unwrap_or_else(|| (_getdrive() - 1).max(0) as u32);
        // Everybody may read; writing goes by the read-only mark; and a
        // directory, like a program, may be "run".
        let runs = directory || {
            let dot = text.iter().rposition(|&c| c == b'.' as u16);
            dot.is_some_and(|d| {
                let mut ext = [0u8; 4];
                let tail = &text[d + 1..];
                tail.len() == 3 && {
                    for (i, &c) in tail.iter().enumerate() {
                        ext[i] = (c as u8).to_ascii_lowercase();
                    }
                    matches!(&ext[..3], b"exe" | b"cmd" | b"bat" | b"com")
                }
            })
        };
        let mut mode = if directory { S_IFDIR } else { S_IFREG } | 0o444;
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            mode |= 0o222;
        }
        if runs {
            mode |= 0o111;
        }
        let modified = seconds_of(time(20));
        // A volume that keeps no time of creation or of last use says
        // nought for them, and they are then the time of the last write.
        let or_modified = |at: usize| if time(at) == 0 { modified } else { seconds_of(time(at)) };
        Some(Facts {
            drive,
            mode,
            size: if directory { 0 } else { word(32) as u64 | (word(28) as u64) << 32 },
            accessed: or_modified(12),
            modified,
            created: or_modified(4),
        })
    }
}

/// `struct __stat64`: fifty-six bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wstat64(name: *const u16, into: *mut Stat64) -> i32 {
    unsafe {
        if into.is_null() {
            return failed(EINVAL, -1);
        }
        let Some(f) = facts(name) else { return -1 };
        core::ptr::write_bytes(into as *mut u8, 0, core::mem::size_of::<Stat64>());
        (*into).device = f.drive;
        (*into).mode = f.mode;
        (*into).links = 1;
        (*into).rdevice = f.drive;
        (*into).size = f.size as i64;
        (*into).accessed = f.accessed;
        (*into).modified = f.modified;
        (*into).created = f.created;
        0
    }
}

/// The same file, by the same name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wstati64(name: *const u16, into: *mut Stat64) -> i32 {
    unsafe { _wstat64(name, into) }
}

/// What msvcrt.dll's `_wstat` fills on sixty-four bits: the times are
/// eight bytes and the size four, in forty-eight bytes.
#[repr(C)]
pub struct StatShort {
    device: u32,
    inode: u16,
    mode: u16,
    links: i16,
    user: i16,
    group: i16,
    rdevice: u32,
    size: u32,
    accessed: i64,
    modified: i64,
    created: i64,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wstat(name: *const u16, into: *mut StatShort) -> i32 {
    unsafe {
        if into.is_null() {
            return failed(EINVAL, -1);
        }
        let Some(f) = facts(name) else { return -1 };
        core::ptr::write_bytes(into as *mut u8, 0, core::mem::size_of::<StatShort>());
        (*into).device = f.drive;
        (*into).mode = f.mode;
        (*into).links = 1;
        (*into).rdevice = f.drive;
        // A file past four gigabytes does not fit, and says so.
        if f.size > u32::MAX as u64 {
            return failed(132, -1); // EOVERFLOW
        }
        (*into).size = f.size as u32;
        (*into).accessed = f.accessed;
        (*into).modified = f.modified;
        (*into).created = f.created;
        0
    }
}

// ---- looking through a directory -----------------------------------------

/// WIN32_FIND_DATAW is 592 bytes: the attributes at 0, three times from
/// 4, the size's high half at 28 and low at 32, the name at 44.
const FIND_DATA: usize = 592;
const FIND_NAME: usize = 44;

/// What kernel32 found, as the first thirty-six bytes of `_wfinddata_t`
/// and of `_finddata_t`, which are the same: the attributes, the times of
/// creation, last use and last write in seconds, and the size.
unsafe fn found_header(data: &[u8; FIND_DATA], into: *mut u8) {
    unsafe {
        let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let time = |at: usize| word(at) as u64 | (word(at + 4) as u64) << 32;
        // A time the volume does not keep is -1, as the documentation
        // has it for FAT.
        let or_none = |at: usize| if time(at) == 0 { -1 } else { seconds_of(time(at)) };
        core::ptr::write_bytes(into, 0, 36);
        (into as *mut u32).write_unaligned(word(0));
        (into.add(8) as *mut i64).write_unaligned(or_none(4));
        (into.add(16) as *mut i64).write_unaligned(or_none(12));
        (into.add(24) as *mut i64).write_unaligned(seconds_of(time(20)));
        (into.add(32) as *mut u32).write_unaligned(word(32));
    }
}

unsafe fn found_wide(data: &[u8; FIND_DATA], into: *mut u8) {
    unsafe {
        found_header(data, into);
        core::ptr::copy_nonoverlapping(data.as_ptr().add(FIND_NAME), into.add(36), 260 * 2);
    }
}

unsafe fn found_narrow(data: &[u8; FIND_DATA], into: *mut u8) {
    unsafe {
        found_header(data, into);
        let n = WideCharToMultiByte(
            0, 0, data.as_ptr().add(FIND_NAME) as *const u16, -1, into.add(36), 260,
            core::ptr::null(), core::ptr::null_mut(),
        );
        if n <= 0 {
            *into.add(36) = 0;
        }
    }
}

/// The first name a pattern matches, and a handle to ask for the rest
/// with; -1 and ENOENT if it matches nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfindfirst(pattern: *const u16, into: *mut u8) -> isize {
    unsafe {
        if pattern.is_null() || into.is_null() {
            return failed(EINVAL, -1);
        }
        let mut data = [0u8; FIND_DATA];
        let find = FindFirstFileW(pattern, data.as_mut_ptr());
        if find as isize == -1 || find.is_null() {
            return failed(errno_of(GetLastError()), -1);
        }
        found_wide(&data, into);
        find as isize
    }
}

/// The next; -1 and ENOENT when there are no more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfindnext(find: isize, into: *mut u8) -> i32 {
    unsafe {
        if find == -1 || into.is_null() {
            return failed(EINVAL, -1);
        }
        let mut data = [0u8; FIND_DATA];
        if FindNextFileW(find as *mut c_void, data.as_mut_ptr()) == 0 {
            return failed(ENOENT, -1);
        }
        found_wide(&data, into);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _findfirst(pattern: *const u8, into: *mut u8) -> isize {
    unsafe {
        if pattern.is_null() || into.is_null() {
            return failed(EINVAL, -1);
        }
        let mut wide = [0u16; 260];
        if !widen_name(pattern, &mut wide) {
            return failed(ENOENT, -1);
        }
        let mut data = [0u8; FIND_DATA];
        let find = FindFirstFileW(wide.as_ptr(), data.as_mut_ptr());
        if find as isize == -1 || find.is_null() {
            return failed(errno_of(GetLastError()), -1);
        }
        found_narrow(&data, into);
        find as isize
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _findnext(find: isize, into: *mut u8) -> i32 {
    unsafe {
        if find == -1 || into.is_null() {
            return failed(EINVAL, -1);
        }
        let mut data = [0u8; FIND_DATA];
        if FindNextFileW(find as *mut c_void, data.as_mut_ptr()) == 0 {
            return failed(ENOENT, -1);
        }
        found_narrow(&data, into);
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _findclose(find: isize) -> i32 {
    unsafe {
        if find == -1 || FindClose(find as *mut c_void) == 0 {
            return failed(EINVAL, -1);
        }
        0
    }
}

// ---- times, and the environment ------------------------------------------

/// Sets a file's times of last use and last write, to the two given or
/// to now.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wutime64(name: *const u16, times: *const i64) -> i32 {
    unsafe {
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let file = CreateFileW(
            name, FILE_WRITE_ATTRIBUTES, 7, core::ptr::null_mut(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS,
            core::ptr::null_mut(),
        );
        if file as isize == -1 || file.is_null() {
            return refused();
        }
        let as_filetime = |seconds: i64| ((seconds + 11_644_473_600) as u64).wrapping_mul(10_000_000);
        let (accessed, written) = if times.is_null() {
            let mut now = 0u64;
            GetSystemTimeAsFileTime(&mut now);
            (now, now)
        } else {
            (as_filetime(*times), as_filetime(*times.add(1)))
        };
        let done = SetFileTime(file, core::ptr::null(), &accessed, &written) != 0;
        let why = GetLastError();
        CloseHandle(file);
        if done { 0 } else { failed(errno_of(why), -1) }
    }
}

/// A variable's value, wide, from the wide copy of the environment this
/// library keeps beside the narrow one; null if there is none of that
/// name. Names are the same whatever their case.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wgetenv(name: *const u16) -> *mut u16 {
    unsafe {
        if name.is_null() {
            return failed(EINVAL, core::ptr::null_mut());
        }
        let all = _wenviron;
        if all.is_null() {
            return core::ptr::null_mut();
        }
        let n = wcslen(name);
        let mut i = 0;
        while !(*all.add(i)).is_null() {
            let entry = *all.add(i);
            if _wcsnicmp(entry, name, n) == 0 && *entry.add(n) == b'=' as u16 {
                return entry.add(n + 1);
            }
            i += 1;
        }
        core::ptr::null_mut()
    }
}
