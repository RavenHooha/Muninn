//! What IL2CPP's runtime (GameAssembly.dll) looks up from user32 by name
//! at run time, 2026-12-23: strings from a module's string table, thread
//! messages, hooks, and the alertable message wait.

use core::ffi::c_void;

use crate::{fail, Handle, Msg, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FindResourceA(module: Handle, name: *const u8, kind: *const u8) -> Handle;
    fn LoadResource(module: Handle, resource: Handle) -> Handle;
    fn SizeofResource(module: Handle, resource: Handle) -> u32;
    fn GetCurrentThreadId() -> u32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn WaitForMultipleObjectsEx(count: u32, handles: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn GetTickCount() -> u32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, wide: *const u16, wide_len: i32, narrow: *mut u8, narrow_len: i32,
        default: *const u8, used: *mut i32,
    ) -> i32;
}

const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const ERROR_INVALID_THREAD_ID: u32 = 1444;
const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;
const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const RT_STRING: usize = 6;
const STILL_ACTIVE: u32 = 259;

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

/// `PostThreadMessageW`. This library keeps one message queue for the
/// process rather than one per thread, so a message for the calling
/// thread goes on it and is real; a message for another thread would be
/// read by whichever thread pumps next, which is not what the call
/// promises, and is refused with ERROR_NOT_SUPPORTED rather than
/// delivered to the wrong reader. A thread that does not exist is
/// ERROR_INVALID_THREAD_ID, as on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32 {
    unsafe {
        if thread == GetCurrentThreadId() {
            if crate::post(core::ptr::null_mut(), message, wparam, lparam) {
                return 1;
            }
            fail(ERROR_NOT_ENOUGH_QUOTA);
            return 0;
        }
        let h = OpenThread(0x0040, 0, thread);
        let mut code = 0u32;
        let alive = thread != 0 && !h.is_null() && GetExitCodeThread(h, &mut code) != 0 && code == STILL_ACTIVE;
        // A handle is a place in kernel32's table now, not the thread's
        // number, and one opened only to ask is closed again.
        if !h.is_null() {
            CloseHandle(h);
        }
        if !alive {
            fail(ERROR_INVALID_THREAD_ID);
            return 0;
        }
    }
    fail(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn PostThreadMessageA(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32 {
    unsafe { PostThreadMessageW(thread, message, wparam, lparam) }
}

/// `SetWindowsHookExW`. No hook of any kind is installed: the low-level
/// keyboard and mouse hooks would have to see input before the program's
/// queue does, which this library's input path does not offer, and the
/// rest reach into other threads and processes. NULL with
/// ERROR_NOT_SUPPORTED - a program that installs one to swallow the
/// Windows key carries on without it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowsHookExW(_kind: i32, _proc: *const c_void, _module: Handle, _thread: u32) -> Handle {
    fail(ERROR_NOT_SUPPORTED);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowsHookExA(kind: i32, proc: *const c_void, module: Handle, thread: u32) -> Handle {
    SetWindowsHookExW(kind, proc, module, thread)
}

/// Only ever given a handle `SetWindowsHookEx` did not make.
#[unsafe(no_mangle)]
pub extern "win64" fn UnhookWindowsHookEx(_hook: Handle) -> i32 {
    fail(ERROR_INVALID_HOOK_HANDLE);
    0
}

/// There is no next hook: zero, which is what the end of a chain gives.
#[unsafe(no_mangle)]
pub extern "win64" fn CallNextHookEx(_hook: Handle, _code: i32, _wparam: usize, _lparam: isize) -> isize {
    0
}

/// `MsgWaitForMultipleObjectsEx`: waits for one of the handles (or all,
/// with MWMO_WAITALL), a message, or - with MWMO_ALERTABLE - an APC,
/// which is run and answered with WAIT_IO_COMPLETION. A message found is
/// kept for the `PeekMessage` that follows. The wake mask is not
/// filtered on: any message wakes it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MsgWaitForMultipleObjectsEx(
    count: u32, handles: *const Handle, ms: u32, _mask: u32, flags: u32,
) -> u32 {
    const MWMO_WAITALL: u32 = 1;
    const MWMO_ALERTABLE: u32 = 2;
    const WAIT_TIMEOUT: u32 = 0x102;
    const WAIT_IO_COMPLETION: u32 = 0xC0;
    if count > 63 || (count > 0 && handles.is_null()) {
        fail(ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let all = (flags & MWMO_WAITALL != 0) as i32;
    let alertable = (flags & MWMO_ALERTABLE != 0) as i32;
    let began = unsafe { GetTickCount() };
    loop {
        if count > 0 {
            let r = unsafe { WaitForMultipleObjectsEx(count, handles, all, 0, alertable) };
            if r < count || r == WAIT_IO_COMPLETION || r == u32::MAX || (0x80..0x80 + count).contains(&r) {
                return r;
            }
        }
        let mut msg = Msg {
            window: core::ptr::null_mut(), message: 0, wparam: 0, lparam: 0,
            time: 0, x: 0, y: 0, private: 0,
        };
        if unsafe { crate::next_message(&mut msg) } {
            unsafe { crate::keep_for_peek(msg) };
            return count;
        }
        if ms != u32::MAX && unsafe { GetTickCount() }.wrapping_sub(began) >= ms {
            return WAIT_TIMEOUT;
        }
        if unsafe { SleepEx(1, alertable) } == WAIT_IO_COMPLETION {
            return WAIT_IO_COMPLETION;
        }
    }
}
