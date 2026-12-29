//! What IL2CPP's runtime (GameAssembly.dll) looks up from user32 by name
//! at run time, 2026-12-23: strings from a module's string table. Thread
//! messages and the alertable message wait are in queue.rs, hooks in
//! hooks.rs.

use crate::{fail, Handle, ERROR_INVALID_PARAMETER};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FindResourceA(module: Handle, name: *const u8, kind: *const u8) -> Handle;
    fn LoadResource(module: Handle, resource: Handle) -> Handle;
    fn SizeofResource(module: Handle, resource: Handle) -> u32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, wide: *const u16, wide_len: i32, narrow: *mut u8, narrow_len: i32,
        default: *const u8, used: *mut i32,
    ) -> i32;
}

const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const RT_STRING: usize = 6;

/// The string with this id, from the module's string table: a block of
/// sixteen counted strings per resource, block `id / 16 + 1`. Returns
/// the characters and how many, not terminated.
unsafe fn find_string(module: Handle, id: u32) -> Option<(*const u16, usize)> {
    unsafe {
        let block = (id >> 4) as usize + 1;
        let found = FindResourceA(module, block as *const u8, RT_STRING as *const u8);
        if found.is_null() {
            return None;
        }
        let data = LoadResource(module, found) as *const u16;
        let size = SizeofResource(module, found) as usize / 2;
        if data.is_null() {
            return None;
        }
        let mut at = 0usize;
        for _ in 0..(id & 15) {
            if at >= size {
                return None;
            }
            at += 1 + data.add(at).read_unaligned() as usize;
        }
        if at >= size {
            return None;
        }
        let len = data.add(at).read_unaligned() as usize;
        if len == 0 || at + 1 + len > size {
            return None;
        }
        Some((data.add(at + 1), len))
    }
}

/// `LoadStringW`. With no room (`room` 0) it hands back a pointer to the
/// string where it lies, read-only, and its length - Windows' documented
/// shortcut. Otherwise as much as fits, terminated, and the count copied.
/// A string that is not there is 0 with ERROR_RESOURCE_NAME_NOT_FOUND.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadStringW(module: Handle, id: u32, into: *mut u16, room: i32) -> i32 {
    if into.is_null() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some((text, len)) = (unsafe { find_string(module, id) }) else {
        if room > 0 {
            unsafe { into.write_unaligned(0) };
        }
        fail(ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    };
    unsafe {
        if room == 0 {
            (into as *mut *const u16).write_unaligned(text);
            return len as i32;
        }
        let n = len.min(room as usize - 1);
        for i in 0..n {
            into.add(i).write_unaligned(text.add(i).read_unaligned());
        }
        into.add(n).write_unaligned(0);
        n as i32
    }
}

/// `LoadStringA`: the same string in the ANSI code page.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadStringA(module: Handle, id: u32, into: *mut u8, room: i32) -> i32 {
    if into.is_null() || room <= 0 {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some((text, len)) = (unsafe { find_string(module, id) }) else {
        unsafe { into.write(0) };
        fail(ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    };
    unsafe {
        let n = WideCharToMultiByte(0, 0, text, len as i32, into, room - 1, core::ptr::null(), core::ptr::null_mut());
        let n = n.max(0) as usize;
        into.add(n).write(0);
        n as i32
    }
}
