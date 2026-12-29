//! The machine's name, and what ntdll's query calls say about this
//! process, its threads and the system.
//!
//! **The name** is kept in one place: the registry's
//! `HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters`, value
//! `Hostname`, which is where Windows keeps a machine's DNS host name
//! and which the kernel seeds with `muninn` (kernel/src/registry.rs).
//! Everything else is made from it the way Windows makes it: the
//! NetBIOS name - `GetComputerName`, `COMPUTERNAME`, `USERDOMAIN` on a
//! machine in no domain - is the host name in capitals, cut to
//! MAX_COMPUTERNAME_LENGTH (15); `gethostname` and the DNS forms of
//! `GetComputerNameEx` are the host name as written; and there is no
//! domain, so the DNS domain is empty and the fully qualified name is
//! the host name. Changing the value (`reg` at the prompt, or
//! `RegSetValueEx` from a program) changes all of them together.
//!
//! **The queries** answer what is true here, for the classes this
//! system can answer, and say "not a class I have"
//! (STATUS_INVALID_INFO_CLASS) for the rest, the way Windows answers a
//! class from a later release. The anti-debugging and integrity classes
//! are answered truthfully, never spoofed: there is no debugger on this
//! machine at all - no debug ports, no debug objects, no kernel
//! debugger - and no code-integrity policy (nothing is required to be
//! signed), so those are the answers. The checks on length, class and
//! handle come in the order Windows 11 makes them, and the lengths are
//! the ones it accepts; both were read off Windows 11 (build 26300) by
//! calling it.

use super::*;

// ---- the name ------------------------------------------------------------------

const SYS_REGISTRY: u64 = 49;

#[repr(C)]
struct RegRequest {
    path: u64,
    name: u64,
    data: u64,
    name_length: u64,
    length: u64,
    kind: u32,
    index: u32,
}

const HOSTNAME_KEY: &[u8] = b"HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters\0";
const HOSTNAME_VALUE: &[u8] = b"Hostname\0";

/// MAX_COMPUTERNAME_LENGTH, the longest a NetBIOS name is.
const NETBIOS_MOST: usize = 15;
/// The longest a DNS label is.
const DNS_MOST: usize = 63;

const ERROR_MORE_DATA: u32 = 234;
const ERROR_BUFFER_OVERFLOW: u32 = 111;

/// The DNS host name, from the registry: ASCII letters, digits and
/// hyphens, as a host name is. None - with the error set - if the
/// value is missing or is not a host name, which nothing but somebody
/// editing the registry by hand can bring about.
pub(crate) fn host_name(into: &mut [u8; 64]) -> Option<usize> {
    let mut raw = [0u8; 80];
    let mut request = RegRequest {
        path: HOSTNAME_KEY.as_ptr() as u64,
        name: HOSTNAME_VALUE.as_ptr() as u64,
        data: raw.as_mut_ptr() as u64,
        name_length: 0,
        length: raw.len() as u64,
        kind: 0,
        index: 0,
    };
    let answer = unsafe { call(SYS_REGISTRY, 3, &raw mut request as u64, 0) };
    const REG_SZ: u32 = 1;
    if answer == REFUSED || request.kind != REG_SZ || request.length as usize > raw.len() {
        set_error(ERROR_FILE_NOT_FOUND);
        return None;
    }
    let text = &raw[..request.length as usize];
    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if n == 0 || n > DNS_MOST || !text[..n].iter().all(|&b| fine(b)) {
        set_error(ERROR_FILE_NOT_FOUND);
        return None;
    }
    into[..n].copy_from_slice(&text[..n]);
    Some(n)
}

/// The NetBIOS name: the host name in capitals, at most fifteen.
pub(crate) fn netbios_name(into: &mut [u8; 64]) -> Option<usize> {
    let n = host_name(into)?.min(NETBIOS_MOST);
    into[..n].make_ascii_uppercase();
    Some(n)
}

/// `COMPUTER_NAME_FORMAT`'s eight: NetBIOS, DNS host, DNS domain, DNS
/// fully qualified, and the same four again as "physical", which on a
/// machine that is not a cluster node are the same names.
fn name_of_kind(kind: u32, into: &mut [u8; 64]) -> Option<usize> {
    match kind {
        0 | 4 => netbios_name(into),
        1 | 3 | 5 | 7 => host_name(into),
        // No domain: the empty name, which Windows gives too.
        2 | 6 => Some(0),
        _ => {
            set_error(ERROR_INVALID_PARAMETER);
            None
        }
    }
}

/// The buffer rule both computer-name calls share: too small (or no
/// buffer) fails with `short` and the room needed, NUL included; enough
/// gets the name and its length without the NUL.
unsafe fn hand_over<T: Copy>(name: &[u8], into: *mut T, size: *mut u32, short: u32, widen: fn(u8) -> T) -> i32 {
    unsafe {
        if into.is_null() || (*size as usize) <= name.len() {
            *size = name.len() as u32 + 1;
            set_error(short);
            return 0;
        }
        for (i, &b) in name.iter().enumerate() {
            into.add(i).write_unaligned(widen(b));
        }
        into.add(name.len()).write_unaligned(widen(0));
        *size = name.len() as u32;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetComputerNameW(into: *mut u16, size: *mut u32) -> i32 {
    if size.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut name = [0u8; 64];
    let Some(n) = netbios_name(&mut name) else { return 0 };
    unsafe { hand_over(&name[..n], into, size, ERROR_BUFFER_OVERFLOW, |b| b as u16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetComputerNameA(into: *mut u8, size: *mut u32) -> i32 {
    if size.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut name = [0u8; 64];
    let Some(n) = netbios_name(&mut name) else { return 0 };
    unsafe { hand_over(&name[..n], into, size, ERROR_BUFFER_OVERFLOW, |b| b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetComputerNameExW(kind: u32, into: *mut u16, size: *mut u32) -> i32 {
    if size.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut name = [0u8; 64];
    let Some(n) = name_of_kind(kind, &mut name) else { return 0 };
    unsafe { hand_over(&name[..n], into, size, ERROR_MORE_DATA, |b| b as u16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetComputerNameExA(kind: u32, into: *mut u8, size: *mut u32) -> i32 {
    if size.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut name = [0u8; 64];
    let Some(n) = name_of_kind(kind, &mut name) else { return 0 };
    unsafe { hand_over(&name[..n], into, size, ERROR_MORE_DATA, |b| b) }
}

// ---- the queries ---------------------------------------------------------------

const STATUS_SUCCESS: i32 = 0;
const STATUS_INVALID_INFO_CLASS: i32 = 0xC000_0003u32 as i32;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const STATUS_ACCESS_VIOLATION: i32 = 0xC000_0005u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;
const STATUS_PORT_NOT_SET: i32 = 0xC000_0353u32 as i32;
const STATUS_PENDING: u32 = 0x103;
/// A process or thread that is still running says so in ExitStatus.
const STILL_ACTIVE: u32 = STATUS_PENDING;

/// How long a class's answer is: exactly one of these, or a variable
/// answer whose length is worked out when it is made.
enum Size {
    Exactly(&'static [u32]),
    Varies,
}

/// Writes `bytes` to `info`, which has `length` bytes, and the length to
/// `returned` if there is one.
unsafe fn give(bytes: &[u8], info: *mut u8, returned: *mut u32) -> i32 {
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), info, bytes.len());
        if !returned.is_null() {
            returned.write_unaligned(bytes.len() as u32);
        }
    }
    STATUS_SUCCESS
}

fn put32(at: &mut [u8], off: usize, v: u32) {
    at[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(at: &mut [u8], off: usize, v: u64) {
    at[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// A UNICODE_STRING at the front of `info` and its text straight after,
/// as ntdll answers a class whose answer is a string. Too small is
/// STATUS_INFO_LENGTH_MISMATCH with the length it takes.
unsafe fn give_string(text: &[u16], info: *mut u8, length: u32, returned: *mut u32) -> i32 {
    let need = 16 + (text.len() as u32 + 1) * 2;
    unsafe {
        if !returned.is_null() {
            returned.write_unaligned(need);
        }
        if length < need {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        if info.is_null() {
            return STATUS_ACCESS_VIOLATION;
        }
        let chars = info.add(16) as *mut u16;
        for (i, &c) in text.iter().enumerate() {
            chars.add(i).write_unaligned(c);
        }
        chars.add(text.len()).write_unaligned(0);
        (info as *mut u16).write_unaligned((text.len() * 2) as u16);
        (info.add(2) as *mut u16).write_unaligned((text.len() * 2 + 2) as u16);
        (info.add(4) as *mut u32).write_unaligned(0);
        (info.add(8) as *mut u64).write_unaligned(chars as u64);
    }
    STATUS_SUCCESS
}

/// The length check every fixed-size class makes: anything but one of
/// the sizes it takes is STATUS_INFO_LENGTH_MISMATCH, with nothing
/// written - not even the length - which is what Windows 11 does for
/// these classes.
fn length_fits(size: &Size, length: u32) -> bool {
    match size {
        Size::Exactly(sizes) => sizes.contains(&length),
        Size::Varies => true,
    }
}

/// The process environment block's address: GS points at the thread's
/// block and that holds it at 0x60, as on Windows.
pub(crate) fn peb() -> u64 {
    let at: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) at, options(nostack, readonly, preserves_flags));
    }
    at
}

/// `NtQueryInformationProcess`.
///
/// For this process - the pseudo-handle, or a handle to it - the
/// classes below. For a handle to another process, only the debugging
/// classes (there is no debugger anywhere on this machine, so they are
/// true of every process): its memory and blocks are not reachable from
/// here - `ReadProcessMemory` refuses - so nothing that would point into
/// them is given, and the rest is STATUS_NOT_SUPPORTED.
///
/// - ProcessBasicInformation (0), 48 bytes or the 64 of the extended
///   form: STILL_ACTIVE, the real address of the PEB, the affinity
///   mask `GetProcessAffinityMask` gives, base priority 8 (normal), the
///   process's id, and 0 as the creator's id - Muninn does not record
///   which process started another, and a program started from the
///   prompt was started by no process at all. The extended form's flags
///   are all clear: not protected, not WOW64, not being deleted, not
///   frozen, not a secure or pico process.
/// - ProcessDebugPort (7): 0, no debug port.
/// - ProcessDebugObjectHandle (30): no handle and STATUS_PORT_NOT_SET,
///   Windows' answer for a process nobody is debugging.
/// - ProcessDebugFlags (31): 1 - "no debug inherit", which is what a
///   process that is not being debugged reads as.
/// - ProcessWow64Information (26): 0, a native 64-bit process.
/// - ProcessBreakOnTermination (29): 0, not critical.
/// - ProcessSubsystemInformation (75): 0, Win32.
/// - ProcessImageFileNameWin32 (43) and ProcessCommandLineInformation
///   (60): the image's path (as `GetModuleFileNameW(NULL)` gives it) and
///   the command line, as a UNICODE_STRING followed by its text.
/// - ProcessImageFileName (27), the native form: STATUS_NOT_SUPPORTED.
///   It is a path under `\Device\HarddiskVolumeN`, an object namespace
///   this system does not have - the same refusal
///   `QueryFullProcessImageName` gives PROCESS_NAME_NATIVE.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQueryInformationProcess(
    process: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    let size = match class {
        0 => Size::Exactly(&[48, 64]),
        7 | 26 => Size::Exactly(&[8]),
        30 => Size::Exactly(&[8]),
        29 | 31 | 75 => Size::Exactly(&[4]),
        27 | 43 | 60 => Size::Varies,
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if !length_fits(&size, length) {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let this = process as isize == -1 || (handles::process_of(process).is_some() && GetProcessId(process) == GetCurrentProcessId());
    if !this && handles::process_of(process).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if info.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut out = [0u8; 64];
    unsafe {
        match class {
            7 => give(&out[..8], info, returned),
            30 => {
                give(&out[..8], info, returned);
                STATUS_PORT_NOT_SET
            }
            31 => {
                put32(&mut out, 0, 1);
                give(&out[..4], info, returned)
            }
            _ if !this => STATUS_NOT_SUPPORTED,
            0 => {
                let at = if length == 64 { 8 } else { 0 };
                if length == 64 {
                    put64(&mut out, 0, 64);
                }
                let mut mask = 0usize;
                let mut system = 0usize;
                GetProcessAffinityMask(process, &mut mask, &mut system);
                put32(&mut out, at, STILL_ACTIVE);
                put64(&mut out, at + 8, peb());
                put64(&mut out, at + 16, mask as u64);
                put32(&mut out, at + 24, 8);
                put64(&mut out, at + 32, GetCurrentProcessId() as u64);
                put64(&mut out, at + 40, 0);
                give(&out[..length as usize], info, returned)
            }
            26 => give(&out[..8], info, returned),
            29 | 75 => give(&out[..4], info, returned),
            27 => STATUS_NOT_SUPPORTED,
            43 => {
                let mut path = [0u16; 520];
                let n = GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 520) as usize;
                give_string(&path[..n.min(520)], info, length, returned)
            }
            _ => {
                let line = GetCommandLineW();
                let n = wcslen(line).min(32767);
                give_string(core::slice::from_raw_parts(line, n), info, length, returned)
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ZwQueryInformationProcess(
    process: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    unsafe { NtQueryInformationProcess(process, class, info, length, returned) }
}

/// `NtQueryInformationThread`, for this process's threads - the
/// pseudo-handle or a thread handle.
///
/// - ThreadBasicInformation (0), 48 bytes: STILL_ACTIVE or the exit
///   code, the thread block's real address (0 once the thread has
///   finished and its block is gone), the process and thread ids, the
///   affinity mask, priority 8 - normal, in a normal process: the
///   scheduler has no priorities and every thread runs at that level -
///   and the base priority `GetThreadPriority` gives.
/// - ThreadHideFromDebugger (17), one byte: 0. Nothing has been hidden,
///   and there is no debugger to hide from.
/// - ThreadIsTerminated (20): whether it has finished.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQueryInformationThread(
    thread: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    let size = match class {
        0 => Size::Exactly(&[48]),
        17 => Size::Exactly(&[1]),
        20 => Size::Exactly(&[4]),
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if !length_fits(&size, length) {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    // Which thread, and whether it has finished.
    let (id, finished) = if thread as isize == -2 {
        (GetCurrentThreadId(), false)
    } else {
        match handles::thread_of(thread) {
            Some(which) if handles::process_of(thread).is_none() => {
                (which as u32 + 1, unsafe { call(SYS_JOINED, which, 0, 0) } != 0)
            }
            _ => return STATUS_INVALID_HANDLE,
        }
    };
    if info.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut out = [0u8; 48];
    unsafe {
        match class {
            0 => {
                let mut code = STILL_ACTIVE;
                if finished {
                    GetExitCodeThread(thread, &mut code);
                }
                let block = if id == GetCurrentThreadId() {
                    loader::teb() as u64
                } else if finished {
                    0
                } else {
                    loader::teb_of_thread(id).unwrap_or(0)
                };
                let mut mask = 0usize;
                let mut system = 0usize;
                GetProcessAffinityMask(GetCurrentProcess(), &mut mask, &mut system);
                put32(&mut out, 0, code);
                put64(&mut out, 8, block);
                put64(&mut out, 16, GetCurrentProcessId() as u64);
                put64(&mut out, 24, id as u64);
                put64(&mut out, 32, mask as u64);
                put32(&mut out, 40, 8);
                put32(&mut out, 44, wanted_by_dxvk::GetThreadPriority(thread) as u32);
                give(&out, info, returned)
            }
            17 => give(&out[..1], info, returned),
            _ => {
                put32(&mut out, 0, finished as u32);
                give(&out[..4], info, returned)
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ZwQueryInformationThread(
    thread: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    unsafe { NtQueryInformationThread(thread, class, info, length, returned) }
}

/// `NtQuerySystemInformation`.
///
/// - SystemBasicInformation (0), 64 bytes: from what `GetSystemInfo` and
///   `GlobalMemoryStatusEx` say - pages of 4 KiB, the physical pages
///   there are, 64 KiB granularity, the user address range, the
///   processors - and a timer resolution of one millisecond, the
///   kernel's backstop for every sleep.
/// - SystemKernelDebuggerInformation (35): not enabled, not present.
/// - SystemKernelDebuggerInformationEx (149): not allowed, not enabled,
///   not present.
/// - SystemCodeIntegrityInformation (103): no options - nothing here
///   requires code to be signed, so code integrity is not enabled. As
///   on Windows, the caller sets the structure's length (8) first.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQuerySystemInformation(
    class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    // These classes say how much they take, even when refusing.
    let need: u32 = match class {
        0 => 64,
        35 => 2,
        103 => 8,
        149 => 3,
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    let fits = match class {
        0 | 103 => length == need,
        _ => length >= need,
    };
    unsafe {
        if !fits || (class == 103 && (info.is_null() || (info as *const u32).read_unaligned() != 8)) {
            if !returned.is_null() {
                returned.write_unaligned(need);
            }
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        if info.is_null() {
            return STATUS_ACCESS_VIOLATION;
        }
        let mut out = [0u8; 64];
        match class {
            0 => {
                let mut sys: mem::SystemInfo = core::mem::zeroed();
                mem::GetSystemInfo(&mut sys);
                let mut status = [0u8; 64];
                (status.as_mut_ptr() as *mut u32).write_unaligned(64);
                mem::GlobalMemoryStatusEx(status.as_mut_ptr());
                let total = u64::from_le_bytes(status[8..16].try_into().unwrap());
                let pages = (total / 4096) as u32;
                put32(&mut out, 4, 10_000);
                put32(&mut out, 8, 4096);
                put32(&mut out, 12, pages);
                put32(&mut out, 16, 1);
                put32(&mut out, 20, pages);
                put32(&mut out, 24, sys.allocation_granularity);
                put64(&mut out, 32, sys.min_address as u64);
                put64(&mut out, 40, sys.max_address as u64);
                put64(&mut out, 48, sys.active_mask as u64);
                out[56] = sys.processors as u8;
                give(&out, info, returned)
            }
            35 => {
                // KernelDebuggerEnabled = FALSE, KernelDebuggerNotPresent = TRUE.
                out[1] = 1;
                give(&out[..2], info, returned)
            }
            103 => {
                put32(&mut out, 0, 8);
                give(&out[..8], info, returned)
            }
            _ => give(&out[..3], info, returned),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ZwQuerySystemInformation(
    class: u32, info: *mut u8, length: u32, returned: *mut u32,
) -> i32 {
    unsafe { NtQuerySystemInformation(class, info, length, returned) }
}
