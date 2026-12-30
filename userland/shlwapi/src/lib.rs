//! `shlwapi.dll`: the shell's light helpers - the ones programs here ask
//! for: Unity's `PathCanonicalizeW` and `SHDeleteKeyW`, and Chromium's
//! path calls (`path.rs`), `SHCreateMemStream` and `QISearch`. All are
//! small and all are real. The last two are imported by number (see
//! build.rs).
//!
//! `PathCanonicalizeW` removes `.` and `..` segments from a path, as
//! Microsoft documents it: a `.` goes, a `..` takes the segment before it
//! with it, and nothing climbs above the root (`C:\`, a leading `\`, or
//! the `\\` of a UNC path). A trailing backslash is kept; an empty path
//! becomes `\`. The output buffer is MAX_PATH characters by contract, and
//! a result that would not fit is FALSE with ERROR_FILENAME_EXCED_RANGE
//! rather than a truncated path - a cut path names a different file.
//!
//! `SHDeleteKeyW` deletes a registry key and everything under it, which
//! `RegDeleteKey` will not do for a key with subkeys. It walks the tree
//! through advapi32's own calls (open, enumerate, delete, close), so it
//! works on any key advapi32 can name - a root or one opened earlier -
//! and the tree it changes is the one every other registry call sees.
//! Errors are advapi32's, passed through: ERROR_FILE_NOT_FOUND for a key
//! that is not there, ERROR_INVALID_HANDLE for a handle it does not know.
//! An empty subkey under a predefined root would delete the root itself,
//! which Windows refuses; so does this, with ERROR_ACCESS_DENIED.
//!
//! Registry names here are narrow, as advapi32 keeps them; a name with a
//! character above U+00FF cannot be in the tree, so it is
//! ERROR_FILE_NOT_FOUND, which is the same answer advapi32 gives.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/com.rs"]
mod com;
mod path;
#[path = "../../common/stream.rs"]
mod stream;

use com::*;

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExA(key: usize, subkey: *const u8, options: u32, access: u32, out: *mut usize) -> i32;
    fn RegEnumKeyExA(
        key: usize, index: u32, name: *mut u8, name_length: *mut u32,
        reserved: *mut u32, class: *mut u8, class_length: *mut u32, written: *mut c_void,
    ) -> i32;
    fn RegDeleteKeyA(key: usize, subkey: *const u8) -> i32;
    fn RegCloseKey(key: usize) -> i32;
}

const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_NO_MORE_ITEMS: i32 = 259;

const MAX_PATH: usize = 260;

/// The compiler emits a call to this to zero the name buffers, and there
/// is no C runtime here to provide one. Volatile so it is not recognised
/// and turned back into a call to itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(value as u8) };
    }
    dst
}

/// As `memset`, for copies.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(src.add(i).read_volatile()) };
    }
    dst
}

/// And for copies onto themselves.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    if (dst as usize) <= src as usize {
        return unsafe { memcpy(dst, src, n) };
    }
    for i in (0..n).rev() {
        unsafe { dst.add(i).write_volatile(src.add(i).read_volatile()) };
    }
    dst
}

const KEY_ALL_ACCESS: u32 = 0xF003F;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

// ---- PathCanonicalizeW ----------------------------------------------

const BACKSLASH: u16 = b'\\' as u16;
const DOT: u16 = b'.' as u16;

/// FALSE with ERROR_FILENAME_EXCED_RANGE and an empty output: a path
/// cut short names a different file.
fn too_long(out: *mut u16) -> i32 {
    unsafe {
        SetLastError(ERROR_FILENAME_EXCED_RANGE);
        out.write_unaligned(0);
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PathCanonicalizeW(out: *mut u16, path: *const u16) -> i32 {
    if out.is_null() || path.is_null() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    // The source, read once into a buffer of its own: `out` and `path`
    // may be the same buffer. Volatile here and below so the compiler
    // keeps these loops rather than turning them into `memcpy`, which
    // nothing here provides.
    // Uninitialised rather than zeroed: zeroing compiles to a call to
    // `memset`. Only what was written is read.
    let mut buffer = core::mem::MaybeUninit::<[u16; MAX_PATH]>::uninit();
    let source = buffer.as_mut_ptr() as *mut u16;
    let mut n = 0;
    loop {
        let c = unsafe { path.add(n).read_unaligned() };
        if c == 0 {
            break;
        }
        if n + 1 >= MAX_PATH {
            return too_long(out);
        }
        unsafe { source.add(n).write_volatile(c) };
        n += 1;
    }
    let source = unsafe { core::slice::from_raw_parts(source as *const u16, n) };

    if source.is_empty() {
        unsafe {
            out.write_unaligned(BACKSLASH);
            out.add(1).write_unaligned(0);
        }
        return 1;
    }

    // The root, which `..` never climbs past: "C:\", "C:", the "\\" of a
    // UNC path, or a single leading backslash.
    let root = if source.len() >= 2 && source[1] == b':' as u16 {
        if source.len() >= 3 && source[2] == BACKSLASH { 3 } else { 2 }
    } else if source.len() >= 2 && source[0] == BACKSLASH && source[1] == BACKSLASH {
        2
    } else if source[0] == BACKSLASH {
        1
    } else {
        0
    };

    // The segments kept, as (start, end) in `source`.
    let mut kept_buffer = core::mem::MaybeUninit::<[(usize, usize); MAX_PATH / 2]>::uninit();
    let kept = kept_buffer.as_mut_ptr() as *mut (usize, usize);
    let mut count = 0usize;
    let mut at = root;
    while at < source.len() {
        let mut end = at;
        while end < source.len() && source[end] != BACKSLASH {
            end += 1;
        }
        let segment = &source[at..end];
        if segment == [DOT, DOT] {
            count = count.saturating_sub(1);
        } else if !segment.is_empty() && segment != [DOT] {
            unsafe { kept.add(count).write((at, end)) };
            count += 1;
        }
        at = end + 1;
    }
    let trailing = source[source.len() - 1] == BACKSLASH && count > 0;

    let mut len = 0usize;
    let mut put = |c: u16| -> bool {
        if len + 1 >= MAX_PATH {
            return false;
        }
        unsafe { out.add(len).write_volatile(c) };
        len += 1;
        true
    };
    let mut fits = true;
    for &c in &source[..root] {
        fits &= put(c);
    }
    let kept = unsafe { core::slice::from_raw_parts(kept as *const (usize, usize), count) };
    for (i, &(start, end)) in kept.iter().enumerate() {
        if i > 0 {
            fits &= put(BACKSLASH);
        }
        for &c in &source[start..end] {
            fits &= put(c);
        }
    }
    if trailing {
        fits &= put(BACKSLASH);
    }
    if !fits {
        return too_long(out);
    }
    unsafe { out.add(len).write_unaligned(0) };
    1
}

// ---- SHDeleteKeyW ---------------------------------------------------

/// A UTF-16 name narrowed into `into`, NUL-terminated. None if it does
/// not fit or has a character no registry name here can have.
fn narrowed(wide: *const u16, into: &mut [u8; 512]) -> Option<usize> {
    let mut n = 0;
    if wide.is_null() {
        into[0] = 0;
        return Some(0);
    }
    loop {
        let c = unsafe { wide.add(n).read_unaligned() };
        if c == 0 {
            break;
        }
        if c > 0xFF || n + 1 >= into.len() {
            return None;
        }
        into[n] = c as u8;
        n += 1;
    }
    into[n] = 0;
    Some(n)
}

fn is_predefined(key: usize) -> bool {
    (0x8000_0000..=0x8000_0006).contains(&(key as u32)) && key >> 32 == 0
}

/// Deletes `subkey` under `key` and everything beneath it.
fn delete_tree(key: usize, subkey: *const u8) -> i32 {
    let mut opened = 0usize;
    let status = unsafe { RegOpenKeyExA(key, subkey, 0, KEY_ALL_ACCESS, &mut opened) };
    if status != ERROR_SUCCESS {
        return status;
    }
    // Always index 0: each child deleted moves the next one there.
    loop {
        let mut name = [0u8; 256];
        let mut length = (name.len() - 1) as u32;
        let found = unsafe {
            RegEnumKeyExA(opened, 0, name.as_mut_ptr(), &mut length,
                          core::ptr::null_mut(), core::ptr::null_mut(),
                          core::ptr::null_mut(), core::ptr::null_mut())
        };
        if found == ERROR_NO_MORE_ITEMS {
            break;
        }
        if found != ERROR_SUCCESS {
            unsafe { RegCloseKey(opened) };
            return found;
        }
        let child = delete_tree(opened, name.as_ptr());
        if child != ERROR_SUCCESS {
            unsafe { RegCloseKey(opened) };
            return child;
        }
    }
    unsafe { RegCloseKey(opened) };
    match unsafe { RegDeleteKeyA(key, subkey) } {
        // A key that existed only as the parent of others has no entry
        // of its own to delete; with its children gone, it is gone. It
        // was there - the open above found it.
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
        other => other,
    }
}

/// Whether the system is of a kind, by the number shlwapi.h gives the
/// kind. What Muninn says it is everywhere else: a Windows 11
/// Professional workstation, in no domain, with one user and nothing
/// that serves other machines.
///
/// The answers are Windows 11's, asked for each number to 63 on a
/// workstation in no domain, but for three. That machine was a Home
/// edition and this says it is not (19). It can switch between users
/// without logging one off and be reached as a remote desktop (26, 25),
/// and here there is one user and one session. Five numbers the header
/// has no name for are Windows 11's answers as they were given.
#[unsafe(no_mangle)]
pub extern "system" fn IsOS(kind: u32) -> i32 {
    const NT: u32 = 1;
    const NT4_OR_GREATER: u32 = 3;
    const WIN2000_OR_GREATER: u32 = 7;
    const XP_OR_GREATER: u32 = 18;
    const PROFESSIONAL: u32 = 20;
    const UNNAMED: [u32; 5] = [4, 37, 40, 41, 43];
    (matches!(kind, NT | NT4_OR_GREATER | WIN2000_OR_GREATER | XP_OR_GREATER | PROFESSIONAL) || UNNAMED.contains(&kind)) as i32
}

#[unsafe(no_mangle)]
pub extern "system" fn SHDeleteKeyW(key: usize, subkey: *const u16) -> i32 {
    let mut narrow = [0u8; 512];
    let Some(n) = narrowed(subkey, &mut narrow) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if n == 0 && is_predefined(key) {
        return ERROR_ACCESS_DENIED;
    }
    delete_tree(key, narrow.as_ptr())
}

// ---- objects ------------------------------------------------------------

/// `#12`: a stream on a copy of the caller's bytes. No bytes, or no
/// pointer to them, is an empty one.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SHCreateMemStream(bytes: *const u8, count: u32) -> *mut c_void {
    unsafe {
        let made = stream::on(stream::Manner::Memory, core::ptr::null_mut(), 0, true);
        if made.is_null() || bytes.is_null() || count == 0 {
            return made;
        }
        if stream::fill(made, bytes, count) {
            return made;
        }
        release(made);
        core::ptr::null_mut()
    }
}

/// One interface an object has, and where in the object its table is.
#[repr(C)]
pub struct Interface {
    iid: *const Guid,
    offset: u32,
}

/// `#219`: an object's `QueryInterface`, from a table of what it has. The
/// first is also its `IUnknown`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn QISearch(
    this: *mut c_void, table: *const Interface, iid: *const Guid, out: *mut *mut c_void,
) -> i32 {
    unsafe {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(core::ptr::null_mut());
        if table.is_null() || iid.is_null() {
            return E_NOINTERFACE;
        }
        let wanted = iid.read_unaligned();
        let mut at = table;
        while !(*at).iid.is_null() {
            if (*at).iid.read_unaligned() == wanted || at == table && wanted == IID_IUNKNOWN {
                let interface = (this as *mut u8).wrapping_add((*at).offset as usize) as *mut c_void;
                add_ref(interface);
                out.write_unaligned(interface);
                return S_OK;
            }
            at = at.add(1);
        }
        E_NOINTERFACE
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
