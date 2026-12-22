//! What DXVK's d3d11.dll and dxgi.dll ask kernel32 for beyond the locks
//! (those are in sync.rs), plus the handful of setupapi, version and
//! ntdll names they import, which resolve here by name because no
//! library of those names exists on this system.
//!
//! Two kinds of answer. Where DXVK depends on the result - a module
//! handle, the clock, the affinity it sizes its worker pool from - the
//! answer is the true one. Where it asks about something this system
//! does not have - thread contexts, device enumeration, a version
//! resource - the answer is the failure Windows gives when the thing is
//! absent, and each says who calls it and why failing is fine.

use super::*;

const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_FILE_EXISTS: u32 = 80;

/// UTF-16 to bytes, NUL-terminated, anything past Latin-1 as '?'. Every
/// name this system stores is ASCII. Returns None if it does not fit.
unsafe fn narrowed(src: *const u16, into: &mut [u8]) -> Option<usize> {
    if src.is_null() {
        return None;
    }
    let mut n = 0;
    loop {
        let c = unsafe { src.add(n).read_unaligned() };
        if c == 0 {
            break;
        }
        if n + 1 >= into.len() {
            return None;
        }
        into[n] = if c < 0x100 { c as u8 } else { b'?' };
        n += 1;
    }
    into[n] = 0;
    Some(n)
}

// ---- modules ---------------------------------------------------------

/// GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: `name` is an address inside
/// the module wanted, not its name.
const FROM_ADDRESS: u32 = 4;

/// DXVK asks this for libraries it might cooperate with if they were
/// loaded - "libxess" among them - and for the module containing one of
/// its own functions, to find its own path. The first must say FALSE
/// for anything not loaded; the second is what the kernel's module
/// lookup is for. The reference count the real one takes is not kept,
/// because nothing here unloads a library.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleHandleExA(
    flags: u32,
    name: *const u8,
    out: *mut Handle,
) -> i32 {
    let h = if flags & FROM_ADDRESS != 0 {
        let base = unsafe { call(SYS_MODULE, name as u64, 0, 0) };
        if base == 0 {
            set_error(ERROR_MOD_NOT_FOUND);
        }
        base as Handle
    } else {
        unsafe { GetModuleHandleA(name) }
    };
    if !out.is_null() {
        unsafe { *out = h };
    }
    (!h.is_null()) as i32
}

// ---- time and threads ------------------------------------------------

/// Milliseconds since boot, without the 49-day wrap of `GetTickCount`.
#[unsafe(no_mangle)]
pub extern "win64" fn GetTickCount64() -> u64 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) }) / (clock_hz() / 1000).max(1)
}

/// THREAD_PRIORITY_NORMAL, which is every thread's: the scheduler here
/// has no priorities to report.
#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadPriority(_thread: Handle) -> i32 {
    0
}

/// Accepted and not acted on. DXVK lowers its background compiler
/// threads' priority so they do not compete with the render thread;
/// with no priorities in the scheduler they compete equally, which
/// costs some smoothness and nothing in correctness - and refusing
/// would make DXVK log an error for every worker it starts.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadPriority(_thread: Handle, _priority: i32) -> i32 {
    1
}

/// The kernel's name for a thread a program hands to the suspend
/// calls: its own handle, or "me" for the pseudo-handle.
fn suspendable(thread: Handle) -> Option<u64> {
    if thread as isize == -2 {
        return Some(u64::MAX);
    }
    crate::thread_of(thread)
}

/// Lowers a thread's suspend count and returns what it was; at zero the
/// thread goes on - which for one created suspended is its first
/// instruction. (DWORD)-1 is the documented failure.
#[unsafe(no_mangle)]
pub extern "win64" fn ResumeThread(thread: Handle) -> u32 {
    suspend_call(thread, false)
}

/// Raises a thread's suspend count and returns what it was. The thread
/// stops at its next way back into the program - at once if it is
/// running the program, when its system call returns if it is in one -
/// and stays stopped until the count is back to zero.
#[unsafe(no_mangle)]
pub extern "win64" fn SuspendThread(thread: Handle) -> u32 {
    suspend_call(thread, true)
}

fn suspend_call(thread: Handle, more: bool) -> u32 {
    let Some(which) = suspendable(thread) else {
        set_error(ERROR_INVALID_HANDLE);
        return u32::MAX;
    };
    match unsafe { call(crate::SYS_SUSPEND, which, more as u64, 0) } {
        REFUSED => {
            set_error(ERROR_INVALID_HANDLE);
            u32::MAX
        }
        was => was as u32,
    }
}

/// Another thread's registers live on its kernel stack, and there is no
/// call to reach them. Same caller and same reasoning as `SuspendThread`.
#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadContext(_thread: Handle, _context: *mut c_void) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadContext(_thread: Handle, _context: *const c_void) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

/// A process's threads all run on one core - the kernel places a whole
/// process on one - so the only mask that can be honoured is one that
/// includes it. `GetProcessAffinityMask` reports the same single bit.
#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessAffinityMask(_process: Handle, mask: usize) -> i32 {
    if mask & 1 == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    1
}

/// Session 1, the interactive one, which is the only session there is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ProcessIdToSessionId(_process: u32, session: *mut u32) -> i32 {
    if session.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe { *session = 1 };
    1
}

/// To the system log, as `OutputDebugStringW` does - which is where a
/// debugger would have shown it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OutputDebugStringA(text: *const u8) {
    if text.is_null() {
        return;
    }
    let mut n = 0;
    while n < 480 && unsafe { text.add(n).read() } != 0 {
        n += 1;
    }
    let bytes = unsafe { core::slice::from_raw_parts(text, n) };
    wanted_by_putty::log_line(&[b"debug: ", bytes]);
}

// ---- files, the wide spellings ---------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32 {
    let mut n = [0u8; 260];
    match unsafe { narrowed(name, &mut n) } {
        Some(_) => unsafe { CreateDirectoryA(n.as_ptr(), security) },
        None => {
            set_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteFileW(name: *const u16) -> i32 {
    let mut n = [0u8; 260];
    match unsafe { narrowed(name, &mut n) } {
        Some(_) => unsafe { DeleteFileA(n.as_ptr()) },
        None => {
            set_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

/// The root, as `GetTempPathA` says: there is one volume and no
/// per-user directory to put temporary files in.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTempPathW(room: u32, into: *mut u16) -> u32 {
    let mut narrow = [0u8; 260];
    let n = unsafe { wanted_by_putty::GetTempPathA(narrow.len() as u32, narrow.as_mut_ptr()) };
    if n == 0 || n as usize >= narrow.len() {
        return 0;
    }
    if into.is_null() || room <= n {
        return n + 1;
    }
    for i in 0..n as usize {
        unsafe { into.add(i).write_unaligned(narrow[i] as u16) };
    }
    unsafe { into.add(n as usize).write_unaligned(0) };
    n
}

/// `<path><first three of prefix><hex number>.TMP`, as documented. With
/// a number given, the name is only made up; with zero, numbers are
/// tried until one names no file, and that file is created so a second
/// caller cannot be handed the same name.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTempFileNameW(
    path: *const u16,
    prefix: *const u16,
    unique: u32,
    into: *mut u16,
) -> u32 {
    if path.is_null() || into.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut name = [0u8; 260];
    let Some(mut at) = (unsafe { narrowed(path, &mut name) }) else {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if at > 0 && name[at - 1] != b'\\' && name[at - 1] != b'/' {
        name[at] = b'\\';
        at += 1;
    }
    if !prefix.is_null() {
        for i in 0..3 {
            let c = unsafe { prefix.add(i).read_unaligned() };
            if c == 0 {
                break;
            }
            name[at] = if c < 0x80 { c as u8 } else { b'_' };
            at += 1;
        }
    }
    if at + 9 >= name.len() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let stem = at;
    let write_number = |name: &mut [u8; 260], n: u32| {
        // Up to four hex digits, which is what fits an 8.3 name.
        let digits = b"0123456789ABCDEF";
        let mut i = stem;
        let mut started = false;
        for shift in [12u32, 8, 4, 0] {
            let d = ((n >> shift) & 0xF) as usize;
            if d != 0 || started || shift == 0 {
                name[i] = digits[d];
                i += 1;
                started = true;
            }
        }
        for &b in b".TMP\0" {
            name[i] = b;
            i += 1;
        }
    };
    let mut number = if unique != 0 { unique & 0xFFFF } else { (GetTickCount64() as u32 & 0xFFFF).max(1) };
    let mut tries = 0;
    loop {
        write_number(&mut name, number);
        if unique != 0 {
            break;
        }
        // CREATE_NEW: refuses if the file exists, which is the test and
        // the claim in one step.
        let h = unsafe {
            CreateFileA(name.as_ptr(), 0x4000_0000, 0, core::ptr::null_mut(), 1, 0x80, core::ptr::null_mut())
        };
        if h as u64 != u64::MAX && !h.is_null() {
            CloseHandle(h);
            break;
        }
        tries += 1;
        if tries == 0x10000 {
            set_error(ERROR_FILE_EXISTS);
            return 0;
        }
        number = (number % 0xFFFF) + 1;
    }
    let mut i = 0;
    while name[i] != 0 {
        unsafe { into.add(i).write_unaligned(name[i] as u16) };
        i += 1;
    }
    unsafe { into.add(i).write_unaligned(0) };
    number
}

// ---- ntdll -----------------------------------------------------------

/// Whether the process is exiting while DLLs are being detached. DXVK
/// looks this up with `GetProcAddress` and calls it without checking
/// for null, so it must exist. The answer is FALSE while the program
/// runs, and the shim does not call DLL detach routines on exit, so it
/// is never asked at the moment TRUE would be right.
#[unsafe(no_mangle)]
pub extern "win64" fn RtlDllShutdownInProgress() -> u8 {
    0
}

// ---- setupapi --------------------------------------------------------
//
// dxgi.dll enumerates monitor devices through setupapi to read each
// monitor's EDID from the registry, for HDR metadata and the panel's
// name. There is no device tree to enumerate here. The failures below
// are the ones Windows gives for an empty class, and DXVK treats that as
// "no EDID", reporting the output without HDR capabilities.

const INVALID_HANDLE: usize = usize::MAX;

#[unsafe(no_mangle)]
pub extern "win64" fn SetupDiGetClassDevsW(
    _guid: *const c_void, _enumerator: *const u16, _parent: Handle, _flags: u32,
) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    INVALID_HANDLE as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetupDiEnumDeviceInterfaces(
    _set: Handle, _info: *mut c_void, _guid: *const c_void, _index: u32, _data: *mut c_void,
) -> i32 {
    set_error(ERROR_NO_MORE_ITEMS);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetupDiGetDeviceInterfaceDetailW(
    _set: Handle, _data: *mut c_void, _detail: *mut c_void, _size: u32,
    _required: *mut u32, _info: *mut c_void,
) -> i32 {
    set_error(ERROR_NO_MORE_ITEMS);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetupDiOpenDevRegKey(
    _set: Handle, _info: *mut c_void, _scope: u32, _profile: u32, _kind: u32, _access: u32,
) -> Handle {
    set_error(ERROR_NOT_SUPPORTED);
    INVALID_HANDLE as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetupDiDestroyDeviceInfoList(_set: Handle) -> i32 {
    1
}

// ---- version ---------------------------------------------------------
//
// DXVK reads a file's version resource only to log which driver or
// program it is running under. No binary here is asked for one; the
// answer is the one Windows gives a file that has no version resource,
// and DXVK logs nothing.

#[unsafe(no_mangle)]
pub extern "win64" fn GetFileVersionInfoSizeA(_name: *const u8, handle: *mut u32) -> u32 {
    if !handle.is_null() {
        unsafe { *handle = 0 };
    }
    set_error(ERROR_RESOURCE_TYPE_NOT_FOUND);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetFileVersionInfoA(
    _name: *const u8, _handle: u32, _size: u32, _data: *mut c_void,
) -> i32 {
    set_error(ERROR_RESOURCE_TYPE_NOT_FOUND);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn VerQueryValueA(
    _block: *const c_void, _sub: *const u8, out: *mut *mut c_void, length: *mut u32,
) -> i32 {
    unsafe {
        if !out.is_null() {
            *out = core::ptr::null_mut();
        }
        if !length.is_null() {
            *length = 0;
        }
    }
    0
}
