//! What VLC media player's libraries (libvlc, libvlccore and the plugins a
//! playback loads) import from kernel32 that was not here, read off their
//! import tables on 2026-12-31. The timer queue, which is the largest of
//! them, is with the thread pool's timers it stands on (threadpool.rs).
//!
//! What each answers is what this machine's Windows answered when it was
//! asked the same, and `apitest` holds those answers.
//!
//! - `EnumResourceLanguagesW` and `A`: the languages a resource is there
//!   in, from the module's own resource tree.
//! - `EnumSystemLocalesA`: the one locale this system has, as
//!   `EnumSystemLocalesW` gives it.
//! - `GetProcessWorkingSetSize`: the limits Windows gives a process that
//!   has asked for none, fifty pages and 345. Nothing here trims a
//!   process to a working set, so they are a description and not a rule.
//! - `GetSystemTimeAdjustment`: the clock is not being steered, and a
//!   tick is the 15.625 milliseconds Windows says.
//! - `IsDBCSLeadByte`: no code page here has lead bytes.
//! - `SetConsoleTitleW`: the console has a title to set.
//! - `SearchPathW` and `A`: a file looked for by name, in a list of
//!   directories or in the places Windows looks.

use super::*;
use wanted_by_chromium::{level, named, under, DEEPER};

const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const ERROR_RESOURCE_ENUM_USER_STOP: u32 = 15106;

fn no(code: u32) -> i32 {
    set_error(code);
    0
}

// ---- resources ---------------------------------------------------------------

/// The languages of one resource, each handed to `each` until it says
/// stop. What the callback is told of the type and the name is up to the
/// caller: the wide function passes its own arguments on, and so does
/// the narrow one.
unsafe fn languages(
    module: Handle, kind: *const u16, name: *const u16, mut each: impl FnMut(u16) -> bool,
) -> i32 {
    unsafe {
        let Some((root, _)) = wanted_by_putty::resource_root(wanted_by_putty::module_base(module)) else {
            return no(ERROR_RESOURCE_TYPE_NOT_FOUND);
        };
        let Some(names) = under(root, root, &named(kind)) else { return no(ERROR_RESOURCE_TYPE_NOT_FOUND) };
        let Some(found) = under(root, names, &named(name)) else { return no(ERROR_RESOURCE_NAME_NOT_FOUND) };
        for (language, to) in level(root, found) {
            if to & DEEPER == 0 && !each(language as u16) {
                return no(ERROR_RESOURCE_ENUM_USER_STOP);
            }
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumResourceLanguagesW(
    module: Handle, kind: *const u16, name: *const u16,
    each: unsafe extern "win64" fn(Handle, *const u16, *const u16, u16, isize) -> i32, param: isize,
) -> i32 {
    unsafe { languages(module, kind, name, |language| each(module, kind, name, language, param) != 0) }
}

/// A resource's type or name given narrow: a number stays the number it
/// is, and text is widened.
unsafe fn widened_name(p: *const u8) -> Option<env::Run<u16>> {
    if p as usize <= 0xFFFF { None } else { unsafe { env::widened(p) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumResourceLanguagesA(
    module: Handle, kind: *const u8, name: *const u8,
    each: unsafe extern "win64" fn(Handle, *const u8, *const u8, u16, isize) -> i32, param: isize,
) -> i32 {
    unsafe {
        let (wide_kind, wide_name) = (widened_name(kind), widened_name(name));
        let as_wide = |given: *const u8, wide: &Option<env::Run<u16>>| match wide {
            Some(run) => run.all().as_ptr(),
            None => given as *const u16,
        };
        languages(module, as_wide(kind, &wide_kind), as_wide(name, &wide_name), |language| {
            each(module, kind, name, language, param) != 0
        })
    }
}

// ---- locales -----------------------------------------------------------------

/// Calls back with each locale's number as eight hexadecimal digits. The
/// callback saying stop is no failure.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumSystemLocalesA(callback: usize, _flags: u32) -> i32 {
    if callback == 0 {
        return no(ERROR_INVALID_PARAMETER);
    }
    let each: unsafe extern "win64" fn(*const u8) -> i32 = unsafe { core::mem::transmute(callback) };
    unsafe { each(c"00000409".as_ptr() as *const u8) };
    1
}

/// Whether a byte begins a two-byte character in the system's code page.
/// None does: the pages here are single-byte, as `IsDBCSLeadByteEx` says.
#[unsafe(no_mangle)]
pub extern "win64" fn IsDBCSLeadByte(_byte: u8) -> i32 {
    0
}

// ---- the process and the clock ---------------------------------------------------

/// The least and the most memory a process is meant to keep in use:
/// Windows' own defaults, 50 pages and 345.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessWorkingSetSize(process: Handle, least: *mut usize, most: *mut usize) -> i32 {
    if !tasks::is_this_process(process) {
        if let Err(code) = tasks::process(process) {
            return no(code);
        }
    }
    unsafe {
        if !least.is_null() {
            *least = 50 * 4096;
        }
        if !most.is_null() {
            *most = 345 * 4096;
        }
    }
    1
}

/// Whether the clock is being steered, by how much each tick, and how
/// long a tick is, in hundreds of nanoseconds. It is not steered here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemTimeAdjustment(adjustment: *mut u32, increment: *mut u32, disabled: *mut i32) -> i32 {
    if adjustment.is_null() || increment.is_null() || disabled.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        *adjustment = 156_250;
        *increment = 156_250;
        *disabled = 1;
    }
    1
}

// ---- the console -----------------------------------------------------------------

/// The console's title, wide. A console here is the screen's text and
/// has no title bar to show one on; it is accepted as `SetConsoleTitleA`
/// accepts it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetConsoleTitleW(_title: *const u16) -> i32 {
    1
}

// ---- looking for a file by name ----------------------------------------------------
//
// What these answer is what this machine's Windows answered: a name with
// no dot in it is given the extension, and one with a dot - even a last
// one with nothing after it - is not; a full path is looked at as it is,
// whatever list it came with; any other name, a directory in it or not,
// is tried under each directory of the list in turn; no name at all is
// ERROR_INVALID_PARAMETER and a name found nowhere ERROR_FILE_NOT_FOUND.

const ERROR_FILE_NOT_FOUND: u32 = 2;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const SEMICOLON: u16 = b';' as u16;
const BACKSLASH: u16 = b'\\' as u16;

/// A NUL-terminated wide string, without the NUL.
unsafe fn wide<'a>(at: *const u16) -> &'a [u16] {
    unsafe {
        let mut n = 0;
        while at.add(n).read_unaligned() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(at, n)
    }
}

/// A name under a directory as a whole path, if there is a file of it.
fn file_under(directory: &[u16], name: &[u16], extension: &[u16]) -> Option<(files::Scratch<u16>, usize)> {
    let mut joined = files::Scratch::<u16>::new(directory.len() + name.len() + extension.len() + 2)?;
    let j = joined.get_mut();
    let mut n = 0;
    let mut put = |part: &[u16], n: &mut usize| {
        j[*n..*n + part.len()].copy_from_slice(part);
        *n += part.len();
    };
    put(directory, &mut n);
    if !directory.is_empty() && directory.last() != Some(&BACKSLASH) && directory.last() != Some(&(b'/' as u16)) {
        put(&[BACKSLASH], &mut n);
    }
    put(name, &mut n);
    put(extension, &mut n);
    put(&[0], &mut n);
    let attributes = files::GetFileAttributesW(joined.get().as_ptr());
    if attributes == u32::MAX || attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return None;
    }
    files::full_path(&joined.get()[..n - 1]).ok()
}

/// The directories a file is looked for in when the caller names none, in
/// Windows' order: where the program is, the current directory, the
/// system directory, the Windows directory, and then those of PATH. Each
/// is handed to `try_one` until it says it has found the file.
fn default_directories<T>(mut try_one: impl FnMut(&[u16]) -> Option<T>) -> Option<T> {
    let mut buffer = [0u16; 520];
    let room = buffer.len() as u32;
    // The program's own file, less its name.
    let n = unsafe { files::GetModuleFileNameW(core::ptr::null_mut(), buffer.as_mut_ptr(), room) } as usize;
    if n > 0 && n < buffer.len() {
        let cut = buffer[..n].iter().rposition(|&c| c == BACKSLASH).unwrap_or(0);
        if let Some(found) = try_one(&buffer[..cut]) {
            return Some(found);
        }
    }
    let got: [unsafe fn(&mut [u16; 520], u32) -> u32; 3] = [
        |b, room| unsafe { process::GetCurrentDirectoryW(room, b.as_mut_ptr()) },
        |b, room| unsafe { wanted_by_chromium::GetSystemDirectoryW(b.as_mut_ptr(), room) },
        |b, room| unsafe { wanted_by_unity::GetWindowsDirectoryW(b.as_mut_ptr(), room) },
    ];
    for get in got {
        let n = unsafe { get(&mut buffer, room) } as usize;
        if n > 0 && n < buffer.len() {
            if let Some(found) = try_one(&buffer[..n]) {
                return Some(found);
            }
        }
    }
    // PATH, however long it is.
    let name: [u16; 5] = [b'P' as u16, b'A' as u16, b'T' as u16, b'H' as u16, 0];
    let needed = unsafe { env::GetEnvironmentVariableW(name.as_ptr(), core::ptr::null_mut(), 0) } as usize;
    if needed == 0 {
        return None;
    }
    let mut list = files::Scratch::<u16>::new(needed + 1)?;
    let n = unsafe { env::GetEnvironmentVariableW(name.as_ptr(), list.get_mut().as_mut_ptr(), needed as u32 + 1) } as usize;
    list.get()[..n.min(needed)].split(|&c| c == SEMICOLON).filter(|d| !d.is_empty()).find_map(|d| try_one(d))
}

/// Where a file of that name is: its whole path, and how long that is.
fn search(path: *const u16, name: *const u16, extension: *const u16) -> Result<(files::Scratch<u16>, usize), u32> {
    if name.is_null() || unsafe { name.read_unaligned() } == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = unsafe { wide(name) };
    // The extension is for a name that has no dot at all.
    let extension = if extension.is_null() || name.contains(&(b'.' as u16)) { &[][..] } else { unsafe { wide(extension) } };
    // A name that says where it is from the top is not searched for.
    let rooted = name.first() == Some(&BACKSLASH) || name.first() == Some(&(b'/' as u16)) || name.get(1) == Some(&(b':' as u16));
    let found = if rooted {
        file_under(&[], name, extension)
    } else if path.is_null() {
        default_directories(|directory| file_under(directory, name, extension))
    } else {
        unsafe { wide(path) }.split(|&c| c == SEMICOLON).filter(|d| !d.is_empty()).find_map(|d| file_under(d, name, extension))
    };
    found.ok_or(ERROR_FILE_NOT_FOUND)
}

/// Looks for a file by name in a list of directories separated by
/// semicolons, or with no list in the places Windows looks. The answer is
/// the whole path and its length; if there is not room for it, the room
/// it needs, its end included, and an empty string.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SearchPathW(
    path: *const u16, name: *const u16, extension: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16,
) -> u32 {
    let (full, n) = match search(path, name, extension) {
        Ok(found) => found,
        Err(code) => return no(code) as u32,
    };
    let units = &full.get()[..n];
    let got = files::answer(units, into, room);
    unsafe {
        if got as usize == n {
            if !file_part.is_null() {
                *file_part = units.iter().rposition(|&c| c == BACKSLASH).map_or(into, |at| into.add(at + 1));
            }
        } else if room > 0 && !into.is_null() {
            *into = 0;
        }
    }
    got
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SearchPathA(
    path: *const u8, name: *const u8, extension: *const u8, room: u32, into: *mut u8, file_part: *mut *mut u8,
) -> u32 {
    unsafe {
        if name.is_null() || *name == 0 {
            return no(ERROR_INVALID_PARAMETER) as u32;
        }
        // Each of the three widened, a missing one staying missing.
        let widened = |s: *const u8| if s.is_null() { Ok(None) } else { files::widen_ansi(s).map(Some) };
        let (path, name, extension) = match (widened(path), widened(name), widened(extension)) {
            (Ok(p), Ok(n), Ok(e)) => (p, n, e),
            (Err(code), ..) | (_, Err(code), _) | (.., Err(code)) => return no(code) as u32,
        };
        let at = |s: &Option<(files::Scratch<u16>, usize)>| s.as_ref().map_or(core::ptr::null(), |(w, _)| w.get().as_ptr());
        let (full, n) = match search(at(&path), at(&name), at(&extension)) {
            Ok(found) => found,
            Err(code) => return no(code) as u32,
        };
        let units = &full.get()[..n];
        let got = files::answer_ansi(units, into, room);
        if (got as usize) < room as usize && got != 0 {
            if !file_part.is_null() {
                let bytes = core::slice::from_raw_parts(into, got as usize);
                *file_part = bytes.iter().rposition(|&c| c == b'\\').map_or(into, |at| into.add(at + 1));
            }
        } else if room > 0 && !into.is_null() {
            *into = 0;
        }
        got
    }
}
