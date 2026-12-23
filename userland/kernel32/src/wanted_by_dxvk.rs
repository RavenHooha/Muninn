//! What DXVK's d3d11.dll and dxgi.dll ask kernel32 for beyond the locks
//! (those are in sync.rs), plus the ntdll name they import, which
//! resolves here by name because the shim is ntdll too. setupapi and
//! version are libraries of their own (userland/setupapi,
//! userland/version).
//!
//! Two kinds of answer. Where DXVK depends on the result - a module
//! handle, the clock, the affinity it sizes its worker pool from - the
//! answer is the true one. Where it asks about something this system
//! does not have - thread contexts, device enumeration, a version
//! resource - the answer is the failure Windows gives when the thing is
//! absent, and each says who calls it and why failing is fine.

use super::*;

const ERROR_MOD_NOT_FOUND: u32 = 126;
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

/// Debug output, by Wine's name for it: one line of text, to the log.
///
/// DXVK's logger looks this up in ntdll at its first message. Found,
/// every line goes here and DXVK writes no log file of its own; not
/// found, it opens `<program>_d3d11.log` and `<program>_dxgi.log` beside
/// the program and flushes after every line. On Muninn that file is on
/// the stick and an append rewrites the file, so the D3DTEST boot of
/// 2026-12-22 rewrote those files once for each of 295 lines, several
/// of them logged at 300-700 ms ("slow call: 18"), and its one line that
/// mattered - "Exception on CS thread! Failed to create built-in
/// graphics pipeline: VK_ERROR_INVALID_SHADER_NV", the reason it hung -
/// was in a file on the stick, not in the boot log anybody reads.
///
/// DXVK calls it with lines of at most 1018 bytes, each ending in a
/// newline; the kernel takes up to 1024 and trims the newline. Returns
/// the length written, as Wine's does. Only the logger asks for it:
/// nothing else in DXVK changes behaviour on finding it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn __wine_dbg_output(text: *const u8) -> i32 {
    if text.is_null() {
        return 0;
    }
    let mut n = 0;
    while n < 1024 && unsafe { text.add(n).read() } != 0 {
        n += 1;
    }
    if n > 0 {
        unsafe { call(SYS_LOG, text as u64, n as u64, 0) };
    }
    n as i32
}

// ---- what DXVK looks up and was not finding ---------------------------
//
// The hardware boot of D3DTEST on 2026-12-22 logged "lookup: no function"
// for three names, each looked up with GetProcAddress at start. setupapi
// and version, which used to be answered here by name, are libraries of
// their own now (userland/setupapi, userland/version).

const HANDLE_FLAG_INHERIT: u32 = 0x1;
const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 0x2;

/// The flags `SetHandleInformation` sets: inheritance and protection
/// from `CloseHandle`. No handle here is inherited by a child - a
/// program started by another gets none of its parent's handles - and
/// none is protected, so both bits are clear, which is also what
/// `SetHandleInformation` (which accepts and keeps nothing) leaves them
/// as. A null handle is refused with ERROR_INVALID_HANDLE.
#[unsafe(no_mangle)]
pub extern "win64" fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32 {
    let _ = (HANDLE_FLAG_INHERIT, HANDLE_FLAG_PROTECT_FROM_CLOSE);
    if handle.is_null() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if flags.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe { flags.write_unaligned(0) };
    1
}

/// The system time at the best precision there is. Microsoft documents
/// the difference from `GetSystemTimeAsFileTime` as precision only (the
/// plain one may be a tick stale); here both read the processor's
/// counter, so both are already as precise as the clock is.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemTimePreciseAsFileTime(out: *mut u64) {
    GetSystemTimeAsFileTime(out)
}

// Thread descriptions: a name per thread, which a debugger shows and
// `GetThreadDescription` reads back. DXVK names every worker it starts
// ("dxvk-submit", "dxvk-shader-n"). Kept in the shim's heap, a copy per
// thread, keyed by the thread's id; a thread that ends keeps its entry
// until a thread with the same id names itself, which is harmless
// because ids are only reused by a later thread with the same slot.

const MAX_DESCRIPTIONS: usize = 128;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_HANDLE: i32 = 0x8007_0006u32 as i32;

struct Description {
    thread: u32,
    /// A heap copy of the name, NUL-terminated; null when unused.
    name: *mut u16,
}

static mut DESCRIPTIONS: [Description; MAX_DESCRIPTIONS] =
    [const { Description { thread: 0, name: core::ptr::null_mut() } }; MAX_DESCRIPTIONS];
static DESCRIPTIONS_HELD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn hold_descriptions() {
    use core::sync::atomic::Ordering;
    while DESCRIPTIONS_HELD
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        SwitchToThread();
    }
}

fn release_descriptions() {
    DESCRIPTIONS_HELD.store(false, core::sync::atomic::Ordering::Release);
}

/// The id of the thread a handle names: the pseudo-handle for "this
/// thread", or a handle `CreateThread` gave out. Ids are the kernel's
/// handle plus one (see `THREAD_MARK`).
fn described_thread(handle: Handle) -> Option<u32> {
    if handle as isize == -2 {
        return Some(GetCurrentThreadId() & 0x00FF_FFFF);
    }
    thread_of(handle).map(|which| ((which + 1) & 0x00FF_FFFF) as u32)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadDescription(thread: Handle, name: *const u16) -> i32 {
    let Some(id) = described_thread(thread) else { return E_HANDLE };
    if name.is_null() {
        return E_INVALIDARG;
    }
    let mut n = 0usize;
    while unsafe { name.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    let copy = heap_alloc((n + 1) * 2) as *mut u16;
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe { core::ptr::copy_nonoverlapping(name, copy, n + 1) };

    hold_descriptions();
    let table = unsafe { &mut *core::ptr::addr_of_mut!(DESCRIPTIONS) };
    let slot = table.iter().position(|d| !d.name.is_null() && d.thread == id)
        .or_else(|| table.iter().position(|d| d.name.is_null()));
    let result = match slot {
        Some(i) => {
            let old = core::mem::replace(&mut table[i].name, copy);
            table[i].thread = id;
            release_descriptions();
            if !old.is_null() {
                heap_free(old as *mut u8);
            }
            0
        }
        None => {
            release_descriptions();
            heap_free(copy as *mut u8);
            E_OUTOFMEMORY
        }
    };
    result
}

/// The name `SetThreadDescription` gave a thread, in a buffer the
/// caller frees with `LocalFree` - an empty string for a thread nobody
/// named, which is what Windows returns too.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadDescription(thread: Handle, out: *mut *mut u16) -> i32 {
    let Some(id) = described_thread(thread) else { return E_HANDLE };
    if out.is_null() {
        return E_INVALIDARG;
    }
    hold_descriptions();
    let table = unsafe { &*core::ptr::addr_of!(DESCRIPTIONS) };
    let found = table.iter().find(|d| !d.name.is_null() && d.thread == id).map(|d| d.name);
    let mut n = 0usize;
    if let Some(name) = found {
        while unsafe { name.add(n).read() } != 0 {
            n += 1;
        }
    }
    let copy = heap_alloc((n + 1) * 2) as *mut u16;
    if !copy.is_null() {
        unsafe {
            if let Some(name) = found {
                core::ptr::copy_nonoverlapping(name, copy, n);
            }
            copy.add(n).write(0);
        }
    }
    release_descriptions();
    unsafe { *out = copy };
    if copy.is_null() { E_OUTOFMEMORY } else { 0 }
}
