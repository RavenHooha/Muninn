//! What Chromium asks kernel32 for that was not here (design/CHROMIUM.md).
//!
//! Read off the import tables of Chrome 159's `chrome_elf.dll` and
//! `chrome.dll`, which bind every one of these before their first
//! instruction. Named pipes and job objects are not here; they need more
//! than a function each.
//!
//! Three kinds of answer. The true one, where there is something to be
//! true about: how long a thread has run, where its stack is, what file a
//! handle is on. An acceptance, where a call is a hint the system may
//! ignore - a priority, a warning that memory will be wanted - and each
//! says it is not acted on. And the documented refusal, for what does not
//! exist here: serial ports, short names, volumes by GUID.

use super::*;
use crate::files::{self, Scratch};
use wanted_by_putty::{u16_at, u32_at, wide_len};
use wanted_by_unity::{give_wide, wlen};

const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_PARTIAL_COPY: u32 = 299;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_NOACCESS: u32 = 998;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;

const THIS_PROCESS: isize = -1;
const THIS_THREAD: isize = -2;

fn no(code: u32) -> i32 {
    set_error(code);
    0
}

// ---- threads ----------------------------------------------------------------

/// This thread's stack: from the lowest address it was given to one past
/// the highest. A JavaScript engine decides from this how deep it may go.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentThreadStackLimits(low: *mut u64, high: *mut u64) {
    const STACK_BASE: usize = 0x08;
    const STACK_LIMIT: usize = 0x10;
    const DEALLOCATION_STACK: usize = 0x1478;
    unsafe {
        let teb = loader::teb();
        let word = |at: usize| (teb.add(at) as *const u64).read_volatile();
        let bottom = match word(DEALLOCATION_STACK) {
            0 => word(STACK_LIMIT),
            at => at,
        };
        if !low.is_null() {
            low.write_unaligned(bottom);
        }
        if !high.is_null() {
            high.write_unaligned(word(STACK_BASE));
        }
    }
}

/// Whether the scheduler's temporary raises are off for a thread. This one
/// makes none, so they are.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadPriorityBoost(_thread: Handle, disabled: *mut i32) -> i32 {
    if disabled.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { disabled.write_unaligned(1) };
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadPriorityBoost(_thread: Handle, _disable: i32) -> i32 { 1 }

/// How soon a thread's memory may be paged out (0) and whether it may be
/// run slowly to save power (3): nothing is paged out and no thread is run
/// slowly, so either is accepted and changes nothing. The rest would.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadInformation(_thread: Handle, class: u32, info: *const c_void, size: u32) -> i32 {
    hint(class, info, size, 0, 3)
}

fn hint(class: u32, info: *const c_void, size: u32, memory: u32, power: u32) -> i32 {
    let want = if class == memory {
        4
    } else if class == power {
        12
    } else {
        return no(ERROR_NOT_SUPPORTED);
    };
    if info.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if size != want {
        return no(ERROR_BAD_LENGTH);
    }
    1
}

/// A thread stays on the core it started on, which is what its handle says.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadGroupAffinity(thread: Handle, affinity: *mut u8) -> i32 {
    if affinity.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let which = match tasks::thread(thread) {
        Ok(a) => a.tid as u64 - 1,
        Err(code) => return no(code),
    };
    unsafe {
        core::ptr::write_bytes(affinity, 0, 16);
        (affinity as *mut u64).write_unaligned(1 << (core_of(which) & 63));
    }
    1
}

/// The kernel's number for this thread, its core in the second byte.
fn this_thread() -> u64 {
    GetCurrentThreadId() as u64 - 1
}

fn core_of(thread: u64) -> u32 {
    (thread >> 8) as u32 & 0xFF
}

// ---- processors ----------------------------------------------------------------

const ALL_GROUPS: u16 = 0xFFFF;

/// One group, holding every processor.
#[unsafe(no_mangle)]
pub extern "win64" fn GetActiveProcessorCount(group: u16) -> u32 {
    if group != 0 && group != ALL_GROUPS {
        return no(ERROR_INVALID_PARAMETER) as u32;
    }
    mem::processor_count() as u32
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetMaximumProcessorCount(group: u16) -> u32 {
    GetActiveProcessorCount(group)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetMaximumProcessorGroupCount() -> u16 { 1 }

#[unsafe(no_mangle)]
pub extern "win64" fn GetCurrentProcessorNumber() -> u32 {
    core_of(this_thread())
}

/// The same as a PROCESSOR_NUMBER: the group, of which there is one, and
/// the processor's number in it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentProcessorNumberEx(number: *mut u8) {
    let core = core_of(this_thread()) as u8;
    unsafe { (number as *mut [u8; 4]).write_unaligned([0, 0, core, 0]) };
}

/// `GetLogicalProcessorInformationEx`'s answer in the older, shorter
/// records: a mask, what it is a mask of, and sixteen bytes about it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLogicalProcessorInformation(into: *mut u8, length: *mut u32) -> i32 {
    const RECORD: u32 = 32;
    const ALL: u32 = 0xFFFF;
    const CORE: u32 = 0;
    const NUMA: u32 = 1;
    const CACHE: u32 = 2;
    const PACKAGE: u32 = 3;
    if length.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let mut bytes = 0u32;
        wanted_by_unity::GetLogicalProcessorInformationEx(ALL, core::ptr::null_mut(), &mut bytes);
        let Some(mut long) = Scratch::<u8>::new(bytes as usize) else { return no(ERROR_NOT_ENOUGH_MEMORY) };
        let from = long.get_mut().as_mut_ptr();
        if wanted_by_unity::GetLogicalProcessorInformationEx(ALL, from, &mut bytes) == 0 {
            return 0;
        }
        let kept = |kind: u32| matches!(kind, CORE | NUMA | CACHE | PACKAGE);
        let walk = |each: &mut dyn FnMut(u32, *const u8)| {
            let mut at = 0;
            while at < bytes as usize {
                let r = from.add(at) as *const u8;
                if kept(u32_at(r, 0)) {
                    each(u32_at(r, 0), r.add(8));
                }
                at += u32_at(r, 4) as usize;
            }
        };
        let mut need = 0;
        walk(&mut |_, _| need += RECORD);
        let room = length.read_unaligned();
        length.write_unaligned(need);
        if into.is_null() || room < need {
            return no(ERROR_INSUFFICIENT_BUFFER);
        }
        core::ptr::write_bytes(into, 0, need as usize);
        let mut out = into;
        walk(&mut |kind, body| {
            // Where the long form keeps its mask: after a processor's or a
            // node's count of groups, and after a cache's description.
            let mask = body.add(if kind == CACHE { 32 } else { 24 });
            (out as *mut u64).write_unaligned((mask as *const u64).read_unaligned());
            (out.add(8) as *mut u32).write_unaligned(kind);
            let about = out.add(16);
            match kind {
                CORE => about.write(body.read()),
                NUMA => (about as *mut u32).write_unaligned(u32_at(body, 0)),
                // Level, ways, line, size and kind, laid out alike in both.
                CACHE => core::ptr::copy_nonoverlapping(body, about, 12),
                _ => {}
            }
            out = out.add(RECORD as usize);
        });
    }
    1
}

// ---- this process, and others --------------------------------------------------

const NORMAL_PRIORITY_CLASS: u32 = 0x20;
static PRIORITY_CLASS: AtomicU32 = AtomicU32::new(NORMAL_PRIORITY_CLASS);

/// Kept, and not acted on: the scheduler has no classes. A program that
/// reads back what it set gets it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetPriorityClass(process: Handle, class: u32) -> i32 {
    const BACKGROUND_BEGIN: u32 = 0x10_0000;
    const BACKGROUND_END: u32 = 0x20_0000;
    match class {
        BACKGROUND_BEGIN | BACKGROUND_END => 1,
        0x20 | 0x40 | 0x80 | 0x100 | 0x4000 | 0x8000 => {
            if tasks::is_this_process(process) {
                PRIORITY_CLASS.store(class, Ordering::Relaxed);
            }
            1
        }
        _ => no(ERROR_INVALID_PARAMETER),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetPriorityClass(process: Handle) -> u32 {
    if tasks::is_this_process(process) {
        PRIORITY_CLASS.load(Ordering::Relaxed)
    } else {
        NORMAL_PRIORITY_CLASS
    }
}

/// As `SetThreadInformation`: memory priority (0) and power throttling (4)
/// are hints with nothing here to hint at.
#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessInformation(_process: Handle, class: u32, info: *const c_void, size: u32) -> i32 {
    hint(class, info, size, 0, 4)
}

/// Memory priority: normal, the only one there is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessInformation(_process: Handle, class: u32, info: *mut c_void, size: u32) -> i32 {
    const MEMORY_PRIORITY_NORMAL: u32 = 5;
    if class != 0 {
        return no(ERROR_NOT_SUPPORTED);
    }
    if info.is_null() || size != 4 {
        return no(ERROR_BAD_LENGTH);
    }
    unsafe { (info as *mut u32).write_unaligned(MEMORY_PRIORITY_NORMAL) };
    1
}

const POLICY_DEP: u32 = 0;
const POLICY_EXTENSION_POINTS: u32 = 6;

/// Data cannot be executed here and that cannot be turned off, and there
/// are no extension points to keep out: those two are on. Nothing else a
/// program can ask to be held to is enforced, and it is told so.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessMitigationPolicy(
    process: Handle, policy: u32, into: *mut u8, size: usize,
) -> i32 {
    const LAST_POLICY: u32 = 20;
    if !tasks::is_this_process(process) {
        return no(ERROR_ACCESS_DENIED);
    }
    let want = if policy == POLICY_DEP { 8 } else { 4 };
    if into.is_null() || policy > LAST_POLICY || size != want {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        core::ptr::write_bytes(into, 0, size);
        match policy {
            // Enabled, and permanent.
            POLICY_DEP => {
                into.write(1);
                into.add(4).write(1);
            }
            POLICY_EXTENSION_POINTS => into.write(1),
            _ => {}
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessMitigationPolicy(policy: u32, info: *const c_void, _size: usize) -> i32 {
    if info.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    match policy {
        POLICY_EXTENSION_POINTS => 1,
        _ => no(ERROR_NOT_SUPPORTED),
    }
}

/// Which program is told of a shutdown first. None are told: `poweroff`
/// ends them all.
#[unsafe(no_mangle)]
pub extern "win64" fn SetProcessShutdownParameters(_level: u32, _flags: u32) -> i32 { 1 }

/// Handles are kept in a table for each kind of thing and not counted.
#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessHandleCount(_process: Handle, _count: *mut u32) -> i32 {
    no(ERROR_NOT_SUPPORTED)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CheckRemoteDebuggerPresent(_process: Handle, present: *mut i32) -> i32 {
    if present.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { present.write_unaligned(0) };
    1
}

/// No snapshot can be made (`CreateToolhelp32Snapshot`), so no handle
/// given to these four is one.
#[unsafe(no_mangle)]
pub extern "win64" fn Process32FirstW(_snapshot: Handle, _entry: *mut c_void) -> i32 { no(ERROR_INVALID_HANDLE) }
#[unsafe(no_mangle)]
pub extern "win64" fn Process32NextW(_snapshot: Handle, _entry: *mut c_void) -> i32 { no(ERROR_INVALID_HANDLE) }
#[unsafe(no_mangle)]
pub extern "win64" fn Module32FirstW(_snapshot: Handle, _entry: *mut c_void) -> i32 { no(ERROR_INVALID_HANDLE) }
#[unsafe(no_mangle)]
pub extern "win64" fn Module32NextW(_snapshot: Handle, _entry: *mut c_void) -> i32 { no(ERROR_INVALID_HANDLE) }

/// Session 1, as `ProcessIdToSessionId` says of every process.
#[unsafe(no_mangle)]
pub extern "win64" fn WTSGetActiveConsoleSessionId() -> u32 { 1 }

/// There is no error reporting service to load a module into: E_NOTIMPL.
#[unsafe(no_mangle)]
pub extern "win64" fn WerRegisterRuntimeExceptionModule(_module: *const u16, _context: *mut c_void) -> i32 {
    0x8000_4001u32 as i32
}

/// One stretch of memory with one protection: where it ends, and what may
/// be done there. Protection zero if nothing is committed.
fn stretch(at: u64) -> Option<(u64, u32)> {
    const MEM_COMMIT: u32 = 0x1000;
    let mut info = [0u64; 6];
    if unsafe { mem::VirtualQuery(at as *const c_void, info.as_mut_ptr() as *mut c_void, 48) } == 0 {
        return None;
    }
    let committed = info[4] as u32 == MEM_COMMIT;
    Some((info[0] + info[3], if committed { (info[4] >> 32) as u32 & 0xFFFF } else { 0 }))
}

const PAGE_WRITABLE: u32 = 0x04 | 0x08 | 0x40 | 0x80;
const PAGE_CODE: u32 = 0x10 | 0x20;
const PAGE_READABLE: u32 = 0x02 | 0x10 << 1 | PAGE_WRITABLE;

/// Writes into this process, a stretch of one protection at a time. Code
/// that is not writable is made so for the write and put back, which is
/// what the real call does and what a program patching itself relies on -
/// if the write begins there. Windows looks at the protection of where it
/// begins and no further, so one that runs into code stops at it. Another
/// process's memory is the kernel's to write (tasks.rs).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn WriteProcessMemory(
    process: Handle, at: *mut c_void, from: *const c_void, size: usize, written: *mut usize,
) -> i32 {
    unsafe {
        if !tasks::is_this_process(process) {
            return tasks::move_memory(process, true, at as u64, from as u64, size, written);
        }
        across(at as u64, size, written, &mut |start, n, done, protection| {
            let source = (from as *const u8).add(done);
            let target = start as *mut u8;
            if protection & PAGE_WRITABLE != 0 {
                core::ptr::copy(source, target, n);
                return true;
            }
            if protection & PAGE_CODE == 0 || done != 0 {
                return false;
            }
            const PAGE_EXECUTE_READWRITE: u32 = 0x40;
            let mut was = 0u32;
            if mem::VirtualProtect(start as *mut c_void, n, PAGE_EXECUTE_READWRITE, &mut was) == 0 {
                return false;
            }
            core::ptr::copy(source, target, n);
            mem::VirtualProtect(start as *mut c_void, n, was, &mut was);
            true
        })
    }
}

/// Reads this process's own memory, stopping at what cannot be read - what
/// a crash handler uses it for: looking at memory it does not trust - or
/// another's, by way of the kernel.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadProcessMemory(
    process: Handle, at: *const c_void, into: *mut c_void, size: usize, read: *mut usize,
) -> i32 {
    unsafe {
        if !tasks::is_this_process(process) {
            return tasks::move_memory(process, false, at as u64, into as u64, size, read);
        }
        across(at as u64, size, read, &mut |start, n, done, protection| {
            if protection & PAGE_READABLE == 0 {
                return false;
            }
            core::ptr::copy(start as *const u8, (into as *mut u8).add(done), n);
            true
        })
    }
}

/// Does `each` for every stretch of a range, given where it starts, how
/// long it is, how much came before it and its protection; and answers the
/// way both calls above do, saying how far it got.
unsafe fn across(
    at: u64, size: usize, moved: *mut usize,
    each: &mut dyn FnMut(u64, usize, usize, u32) -> bool,
) -> i32 {
    let Some(end) = at.checked_add(size as u64) else { return no(ERROR_NOACCESS) };
    let mut now = at;
    while now < end {
        let Some((stops, protection)) = stretch(now) else { break };
        let n = (stops.min(end) - now) as usize;
        if n == 0 || !each(now, n, (now - at) as usize, protection) {
            break;
        }
        now += n as u64;
    }
    if !moved.is_null() {
        unsafe { moved.write_unaligned((now - at) as usize) };
    }
    if now == end {
        1
    } else {
        no(if now == at { ERROR_NOACCESS } else { ERROR_PARTIAL_COPY })
    }
}

// ---- memory --------------------------------------------------------------------

/// The contents of these pages will not be wanted. A Windows error, not a
/// success flag, is what this one returns.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DiscardVirtualMemory(at: *mut c_void, bytes: usize) -> u32 {
    const MEM_RESET: u32 = 0x8_0000;
    const PAGE_READWRITE: u32 = 4;
    if at as usize % 4096 != 0 || bytes == 0 || bytes % 4096 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if unsafe { mem::VirtualAlloc(at, bytes, MEM_RESET, PAGE_READWRITE) }.is_null() {
        return GetLastError();
    }
    0
}

/// These ranges will be wanted soon. A hint, not acted on: memory that has
/// contents is in memory already.
#[unsafe(no_mangle)]
pub extern "win64" fn PrefetchVirtualMemory(_process: Handle, count: usize, ranges: *const c_void, _flags: u32) -> i32 {
    if count == 0 || ranges.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    1
}

/// Global memory is the heap's here, and the handle is the block.
#[unsafe(no_mangle)]
pub extern "win64" fn GlobalSize(memory: Handle) -> usize {
    match mem::HeapSize(core::ptr::null_mut(), 0, memory) {
        usize::MAX => no(ERROR_INVALID_HANDLE) as usize,
        n => n,
    }
}

/// PERFORMANCE_INFORMATION: memory in pages, from `GlobalMemoryStatusEx`.
/// The system cache, the kernel's pools and the counts of handles,
/// processes and threads are not reported to programs, and are zero.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32GetPerformanceInfo(into: *mut u8, size: u32) -> i32 {
    const SIZE: usize = 104;
    if into.is_null() || (size as usize) < SIZE {
        return no(ERROR_BAD_LENGTH);
    }
    let mut status = [0u64; 8];
    status[0] = 64;
    unsafe {
        if mem::GlobalMemoryStatusEx(status.as_mut_ptr() as *mut u8) == 0 {
            return 0;
        }
        let [_, total, available, limit, left, ..] = status;
        core::ptr::write_bytes(into, 0, SIZE);
        (into as *mut u32).write_unaligned(SIZE as u32);
        let committed = limit.saturating_sub(left);
        for (at, bytes) in [(8, committed), (16, limit), (24, committed), (32, total), (40, available)] {
            (into.add(at) as *mut u64).write_unaligned(bytes / 4096);
        }
        (into.add(80) as *mut u64).write_unaligned(4096);
    }
    1
}

/// For each address asked about, whether it is there. A committed page is
/// called present whether or not it has been touched yet, and not shared:
/// the two things known without asking the kernel about each page.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32QueryWorkingSetEx(process: Handle, pages: *mut u64, bytes: u32) -> i32 {
    if !tasks::is_this_process(process) {
        return no(ERROR_ACCESS_DENIED);
    }
    if pages.is_null() || bytes < 16 {
        return no(ERROR_BAD_LENGTH);
    }
    for i in 0..bytes as usize / 16 {
        unsafe {
            let at = pages.add(2 * i).read_unaligned();
            let there = stretch(at).is_some_and(|(_, protection)| protection != 0);
            pages.add(2 * i + 1).write_unaligned(there as u64);
        }
    }
    1
}

/// The file behind an address, as a device path. There are no device paths
/// here; a module's file has a name through `GetModuleFileName`.
#[unsafe(no_mangle)]
pub extern "win64" fn K32GetMappedFileNameW(_process: Handle, _at: *const c_void, _into: *mut u16, _room: u32) -> u32 {
    no(ERROR_NOT_SUPPORTED) as u32
}

// ---- code a program makes ------------------------------------------------------

const SYS_FUNCTIONS: u64 = 87;

/// Describes functions the program compiled itself, so that a walk of the
/// stack - an exception, a crash report - can cross them. The entries must
/// be in order, and they and their descriptions above the base.
#[unsafe(no_mangle)]
pub extern "win64" fn RtlAddFunctionTable(table: *const c_void, count: u32, base: u64) -> u8 {
    (count != 0 && unsafe { call_five(SYS_FUNCTIONS, table as u64, count as u64, base, 0, 0) } != REFUSED) as u8
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlDeleteFunctionTable(table: *const c_void) -> u8 {
    (unsafe { call_five(SYS_FUNCTIONS, table as u64, 0, 0, 0, 0) } != REFUSED) as u8
}

/// The same for a table that will be filled in as the code is made:
/// `count` entries now and `most` in the end, for the code from `base` to
/// `end`. What stands for it is `*out`, here the table's own address.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlAddGrowableFunctionTable(
    out: *mut *const c_void, table: *const c_void, count: u32, most: u32, base: u64, end: u64,
) -> i32 {
    const STATUS_INVALID_PARAMETER: i32 = 0xC000_000D_u32 as i32;
    const STATUS_CONFLICTING_ADDRESSES: i32 = 0xC000_0018_u32 as i32;
    if out.is_null() || table.is_null() || count > most || end <= base || end == u64::MAX {
        return STATUS_INVALID_PARAMETER;
    }
    let made = unsafe { call_five(SYS_FUNCTIONS, table as u64, count as u64, base, end, most as u64) } != REFUSED;
    unsafe { out.write_unaligned(if made { table } else { core::ptr::null() }) };
    if made { 0 } else { STATUS_CONFLICTING_ADDRESSES }
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlGrowFunctionTable(table: *const c_void, count: u32) {
    unsafe { call_five(SYS_FUNCTIONS, table as u64, count as u64, 0, u64::MAX, 0) };
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlDeleteGrowableFunctionTable(table: *const c_void) {
    if !table.is_null() {
        RtlDeleteFunctionTable(table);
    }
}

// ---- the machine ---------------------------------------------------------------

/// Muninn starts from UEFI and nothing else.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFirmwareType(kind: *mut u32) -> i32 {
    const UEFI: u32 = 2;
    if kind.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { kind.write_unaligned(UEFI) };
    1
}

/// The firmware's own tables are not handed to programs.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemFirmwareTable(_provider: u32, _id: u32, _into: *mut c_void, _room: u32) -> u32 {
    no(ERROR_INVALID_FUNCTION) as u32
}

/// The edition of the Windows that `GetVersionEx` answers as: a
/// workstation, PRODUCT_PROFESSIONAL.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProductInfo(
    major: u32, _minor: u32, _sp_major: u32, _sp_minor: u32, kind: *mut u32,
) -> i32 {
    const PROFESSIONAL: u32 = 0x30;
    if kind.is_null() || major < 6 {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { kind.write_unaligned(PROFESSIONAL) };
    1
}

/// A request that the machine, or its screen, stay awake. Neither goes to
/// sleep by itself, so every request is already met. The handle is a real
/// one, an event nobody waits for, so that it closes as it should.
#[unsafe(no_mangle)]
pub extern "win64" fn PowerCreateRequest(context: *const c_void) -> Handle {
    if context.is_null() {
        no(ERROR_INVALID_PARAMETER);
        return HANDLE_INVALID as Handle;
    }
    let h = sync::CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
    if h.is_null() { HANDLE_INVALID as Handle } else { h }
}

fn power_request(request: Handle, kind: u32) -> i32 {
    if kind > 3 {
        no(ERROR_INVALID_PARAMETER)
    } else if !sync::is_open(request) {
        no(ERROR_INVALID_HANDLE)
    } else {
        1
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn PowerSetRequest(request: Handle, kind: u32) -> i32 { power_request(request, kind) }

#[unsafe(no_mangle)]
pub extern "win64" fn PowerClearRequest(request: Handle, kind: u32) -> i32 { power_request(request, kind) }

/// The same wish in its older form: what was asked for before is returned.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadExecutionState(flags: u32) -> u32 {
    const CONTINUOUS: u32 = 0x8000_0000;
    static STATE: AtomicU32 = AtomicU32::new(CONTINUOUS);
    if flags & !(CONTINUOUS | 0x47) != 0 {
        return 0;
    }
    if flags & CONTINUOUS != 0 {
        STATE.swap(flags, Ordering::Relaxed)
    } else {
        STATE.load(Ordering::Relaxed)
    }
}

// ---- the console and the ports -------------------------------------------------

/// Every program has the console from its start (`AttachConsole`).
#[unsafe(no_mangle)]
pub extern "win64" fn AllocConsole() -> i32 { no(ERROR_ACCESS_DENIED) }

/// And cannot let go of it.
#[unsafe(no_mangle)]
pub extern "win64" fn FreeConsole() -> i32 { no(ERROR_NOT_SUPPORTED) }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetConsoleDisplayMode(mode: *mut u32) -> i32 {
    if mode.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { mode.write_unaligned(0) };
    1
}

/// Serial ports: none, as the rest of the family says (wanted_by_putty.rs).
#[unsafe(no_mangle)]
pub extern "win64" fn ClearCommError(_port: Handle, _errors: *mut u32, _state: *mut c_void) -> i32 { no(ERROR_NOT_SUPPORTED) }
#[unsafe(no_mangle)]
pub extern "win64" fn EscapeCommFunction(_port: Handle, _what: u32) -> i32 { no(ERROR_NOT_SUPPORTED) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetCommModemStatus(_port: Handle, _status: *mut u32) -> i32 { no(ERROR_NOT_SUPPORTED) }
#[unsafe(no_mangle)]
pub extern "win64" fn PurgeComm(_port: Handle, _what: u32) -> i32 { no(ERROR_NOT_SUPPORTED) }

// ---- files ---------------------------------------------------------------------

/// A file's times, from its directory entry: created, last used, last
/// written. Zero for one the volume does not keep, which is what the call
/// says for that. The file is found again by the name it was opened by.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileTime(
    file: Handle, created: *mut u64, accessed: *mut u64, written: *mut u64,
) -> i32 {
    if files::file_access(file).is_none() {
        return no(ERROR_INVALID_HANDLE);
    }
    let Some((_, _, _, times)) = files::handle_name(file).and_then(files::file_info) else {
        return no(ERROR_NOT_SUPPORTED);
    };
    unsafe {
        for (into, t) in [(created, times[0]), (accessed, times[2]), (written, times[1])] {
            if !into.is_null() {
                into.write_unaligned(t);
            }
        }
    }
    1
}

/// The path a handle was opened by, in full: `\\?\C:\...`, or without the
/// drive if asked (VOLUME_NAME_NONE). The letters are as the opener wrote
/// them and not as the directory has them. The two forms that name the
/// volume by GUID or device are refused, there being neither.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFinalPathNameByHandleW(file: Handle, into: *mut u16, room: u32, flags: u32) -> u32 {
    const VOLUME_NAME_NONE: u32 = 4;
    if files::file_access(file).is_none() {
        return no(ERROR_INVALID_HANDLE) as u32;
    }
    let start: &[u8] = match flags & 7 {
        0 => b"\\\\?\\C:",
        VOLUME_NAME_NONE => b"",
        _ => return no(ERROR_NOT_SUPPORTED) as u32,
    };
    let Some(path) = files::handle_name(file) else { return no(ERROR_NOT_SUPPORTED) as u32 };
    let Some(mut full) = Scratch::<u16>::new(start.len() + path.len()) else {
        return no(ERROR_NOT_ENOUGH_MEMORY) as u32;
    };
    for (to, &b) in full.get_mut().iter_mut().zip(start) {
        *to = b as u16;
    }
    let n = start.len() + winpath::utf16_from_utf8(path, &mut full.get_mut()[start.len()..]);
    unsafe { give_wide(&full.get()[..n], into, room) }
}

/// No file here has a second, short name, and Windows' answer for one that
/// has none is its own name back.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetShortPathNameW(long: *const u16, into: *mut u16, room: u32) -> u32 {
    const NOTHING_THERE: u32 = u32::MAX;
    unsafe {
        if long.is_null() {
            return no(ERROR_INVALID_PARAMETER) as u32;
        }
        if files::GetFileAttributesW(long) == NOTHING_THERE {
            return 0;
        }
        give_wide(core::slice::from_raw_parts(long, wide_len(long)), into, room)
    }
}

/// The root of C:, where the system libraries are, as the narrow one says.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32 {
    unsafe { wanted_by_putty::answer_wide(wanted_by_putty::SYSTEM_ROOT, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTempFileNameA(path: *const u8, prefix: *const u8, unique: u32, into: *mut u8) -> u32 {
    if path.is_null() || into.is_null() {
        return no(ERROR_INVALID_PARAMETER) as u32;
    }
    let wide_path = match files::widen_ansi(path) {
        Ok((w, _)) => w,
        Err(e) => return no(e) as u32,
    };
    let mut wide_prefix = [0u16; 4];
    if !prefix.is_null() {
        for (i, c) in wide_prefix[..3].iter_mut().enumerate() {
            match unsafe { prefix.add(i).read() } {
                0 => break,
                b => *c = codepage::wide_from_ansi(b),
            }
        }
    }
    let mut name = [0u16; 260];
    unsafe {
        let n = wanted_by_dxvk::GetTempFileNameW(wide_path.get().as_ptr(), wide_prefix.as_ptr(), unique, name.as_mut_ptr());
        if n != 0 {
            for (i, &c) in name[..wlen(name.as_ptr(), 259) + 1].iter().enumerate() {
                into.add(i).write(codepage::ansi_from_wide(c).unwrap_or(b'?'));
            }
        }
        n
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindFirstFileExA(
    pattern: *const u8, _level: u32, into: *mut c_void, _op: u32, _filter: *mut c_void, _flags: u32,
) -> Handle {
    unsafe { files::FindFirstFileA(pattern, into as *mut _) }
}

/// A second name for one file, which exFAT and FAT32 have no way to write.
/// Windows says the same of them.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateHardLinkW(_link: *const u16, _to: *const u16, _security: *mut c_void) -> i32 {
    no(ERROR_INVALID_FUNCTION)
}

/// `LockFileEx` grants every lock, and this gives it back.
#[unsafe(no_mangle)]
pub extern "win64" fn UnlockFileEx(_file: Handle, _reserved: u32, _low: u32, _high: u32, _overlapped: *mut c_void) -> i32 { 1 }

/// The root of the volume a path is on: there is one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetVolumePathNameW(path: *const u16, into: *mut u16, room: u32) -> i32 {
    if path.is_null() || into.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    if unsafe { wanted_by_putty::answer_wide(b"C:\\", into, room) } != 3 {
        return no(ERROR_FILENAME_EXCED_RANGE);
    }
    1
}

/// Volumes have no GUIDs here, and no device names.
#[unsafe(no_mangle)]
pub extern "win64" fn GetVolumeNameForVolumeMountPointW(_mount: *const u16, _into: *mut u16, _room: u32) -> i32 { no(ERROR_NOT_SUPPORTED) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetVolumePathNamesForVolumeNameW(_volume: *const u16, _into: *mut u16, _room: u32, _needed: *mut u32) -> i32 { no(ERROR_NOT_SUPPORTED) }
#[unsafe(no_mangle)]
pub extern "win64" fn QueryDosDeviceW(_device: *const u16, _into: *mut u16, _room: u32) -> u32 { no(ERROR_FILE_NOT_FOUND) as u32 }

/// A value from an INI file: the text after `key=` under `[section]`,
/// quotes around it taken off, or the default. As much as fits is copied,
/// with its NUL, and how much is returned. Listing a file's sections or a
/// section's keys, which a null name asks for, is not done and gives the
/// default. A name without a directory means the Windows directory, which
/// cannot be written here and has none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPrivateProfileStringW(
    section: *const u16, key: *const u16, default: *const u16, into: *mut u16, room: u32, file: *const u16,
) -> u32 {
    if into.is_null() || room == 0 {
        return 0;
    }
    unsafe {
        let put = |text: &[u16]| {
            let n = text.len().min(room as usize - 1);
            core::ptr::copy_nonoverlapping(text.as_ptr(), into, n);
            into.add(n).write_unaligned(0);
            n as u32
        };
        if !section.is_null() && !key.is_null() && !file.is_null() {
            if let Some((text, n)) = whole_text(file) {
                let section = core::slice::from_raw_parts(section, wide_len(section));
                let key = core::slice::from_raw_parts(key, wide_len(key));
                if let Some(value) = ini_value(&text.get()[..n], section, key) {
                    return put(value);
                }
            }
        }
        set_error(ERROR_FILE_NOT_FOUND);
        if default.is_null() {
            return put(&[]);
        }
        let mut n = wide_len(default);
        while n > 0 && default.add(n - 1).read_unaligned() == b' ' as u16 {
            n -= 1;
        }
        put(core::slice::from_raw_parts(default, n))
    }
}

/// A text file in memory: UTF-16 if it begins by saying so, otherwise the
/// ANSI code page. At most a megabyte.
unsafe fn whole_text(name: *const u16) -> Option<(Scratch<u16>, usize)> {
    const MOST: i64 = 1 << 20;
    unsafe {
        let h = CreateFileW(name, 0x8000_0000, 7, core::ptr::null_mut(), 3, 0, core::ptr::null_mut());
        if h as u64 == HANDLE_INVALID {
            return None;
        }
        let mut size = 0i64;
        let mut read = 0u32;
        let mut bytes = None;
        if GetFileSizeEx(h, &mut size) != 0 && (1..=MOST).contains(&size) {
            bytes = Scratch::<u8>::new(size as usize);
            if let Some(b) = bytes.as_mut() {
                ReadFile(h, b.get_mut().as_mut_ptr() as *mut _, size as u32, &mut read, core::ptr::null_mut());
            }
        }
        CloseHandle(h);
        let bytes = bytes?;
        let bytes = &bytes.get()[..read as usize];
        let mut text = Scratch::<u16>::new(bytes.len())?;
        let n = if let [0xFF, 0xFE, rest @ ..] = bytes {
            for (to, pair) in text.get_mut().iter_mut().zip(rest.chunks_exact(2)) {
                *to = u16::from_le_bytes([pair[0], pair[1]]);
            }
            rest.len() / 2
        } else {
            for (to, &b) in text.get_mut().iter_mut().zip(bytes) {
                *to = codepage::wide_from_ansi(b);
            }
            bytes.len()
        };
        Some((text, n))
    }
}

fn trimmed(mut t: &[u16]) -> &[u16] {
    let blank = |c: u16| c <= b' ' as u16;
    while let [first, rest @ ..] = t {
        if !blank(*first) {
            break;
        }
        t = rest;
    }
    while let [rest @ .., last] = t {
        if !blank(*last) {
            break;
        }
        t = rest;
    }
    t
}

fn same_word(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| winpath::upcase(x as u32) == winpath::upcase(y as u32))
}

fn ini_value<'a>(text: &'a [u16], section: &[u16], key: &[u16]) -> Option<&'a [u16]> {
    let mut inside = false;
    for line in text.split(|&c| c == b'\n' as u16 || c == b'\r' as u16) {
        let line = trimmed(line);
        if let [first, rest @ ..] = line {
            if *first == b'[' as u16 {
                let end = rest.iter().position(|&c| c == b']' as u16).unwrap_or(rest.len());
                if inside {
                    return None;
                }
                inside = same_word(trimmed(&rest[..end]), trimmed(section));
                continue;
            }
        }
        if !inside {
            continue;
        }
        let Some(eq) = line.iter().position(|&c| c == b'=' as u16) else { continue };
        if same_word(trimmed(&line[..eq]), trimmed(key)) {
            let value = trimmed(&line[eq + 1..]);
            if let [open, inner @ .., close] = value {
                if open == close && (*open == b'"' as u16 || *open == b'\'' as u16) {
                    return Some(inner);
                }
            }
            return Some(value);
        }
    }
    None
}

// ---- time ----------------------------------------------------------------------

/// A universal time as the machine's zone shows it
/// (`GetTimeZoneInformation`): the zone's bias at that moment taken off.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FileTimeToLocalFileTime(utc: *const u64, local: *mut u64) -> i32 {
    unsafe {
        if utc.is_null() || local.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let at = utc.read_unaligned();
        let bias = match wanted_by_putty::machine_zone() {
            Some(z) => wanted_by_unity::period(z.as_ptr(), at).0,
            None => 0,
        };
        let shown = at as i64 - bias * 600_000_000;
        if shown < 0 {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        local.write_unaligned(shown as u64);
        1
    }
}

// ---- resources -----------------------------------------------------------------

/// A resource's type or name as a program gives it: a number where a
/// pointer would be, or text.
pub(super) enum Named<'a> {
    Id(u16),
    Text(&'a [u16]),
}

pub(super) unsafe fn named<'a>(p: *const u16) -> Named<'a> {
    if p as usize <= 0xFFFF {
        return Named::Id(p as usize as u16);
    }
    let text = unsafe { core::slice::from_raw_parts(p, wide_len(p)) };
    // "#123" is the number 123.
    if let [hash, digits @ ..] = text {
        if *hash == b'#' as u16 {
            let n = digits.iter().take_while(|c| (0x30..0x3A).contains(*c))
                .fold(0u32, |n, &c| (n * 10 + c as u32 - 0x30).min(0x1_0000));
            return Named::Id(n as u16);
        }
    }
    Named::Text(text)
}

/// The entries of one level of the resource tree, named ones first: what
/// each is called - the text's place in the section, or a number - and
/// what it leads to.
pub(super) unsafe fn level(root: *const u8, at: *const u8) -> impl Iterator<Item = (u32, u32)> {
    let count = unsafe { u16_at(at, 12) as usize + u16_at(at, 14) as usize };
    let _ = root;
    (0..count).map(move |i| unsafe { (u32_at(at, 16 + 8 * i), u32_at(at, 20 + 8 * i)) })
}

pub(super) const DEEPER: u32 = 0x8000_0000;

unsafe fn is_called(root: *const u8, entry: u32, want: &Named) -> bool {
    match want {
        Named::Id(id) => entry == *id as u32,
        Named::Text(text) => {
            entry & DEEPER != 0 && unsafe {
                let s = root.add((entry & !DEEPER) as usize);
                u16_at(s, 0) as usize == text.len()
                    && text.iter().enumerate().all(|(i, &c)| {
                        winpath::upcase(u16_at(s, 2 + 2 * i) as u32) == winpath::upcase(c as u32)
                    })
            }
        }
    }
}

/// The table under an entry of that name, if there is one.
pub(super) unsafe fn under(root: *const u8, at: *const u8, want: &Named) -> Option<*const u8> {
    unsafe {
        level(root, at)
            .find(|&(name, to)| to & DEEPER != 0 && is_called(root, name, want))
            .map(|(_, to)| root.add((to & !DEEPER) as usize))
    }
}

/// As `FindResourceA`: the leaf for the first language there is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindResourceW(module: Handle, name: *const u16, kind: *const u16) -> Handle {
    let found = unsafe {
        wanted_by_putty::resource_root(wanted_by_putty::module_base(module)).and_then(|(root, _)| {
            let names = under(root, root, &named(kind))?;
            let languages = under(root, names, &named(name))?;
            level(root, languages).find(|&(_, to)| to & DEEPER == 0).map(|(_, to)| root.add(to as usize))
        })
    };
    match found {
        Some(leaf) => leaf as Handle,
        None => {
            set_error(ERROR_RESOURCE_TYPE_NOT_FOUND);
            core::ptr::null_mut()
        }
    }
}

/// Calls back with each name of a type until told to stop. FALSE if it was
/// told to, or if there are none of that type.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumResourceNamesW(
    module: Handle, kind: *const u16,
    each: unsafe extern "win64" fn(Handle, *const u16, *const u16, isize) -> i32, param: isize,
) -> i32 {
    const LONGEST: usize = 260;
    const ERROR_RESOURCE_ENUM_USER_STOP: u32 = 15106;
    unsafe {
        let names = wanted_by_putty::resource_root(wanted_by_putty::module_base(module))
            .and_then(|(root, _)| under(root, root, &named(kind)).map(|n| (root, n)));
        let Some((root, names)) = names else { return no(ERROR_RESOURCE_TYPE_NOT_FOUND) };
        for (name, _) in level(root, names) {
            let mut text = [0u16; LONGEST];
            let given = if name & DEEPER == 0 {
                name as usize as *const u16
            } else {
                let s = root.add((name & !DEEPER) as usize);
                let n = (u16_at(s, 0) as usize).min(LONGEST - 1);
                for (i, c) in text[..n].iter_mut().enumerate() {
                    *c = u16_at(s, 2 + 2 * i);
                }
                text.as_ptr()
            };
            if each(module, kind, given, param) == 0 {
                return no(ERROR_RESOURCE_ENUM_USER_STOP);
            }
        }
    }
    1
}

// ---- languages and text --------------------------------------------------------

const LANG_US: u16 = 0x0409;

#[unsafe(no_mangle)]
pub extern "win64" fn GetUserDefaultLangID() -> u16 { LANG_US }

#[unsafe(no_mangle)]
pub extern "win64" fn GetUserDefaultUILanguage() -> u16 { LANG_US }

/// The languages to show text in, best first: "en-US", or its number if
/// asked for that way. A list of strings ended by an empty one.
unsafe fn languages(flags: u32, count: *mut u32, into: *mut u16, room: *mut u32) -> i32 {
    const BY_ID: u32 = 4;
    let text: &[u8] = if flags & BY_ID != 0 { b"0409\0\0" } else { b"en-US\0\0" };
    if count.is_null() || room.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let had = room.read_unaligned();
        room.write_unaligned(text.len() as u32);
        count.write_unaligned(1);
        if into.is_null() {
            // Asking how much room it takes, with none offered.
            return if had == 0 { 1 } else { no(ERROR_INVALID_PARAMETER) };
        }
        if had < text.len() as u32 {
            return no(ERROR_INSUFFICIENT_BUFFER);
        }
        for (i, &b) in text.iter().enumerate() {
            into.add(i).write_unaligned(b as u16);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, into: *mut u16, room: *mut u32) -> i32 {
    unsafe { languages(flags, count, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetThreadPreferredUILanguages(flags: u32, count: *mut u32, into: *mut u16, room: *mut u32) -> i32 {
    unsafe { languages(flags, count, into, room) }
}

const GEO_UNITED_STATES: i32 = 244;

/// The country, which goes with the locale.
#[unsafe(no_mangle)]
pub extern "win64" fn GetUserGeoID(class: u32) -> i32 {
    const NATION: u32 = 16;
    if class == NATION { GEO_UNITED_STATES } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetGeoInfoW(place: i32, what: u32, into: *mut u16, room: i32, _language: u16) -> i32 {
    if place != GEO_UNITED_STATES {
        return no(ERROR_INVALID_PARAMETER);
    }
    let text: &[u8] = match what {
        1 => b"244",
        4 => b"US",
        5 => b"USA",
        8 => b"United States",
        9 => b"United States of America",
        _ => return no(ERROR_INVALID_FLAGS),
    };
    let need = text.len() as i32 + 1;
    if room == 0 {
        return need;
    }
    if into.is_null() || room < need {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { wanted_by_putty::answer_wide(text, into, room as u32) };
    need
}

/// By the numbers of the characters and nothing else, in capitals if
/// asked. CSTR_LESS_THAN, _EQUAL and _GREATER_THAN are
/// 1, 2 and 3.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CompareStringOrdinal(
    a: *const u16, a_len: i32, b: *const u16, b_len: i32, ignore_case: i32,
) -> i32 {
    if a.is_null() || b.is_null() || a_len < -1 || b_len < -1 {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let text = |s: *const u16, n: i32| {
            core::slice::from_raw_parts(s, if n < 0 { wide_len(s) } else { n as usize })
        };
        let fold = |&c: &u16| if ignore_case != 0 { codepage::upper(c) } else { c };
        let order = text(a, a_len).iter().map(fold).cmp(text(b, b_len).iter().map(fold));
        order as i32 + 2
    }
}

/// `lstrcmp`'s three: the locale's order, less, equal or greater as -1, 0
/// and 1. A null string sorts before any other.
unsafe fn in_order(a: *const u16, b: *const u16, flags: u32) -> i32 {
    match (a.is_null(), b.is_null()) {
        (true, true) => 0,
        (true, false) => -1,
        (false, true) => 1,
        _ => unsafe { convert::CompareStringW(LANG_US as u32, flags, a, -1, b, -1) - 2 },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn lstrcmpW(a: *const u16, b: *const u16) -> i32 { unsafe { in_order(a, b, 0) } }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn lstrcmpiW(a: *const u16, b: *const u16) -> i32 { unsafe { in_order(a, b, 1) } }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn lstrcmpiA(a: *const u8, b: *const u8) -> i32 {
    match (a.is_null(), b.is_null()) {
        (true, true) => 0,
        (true, false) => -1,
        (false, true) => 1,
        _ => {
            let mut i = 0;
            loop {
                let of = |s: *const u8| codepage::lower(codepage::wide_from_ansi(unsafe { s.add(i).read() }));
                let (x, y) = (of(a), of(b));
                if x != y {
                    return if x < y { -1 } else { 1 };
                }
                if x == 0 {
                    return 0;
                }
                i += 1;
            }
        }
    }
}

/// Digits of other scripts as ASCII ones, which is MAP_FOLDDIGITS. The
/// other foldings need tables that are not here, and are refused.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FoldStringW(flags: u32, src: *const u16, n: i32, into: *mut u16, room: i32) -> i32 {
    const FOLD_DIGITS: u32 = 0x80;
    /// Where each script's zero is; its other nine follow.
    const ZEROS: [u16; 21] = [
        0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6,
        0x0D66, 0x0E50, 0x0ED0, 0x0F20, 0x1040, 0x17E0, 0x1810, 0x1946, 0x19D0, 0xFF10,
    ];
    if src.is_null() || n == 0 || n < -1 {
        return no(ERROR_INVALID_PARAMETER);
    }
    if flags != FOLD_DIGITS {
        return no(ERROR_INVALID_FLAGS);
    }
    unsafe {
        let n = if n < 0 { wide_len(src) + 1 } else { n as usize };
        if room == 0 {
            return n as i32;
        }
        if into.is_null() || (room as usize) < n {
            return no(ERROR_INSUFFICIENT_BUFFER);
        }
        for i in 0..n {
            let c = src.add(i).read_unaligned();
            let digit = ZEROS.iter().find(|&&z| (z..z + 10).contains(&c)).map(|z| c - z + b'0' as u16);
            into.add(i).write_unaligned(digit.unwrap_or(c));
        }
        n as i32
    }
}

// ---- numbers and money as text -------------------------------------------------

/// How a number is to look: NUMBERFMT and CURRENCYFMT, or the locale's.
struct Look<'a> {
    decimals: usize,
    leading_zero: bool,
    grouping: u32,
    point: &'a [u16],
    comma: &'a [u16],
    /// The number at `n`, the currency sign at `$`.
    pattern: &'a [u8],
    symbol: &'a [u16],
}

const NEGATIVE_NUMBERS: [&[u8]; 5] = [b"(n)", b"-n", b"- n", b"n-", b"n -"];
const POSITIVE_MONEY: [&[u8]; 4] = [b"$n", b"n$", b"$ n", b"n $"];
const NEGATIVE_MONEY: [&[u8]; 16] = [
    b"($n)", b"-$n", b"$-n", b"$n-", b"(n$)", b"-n$", b"n-$", b"n$-",
    b"-n $", b"-$ n", b"n $-", b"$ n-", b"$ -n", b"n- $", b"($ n)", b"(n $)",
];
const MOST_DECIMALS: usize = 9;

unsafe fn spelled<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(p, wide_len(p)) } }
}

/// Splits "-1234.5" into its sign and its digits either side of the point.
/// None for anything else.
fn number_parts(text: &[u16]) -> Option<(bool, &[u16], &[u16])> {
    let (negative, text) = match text {
        [m, rest @ ..] if *m == b'-' as u16 => (true, rest),
        _ => (false, text),
    };
    let at = text.iter().position(|&c| c == b'.' as u16);
    let (whole, part) = match at {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => (text, &text[text.len()..]),
    };
    let digits = |t: &[u16]| t.iter().all(|c| (0x30..0x3A).contains(c));
    (digits(whole) && digits(part) && whole.len() + part.len() > 0).then_some((negative, whole, part))
}

/// Writes a number as `look` says, or says how much room it takes.
unsafe fn written_out(
    whole: &[u16], part: &[u16], look: &Look, into: *mut u16, room: i32,
) -> i32 {
    let zero = b'0' as u16;
    let whole = &whole[whole.iter().position(|&c| c != zero).unwrap_or(whole.len())..];
    // The digits kept, a place in front for what rounding may carry into.
    let kept = whole.len() + look.decimals;
    let Some(mut digits) = Scratch::<u16>::new(kept + 1) else { return no(ERROR_NOT_ENOUGH_MEMORY) };
    let digits = digits.get_mut();
    digits[0] = zero;
    for i in 0..kept {
        digits[i + 1] = if i < whole.len() { whole[i] } else { part.get(i - whole.len()).copied().unwrap_or(zero) };
    }
    if part.get(look.decimals).is_some_and(|&c| c >= b'5' as u16) {
        for d in digits.iter_mut().rev() {
            if *d == b'9' as u16 {
                *d = zero;
            } else {
                *d += 1;
                break;
            }
        }
    }
    let first = if digits[0] == zero { 1 } else { 0 };
    let (whole, part) = digits[first..].split_at(kept + 1 - first - look.decimals);

    let mut n = 0usize;
    let mut put = |c: u16| {
        if !into.is_null() && n < room as usize {
            unsafe { into.add(n).write_unaligned(c) };
        }
        n += 1;
    };
    for &p in look.pattern {
        match p {
            b'$' => look.symbol.iter().for_each(|&c| put(c)),
            b'n' => {
                if whole.is_empty() && look.leading_zero {
                    put(zero);
                }
                for (i, &d) in whole.iter().enumerate() {
                    put(d);
                    let left = whole.len() - 1 - i;
                    if left > 0 && group_ends(look.grouping, left) {
                        look.comma.iter().for_each(|&c| put(c));
                    }
                }
                if look.decimals > 0 {
                    look.point.iter().for_each(|&c| put(c));
                    part.iter().for_each(|&c| put(c));
                }
            }
            c => put(c as u16),
        }
    }
    put(0);
    if room != 0 && n > room as usize {
        return no(ERROR_INSUFFICIENT_BUFFER);
    }
    n as i32
}

/// Whether a separator goes where `left` digits remain. Grouping is the
/// group sizes as decimal digits, right to left - 3 for thousands, 32 for
/// India's - the last repeating.
fn group_ends(grouping: u32, left: usize) -> bool {
    let mut sizes = [0usize; 10];
    let (mut n, mut g) = (0, grouping);
    while g > 0 {
        sizes[n] = g as usize % 10;
        n += 1;
        g /= 10;
    }
    let sizes = &mut sizes[..n];
    sizes.reverse();
    let Some(&last) = sizes.last() else { return false };
    let mut at = 0;
    for &s in sizes.iter() {
        at += s;
        if at >= left {
            return s != 0 && at == left;
        }
    }
    last != 0 && (left - at) % last == 0
}

const COMMA: [u16; 1] = [b',' as u16];
const POINT: [u16; 1] = [b'.' as u16];
const DOLLAR: [u16; 1] = [b'$' as u16];

unsafe fn formatted(
    locale: *const u16, flags: u32, value: *const u16, format: *const u8, into: *mut u16, room: i32, money: bool,
) -> i32 {
    unsafe {
        if value.is_null() || wanted_by_unity::locale_named(locale).is_none() || room < 0
            || (into.is_null() && room != 0) || (!format.is_null() && flags & 0x7FFF_FFFF != 0)
        {
            return no(ERROR_INVALID_PARAMETER);
        }
        let Some((negative, whole, part)) = number_parts(spelled(value)) else {
            return no(ERROR_INVALID_PARAMETER);
        };
        let mut look = Look {
            decimals: 2, leading_zero: true, grouping: 3, point: &POINT, comma: &COMMA,
            pattern: b"n", symbol: &DOLLAR,
        };
        let (mut below, mut above) = (if money { 0 } else { 1 }, 0);
        if !format.is_null() {
            let text = |at: usize| spelled((format.add(at) as *const *const u16).read_unaligned());
            look.decimals = u32_at(format, 0) as usize;
            look.leading_zero = u32_at(format, 4) != 0;
            look.grouping = u32_at(format, 8);
            look.point = text(16);
            look.comma = text(24);
            below = u32_at(format, 32) as usize;
            if money {
                above = u32_at(format, 36) as usize;
                look.symbol = text(40);
            }
        }
        // A number that rounds to nothing is not negative.
        let kept = &part[..part.len().min(look.decimals)];
        let rounds_up = part.get(look.decimals).is_some_and(|&c| c >= b'5' as u16);
        let nothing = !rounds_up && whole.iter().chain(kept).all(|&c| c == b'0' as u16);
        let patterns = match (money, negative && !nothing) {
            (false, false) => Some(&b"n"[..]),
            (false, true) => NEGATIVE_NUMBERS.get(below).copied(),
            (true, false) => POSITIVE_MONEY.get(above).copied(),
            (true, true) => NEGATIVE_MONEY.get(below).copied(),
        };
        match patterns {
            Some(p) if look.decimals <= MOST_DECIMALS => look.pattern = p,
            _ => return no(ERROR_INVALID_PARAMETER),
        }
        written_out(whole, part, &look, into, room)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNumberFormatEx(
    locale: *const u16, flags: u32, value: *const u16, format: *const u8, into: *mut u16, room: i32,
) -> i32 {
    unsafe { formatted(locale, flags, value, format, into, room, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrencyFormatEx(
    locale: *const u16, flags: u32, value: *const u16, format: *const u8, into: *mut u16, room: i32,
) -> i32 {
    unsafe { formatted(locale, flags, value, format, into, room, true) }
}

// ---- waits that call back ------------------------------------------------------

/// The thread pool's waits in their older form: the callback is called
/// each time the object is signalled, or the time passes, until it is
/// unregistered - or once, if asked.
#[repr(C)]
struct Registered {
    wait: *mut threadpool::Object,
    object: Handle,
    callback: unsafe extern "win64" fn(*mut c_void, u8),
    context: *mut c_void,
    ms: u32,
    once: bool,
    stopped: AtomicU32,
    /// Callbacks being run now.
    running: AtomicU32,
    /// The event to set when the last callback is over, if any.
    tell: AtomicUsize,
}

const INFINITE: u32 = u32::MAX;

unsafe fn arm_registered(r: &Registered) {
    let due = -(r.ms as i64 * 10_000);
    let timeout = if r.ms == INFINITE { core::ptr::null() } else { &due as *const i64 };
    unsafe { threadpool::SetThreadpoolWait(r.wait, r.object, timeout) };
}

unsafe extern "win64" fn registered_ready(_instance: *mut c_void, r: *const Registered, _wait: *mut c_void, result: u32) {
    const TIMED_OUT: u32 = 0x102;
    unsafe {
        let r = &*r;
        r.running.fetch_add(1, Ordering::AcqRel);
        if r.stopped.load(Ordering::Acquire) == 0 {
            (r.callback)(r.context, (result == TIMED_OUT) as u8);
            if !r.once && r.stopped.load(Ordering::Acquire) == 0 {
                arm_registered(r);
            }
        }
        r.running.fetch_sub(1, Ordering::AcqRel);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterWaitForSingleObject(
    out: *mut Handle, object: Handle, callback: Option<unsafe extern "win64" fn(*mut c_void, u8)>,
    context: *mut c_void, ms: u32, flags: u32,
) -> i32 {
    const ONLY_ONCE: u32 = 8;
    let Some(callback) = callback else { return no(ERROR_INVALID_PARAMETER) };
    if out.is_null() || object.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    let r = heap_alloc(core::mem::size_of::<Registered>()) as *mut Registered;
    if r.is_null() {
        return no(ERROR_NOT_ENOUGH_MEMORY);
    }
    unsafe {
        let wait = threadpool::CreateThreadpoolWait(registered_ready as usize, r as usize, core::ptr::null());
        if wait.is_null() {
            heap_free(r as *mut u8);
            return 0;
        }
        r.write(Registered {
            wait, object, callback, context, ms,
            once: flags & ONLY_ONCE != 0,
            stopped: AtomicU32::new(0),
            running: AtomicU32::new(0),
            tell: AtomicUsize::new(0),
        });
        // Before it can fire: the callback may look for it.
        out.write_unaligned(r as Handle);
        arm_registered(&*r);
    }
    1
}

/// Ends a registration already marked stopped. Whatever is running when
/// this begins may still arm the wait once more on its way out, so it is
/// disarmed after that is over and waited for again.
unsafe fn end_registered(r: *mut Registered) {
    unsafe {
        let (wait, tell) = ((*r).wait, (*r).tell.load(Ordering::Acquire));
        threadpool::WaitForThreadpoolWaitCallbacks(wait, 1);
        threadpool::SetThreadpoolWait(wait, core::ptr::null_mut(), core::ptr::null());
        threadpool::WaitForThreadpoolWaitCallbacks(wait, 1);
        threadpool::CloseThreadpoolWait(wait);
        heap_free(r as *mut u8);
        if tell != 0 {
            sync::SetEvent(tell as Handle);
        }
    }
}

unsafe extern "win64" fn end_registered_later(_instance: *mut c_void, r: *mut Registered) {
    unsafe { end_registered(r) };
}

/// Stops a registration. With INVALID_HANDLE_VALUE, not back until its
/// callbacks are over. Otherwise back at once - it may be called from the
/// callback itself - with ERROR_IO_PENDING if one is running, and the
/// event given, if one is, set when the last is over.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterWaitEx(registration: Handle, tell: Handle) -> i32 {
    let r = registration as *mut Registered;
    if r.is_null() {
        return no(ERROR_INVALID_HANDLE);
    }
    unsafe {
        let wait_here = tell as u64 == HANDLE_INVALID;
        if !wait_here {
            (*r).tell.store(tell as usize, Ordering::Release);
        }
        if (*r).stopped.swap(1, Ordering::AcqRel) != 0 {
            return no(ERROR_INVALID_HANDLE);
        }
        threadpool::SetThreadpoolWait((*r).wait, core::ptr::null_mut(), core::ptr::null());
        if wait_here {
            end_registered(r);
            return 1;
        }
        let busy = (*r).running.load(Ordering::Acquire) != 0;
        if threadpool::TrySubmitThreadpoolCallback(end_registered_later as usize, r as usize, core::ptr::null()) == 0 {
            return 0;
        }
        if busy { no(ERROR_IO_PENDING) } else { 1 }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterWait(registration: Handle) -> i32 {
    unsafe { UnregisterWaitEx(registration, core::ptr::null_mut()) }
}

/// Time since the start, without any the machine slept through, which it
/// does not: in hundreds of nanoseconds.
fn unbiased() -> u64 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) } as u128 * 10_000_000 / clock_hz().max(1) as u128) as u64
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32 {
    if time.is_null() {
        return no(ERROR_INVALID_PARAMETER);
    }
    unsafe { time.write_unaligned(unbiased()) };
    1
}

/// The same: the other is as fine here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryUnbiasedInterruptTimePrecise(time: *mut u64) {
    unsafe { time.write_unaligned(unbiased()) };
}

/// Time since the start with what the machine slept through, which is
/// none: the same count.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryInterruptTimePrecise(time: *mut u64) {
    unsafe { time.write_unaligned(unbiased()) };
}

// ---- the multimedia timer ------------------------------------------------------
//
// Windows keeps these five in kernel32 (the API set
// `api-ms-win-mm-time-l1-1` names it) and winmm's are forwards to them,
// here as there. The answers below are Windows 11's, asked of it.

const TIMERR_NOERROR: u32 = 0;
const TIMERR_NOCANDO: u32 = 97;
const TIMERR_STRUCT: u32 = 129;

/// Milliseconds since boot, from `GetTickCount64`'s clock and not a
/// second one: anti-cheat code compares a game's time against the
/// system's clocks and reads any drift between them as a speed hack
/// (design/MNM-GAPS.md, section 6). It wraps at 2^32 ms, as Windows' does.
#[unsafe(no_mangle)]
pub extern "win64" fn timeGetTime() -> u32 {
    wanted_by_dxvk::GetTickCount64() as u32
}

/// The same as an MMTIME: its kind, TIME_MS, and the milliseconds. The
/// third word of the twelve is left as it was.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn timeGetSystemTime(time: *mut u32, size: u32) -> u32 {
    const TIME_MS: u32 = 1;
    if time.is_null() || size < 12 {
        return TIMERR_STRUCT;
    }
    unsafe {
        time.write_unaligned(TIME_MS);
        time.add(1).write_unaligned(timeGetTime());
    }
    TIMERR_NOERROR
}

/// The periods a program may ask for: 1 ms to 1,000,000 ms.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn timeGetDevCaps(caps: *mut u32, size: u32) -> u32 {
    if caps.is_null() || size < 8 {
        return TIMERR_NOCANDO;
    }
    unsafe {
        caps.write_unaligned(1);
        caps.add(1).write_unaligned(1_000_000);
    }
    TIMERR_NOERROR
}

/// The longest period Windows keeps count of. Its timer runs every
/// 15.6 ms when nobody has asked for better, so a longer one asks for
/// nothing: it is accepted and not counted, whatever its size.
const COUNTED: usize = 15;
static BEGUN: [AtomicU32; COUNTED] = [const { AtomicU32::new(0) }; COUNTED];

/// Asks Windows to run its timer interrupt faster. There is no periodic
/// tick here to speed up: each wake-up is set at its own deadline, so
/// every period is already as fine as it gets. What is real is the
/// bookkeeping a caller can see, in `timeEndPeriod`.
#[unsafe(no_mangle)]
pub extern "win64" fn timeBeginPeriod(period: u32) -> u32 {
    if period == 0 {
        return TIMERR_NOCANDO;
    }
    if let Some(count) = BEGUN.get(period as usize - 1) {
        count.fetch_add(1, Ordering::Relaxed);
    }
    TIMERR_NOERROR
}

/// Ends one `timeBeginPeriod` of the same period, and is refused when
/// there is none left to end.
#[unsafe(no_mangle)]
pub extern "win64" fn timeEndPeriod(period: u32) -> u32 {
    if period == 0 {
        return TIMERR_NOCANDO;
    }
    if let Some(count) = BEGUN.get(period as usize - 1) {
        let ended = count.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
        if ended.is_err() {
            return TIMERR_NOCANDO;
        }
    }
    TIMERR_NOERROR
}
