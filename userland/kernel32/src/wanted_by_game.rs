//! What Monsters & Memories' IL2CPP runtime (GameAssembly.dll) and
//! DirectStorage (dstoragecore.dll) import from kernel32 and ntdll that
//! was not here, read off their import tables on 2026-12-23, and the
//! cheap ones they look up by name at run time.
//!
//! - The process's module list, psapi's functions as kernelbase exports
//!   them (`K32EnumProcessModules` and its neighbours): the program, then
//!   every library the kernel placed, each a real image in memory whose
//!   headers say how big it is and where it starts. The shim itself is
//!   not in the list - it is not a PE image, and a crash reporter that
//!   walked its headers would find none - but asked about by its own
//!   handle it answers.
//! - Time zones: UTC, the only zone this system has, consistently with
//!   `GetTimeZoneInformation`.
//! - `GetVersion`, packed from the same 10.0.19045 `GetVersionExW`
//!   reports.
//! - `GetSystemTimes`: the kernel keeps no account of idle and busy
//!   time, so this refuses rather than inventing figures a CPU meter
//!   would divide.
//! - The counted strings of ntdll (`RtlInitAnsiString` and the rest).
//! - `ApiSetQueryApiSetPresence`, from the kernel's API set table
//!   (kernel/src/apiset.rs) - the same one the loader substitutes from.

use super::*;
use tasks::is_this_process;

const SYS_LIBRARY: u64 = 51;

// ---- modules ----------------------------------------------------------------

unsafe extern "C" {
    static __shim_table: u8;
    static __shim_end: u8;
}

/// The `i`th module: 0 is the program, then the libraries in the order
/// the kernel placed them. Its base, and its file name in `name`.
pub(super) fn module_at(i: usize, name: &mut [u8; 260]) -> Option<(u64, usize)> {
    if i == 0 {
        let mut wide = [0u16; 260];
        let n = unsafe { GetModuleFileNameW(core::ptr::null_mut(), wide.as_mut_ptr(), 260) } as usize;
        let start = wide[..n].iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |k| k + 1);
        let mut len = 0;
        for &c in &wide[start..n] {
            name[len] = if c < 0x80 { c as u8 } else { b'?' };
            len += 1;
        }
        return Some((IMAGE_BASE.load(Ordering::Relaxed) as u64, len));
    }
    let base = unsafe { call_four(SYS_LIBRARY, 7, (i - 1) as u64, name.as_mut_ptr() as u64, 260) };
    if base == 0 {
        return None;
    }
    let len = name.iter().position(|&b| b == 0).unwrap_or(259);
    Some((base, len))
}

/// Which entry of the list a module handle is, by base. The program for
/// null.
fn module_index(module: Handle) -> Option<(u64, usize, [u8; 260])> {
    let want = if module.is_null() { IMAGE_BASE.load(Ordering::Relaxed) as u64 } else { module as u64 };
    let mut name = [0u8; 260];
    let mut i = 0;
    while let Some((base, len)) = module_at(i, &mut name) {
        if base == want {
            return Some((base, len, name));
        }
        name = [0u8; 260];
        i += 1;
    }
    None
}

/// An image's size and entry point, from its own headers.
pub(super) fn image_extent(base: u64) -> (u32, u64) {
    unsafe {
        let b = base as *const u8;
        if (b as *const u16).read_unaligned() != 0x5A4D {
            return (0, 0);
        }
        let pe = (b.add(0x3C) as *const u32).read_unaligned() as usize;
        let opt = b.add(pe + 24);
        let entry = (opt.add(16) as *const u32).read_unaligned() as u64;
        let size = (opt.add(56) as *const u32).read_unaligned();
        (size, if entry == 0 { 0 } else { base + entry })
    }
}

fn shim_extent() -> (u64, u32) {
    let start = (&raw const __shim_table) as u64;
    let end = (&raw const __shim_end) as u64;
    (start, (end - start) as u32)
}

/// `K32EnumProcessModules`: every module's handle, the program first;
/// `needed` says how many bytes the whole list takes, whether or not it
/// fitted.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32EnumProcessModules(
    process: Handle, modules: *mut Handle, room: u32, needed: *mut u32,
) -> i32 {
    if !is_this_process(process) {
        set_error(ERROR_ACCESS_DENIED);
        return 0;
    }
    if needed.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let fits = room as usize / 8;
    let mut name = [0u8; 260];
    let mut i = 0usize;
    while let Some((base, _)) = module_at(i, &mut name) {
        if i < fits && !modules.is_null() {
            unsafe { modules.add(i).write_unaligned(base as Handle) };
        }
        i += 1;
    }
    unsafe { needed.write_unaligned((i * 8) as u32) };
    1
}

/// `K32EnumProcessModulesEx`: the same - every module here is 64-bit, so
/// each filter (LIST_MODULES_32BIT aside, which is none of them) is the
/// whole list.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32EnumProcessModulesEx(
    process: Handle, modules: *mut Handle, room: u32, needed: *mut u32, filter: u32,
) -> i32 {
    match filter {
        1 => {
            // LIST_MODULES_32BIT: none.
            if needed.is_null() {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            unsafe { needed.write_unaligned(0) };
            1
        }
        0 | 2 | 3 => unsafe { K32EnumProcessModules(process, modules, room, needed) },
        _ => {
            set_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

/// `K32GetModuleInformation`: base, size and entry point (`MODULEINFO`).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32GetModuleInformation(
    process: Handle, module: Handle, info: *mut u8, size: u32,
) -> i32 {
    if !is_this_process(process) {
        set_error(ERROR_ACCESS_DENIED);
        return 0;
    }
    if info.is_null() || size < 24 {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let (base, extent, entry) = if wanted_by_putty::is_the_shim(module) {
        // kernelbase's headers are further into the same image, which is
        // that much shorter seen from them.
        let (b, s) = shim_extent();
        let into = module as u64 - b;
        (module as u64, s - into as u32, 0)
    } else {
        let Some((base, _, _)) = module_index(module) else {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        let (s, e) = image_extent(base);
        (base, s, e)
    };
    unsafe {
        (info as *mut u64).write_unaligned(base);
        (info.add(8) as *mut u32).write_unaligned(extent);
        (info.add(12) as *mut u32).write_unaligned(0);
        (info.add(16) as *mut u64).write_unaligned(entry);
    }
    1
}

/// A module's name, or its full path: the program's as `GetModuleFileNameW`
/// gives it; a library's as the directory it was loaded from - beside the
/// program if the file is there, which is where the kernel looks first,
/// otherwise the system directory - and its name.
fn module_text(module: Handle, full: bool, out: &mut [u16; 520]) -> Option<usize> {
    // The full name is GetModuleFileName's, the one the loader recorded,
    // so the two calls name a module the same way. It was rebuilt here -
    // beside the program if a file of that name was there, otherwise a
    // `C:\Windows\System32` this system does not have.
    if full {
        let (path, n) = crate::files::module_file(module).ok()?;
        let n = n.min(out.len());
        out[..n].copy_from_slice(&path.get()[..n]);
        return Some(n);
    }
    if wanted_by_putty::is_the_shim(module) {
        let name: &[u8] = if module == wanted_by_putty::KERNELBASE_HANDLE { b"KERNELBASE.dll" } else { b"kernel32.dll" };
        for (i, &b) in name.iter().enumerate() {
            out[i] = b as u16;
        }
        return Some(name.len());
    }
    let (base, len, name) = module_index(module)?;
    if base == IMAGE_BASE.load(Ordering::Relaxed) as u64 {
        let mut wide = [0u16; 520];
        let n = unsafe { GetModuleFileNameW(core::ptr::null_mut(), wide.as_mut_ptr(), 520) } as usize;
        let start = wide[..n].iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |k| k + 1);
        out[..n - start].copy_from_slice(&wide[start..n]);
        return Some(n - start);
    }
    for (i, &b) in name[..len].iter().enumerate() {
        out[i] = b as u16;
    }
    Some(len)
}

/// psapi's convention: as much as fits, NUL-terminated; the count copied.
fn give(text: &[u16], into: *mut u16, room: u32) -> u32 {
    if into.is_null() || room == 0 {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let n = text.len().min(room as usize - 1);
    unsafe {
        for (i, &c) in text[..n].iter().enumerate() {
            into.add(i).write_unaligned(c);
        }
        into.add(n).write_unaligned(0);
    }
    if n < text.len() {
        set_error(ERROR_INSUFFICIENT_BUFFER);
    }
    n as u32
}

fn give_narrow(text: &[u16], into: *mut u8, room: u32) -> u32 {
    if into.is_null() || room == 0 {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let n = text.len().min(room as usize - 1);
    unsafe {
        for (i, &c) in text[..n].iter().enumerate() {
            into.add(i).write(if c < 0x80 { c as u8 } else { b'?' });
        }
        into.add(n).write(0);
    }
    n as u32
}

fn module_call(process: Handle, module: Handle, full: bool) -> Option<([u16; 520], usize)> {
    if !is_this_process(process) {
        set_error(ERROR_ACCESS_DENIED);
        return None;
    }
    let mut out = [0u16; 520];
    match module_text(module, full, &mut out) {
        Some(n) => Some((out, n)),
        None => {
            set_error(ERROR_INVALID_HANDLE);
            None
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn K32GetModuleBaseNameW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32 {
    module_call(process, module, false).map_or(0, |(t, n)| give(&t[..n], into, room))
}

#[unsafe(no_mangle)]
pub extern "win64" fn K32GetModuleBaseNameA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32 {
    module_call(process, module, false).map_or(0, |(t, n)| give_narrow(&t[..n], into, room))
}

#[unsafe(no_mangle)]
pub extern "win64" fn K32GetModuleFileNameExW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32 {
    module_call(process, module, true).map_or(0, |(t, n)| give(&t[..n], into, room))
}

#[unsafe(no_mangle)]
pub extern "win64" fn K32GetModuleFileNameExA(process: Handle, module: Handle, into: *mut u8, room: u32) -> u32 {
    module_call(process, module, true).map_or(0, |(t, n)| give_narrow(&t[..n], into, room))
}

/// `QueryFullProcessImageNameW`: a process's path, in its Win32 form. The
/// native form (`\Device\HarddiskVolume1\...`) names a device this system
/// does not have and is refused.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryFullProcessImageNameW(
    process: Handle, flags: u32, into: *mut u16, size: *mut u32,
) -> i32 {
    if flags != 0 {
        set_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    if size.is_null() || into.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    match tasks::image(process, into, unsafe { size.read_unaligned() } as usize) {
        Ok(n) => {
            unsafe { size.write_unaligned(n as u32) };
            1
        }
        Err(code) => {
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryFullProcessImageNameA(
    process: Handle, flags: u32, into: *mut u8, size: *mut u32,
) -> i32 {
    if size.is_null() || into.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut wide = [0u16; 520];
    let mut n = 520u32;
    if unsafe { QueryFullProcessImageNameW(process, flags, wide.as_mut_ptr(), &mut n) } == 0 {
        return 0;
    }
    unsafe {
        if *size <= n {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        give_narrow(&wide[..n as usize], into, *size);
        *size = n;
    }
    1
}

/// `GetFileMUIPath`: where a file's language resources are. No file here
/// has any - there is one language and resources stay in the image - so
/// the search finds nothing, which is ERROR_FILE_NOT_FOUND.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileMUIPath(
    _flags: u32, _path: *const u16, _language: *mut u16, _language_room: *mut u32,
    _mui: *mut u16, _mui_room: *mut u32, _enumerator: *mut u64,
) -> i32 {
    set_error(ERROR_FILE_NOT_FOUND);
    0
}

// ---- errors, threads, memory --------------------------------------------------

/// Where Windows keeps a thread's error mode in its thread block.
const TEB_HARD_ERROR_MODE: usize = 0x16B0;
const SEM_VALID: u32 = 0x0001 | 0x0002 | 0x8000;

/// `SetThreadErrorMode`: the thread's own copy of the error mode, kept in
/// its thread block where Windows keeps it. Like the process's, nothing
/// here shows the dialogs it would suppress.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32 {
    if mode & !SEM_VALID != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let at = loader::teb().add(TEB_HARD_ERROR_MODE) as *mut u32;
        if !old.is_null() {
            old.write_unaligned(at.read_volatile());
        }
        at.write_volatile(mode);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadErrorMode() -> u32 {
    unsafe { (loader::teb().add(TEB_HARD_ERROR_MODE) as *const u32).read_volatile() }
}

/// `LocalReAlloc`. Local memory here is fixed memory from the process
/// heap (`LocalAlloc`), so this is `HeapReAlloc` - allowed to move the
/// block only with LMEM_MOVEABLE, as for a fixed block on Windows - and
/// LMEM_MODIFY, which changes only the flags of a moveable block, has
/// nothing to change and hands the block back.
#[unsafe(no_mangle)]
pub extern "win64" fn LocalReAlloc(mem: *mut c_void, bytes: usize, flags: u32) -> *mut c_void {
    const LMEM_MOVEABLE: u32 = 0x0002;
    const LMEM_ZEROINIT: u32 = 0x0040;
    const LMEM_MODIFY: u32 = 0x0080;
    const HEAP_ZERO_MEMORY: u32 = 0x0008;
    const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x0010;
    if mem.is_null() {
        set_error(ERROR_INVALID_HANDLE);
        return core::ptr::null_mut();
    }
    if flags & LMEM_MODIFY != 0 {
        return mem;
    }
    let mut heap_flags = 0;
    if flags & LMEM_ZEROINIT != 0 {
        heap_flags |= HEAP_ZERO_MEMORY;
    }
    if flags & LMEM_MOVEABLE == 0 {
        heap_flags |= HEAP_REALLOC_IN_PLACE_ONLY;
    }
    let p = mem::HeapReAlloc(mem::GetProcessHeap(), heap_flags, mem, bytes);
    if p.is_null() {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    p
}

/// `GlobalReAlloc`: the same memory and the same rule.
#[unsafe(no_mangle)]
pub extern "win64" fn GlobalReAlloc(mem: *mut c_void, bytes: usize, flags: u32) -> *mut c_void {
    LocalReAlloc(mem, bytes, flags)
}

/// `RaiseFailFastException`: ends the process at once, without running
/// exception handlers, unhandled-exception filters or anything else of
/// the program's - which is the point of it. The exit code is the
/// exception's, or STATUS_FAIL_FAST_EXCEPTION without a record.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RaiseFailFastException(record: *const u32, _context: *const c_void, _flags: u32) -> ! {
    let code = if record.is_null() { 0xC000_0602 } else { unsafe { record.read_unaligned() } };
    say(b"kernel32: RaiseFailFastException - the program asked to end at once\n");
    unsafe { call(SYS_EXIT, code as u64, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

// ---- time and version -----------------------------------------------------------

/// `GetThreadLocale`: the one locale there is, US English, as
/// `GetUserDefaultLCID` reports.
#[unsafe(no_mangle)]
pub extern "win64" fn GetThreadLocale() -> u32 {
    0x0409
}

/// `SetThreadLocale`: only the locale there is can be chosen.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadLocale(locale: u32) -> i32 {
    if locale == 0x0409 || locale == 0x0400 || locale == 0x0800 {
        1
    } else {
        set_error(ERROR_INVALID_PARAMETER);
        0
    }
}

/// `GetVersion`: 10.0.19045, the version `GetVersionExW` reports, packed
/// the way Windows packs it - major in the low byte, minor in the next,
/// build in the high word, and the top bit clear for the NT family.
#[unsafe(no_mangle)]
pub extern "win64" fn GetVersion() -> u32 {
    (19045 << 16) | (0 << 8) | 10
}

/// `GetSystemTimes`: idle, kernel and user time across the processors.
/// The kernel does not count them, so there are no figures to give: a
/// refusal, which a CPU meter treats as "no reading" rather than dividing
/// numbers that were made up.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemTimes(_idle: *mut u64, _kernel: *mut u64, _user: *mut u64) -> i32 {
    set_error(ERROR_NOT_SUPPORTED);
    0
}

/// The zone, written into a TIME_ZONE_INFORMATION exactly as
/// `GetTimeZoneInformation` writes it: no bias, no transitions, "UTC".
unsafe fn utc_zone(into: *mut u8) {
    unsafe { wanted_by_putty::GetTimeZoneInformation(into) };
}

/// `GetDynamicTimeZoneInformation`: the machine's zone with the name of
/// its registry key ("Eastern Standard Time") and whether daylight time
/// is turned off, and which half of it the clock is in now, as the plain
/// call answers. A machine with no zone to tell: UTC, with the key name
/// Windows uses for it ("UTC"), and TIME_ZONE_ID_UNKNOWN.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDynamicTimeZoneInformation(into: *mut u8) -> u32 {
    if into.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    if let Some(z) = wanted_by_putty::machine_zone() {
        unsafe {
            core::ptr::copy_nonoverlapping(z.as_ptr(), into, 432);
            let mut now = 0u64;
            GetSystemTimeAsFileTime(&mut now);
            return wanted_by_unity::period(z.as_ptr(), now).1;
        }
    }
    unsafe {
        core::ptr::write_bytes(into, 0, 432);
        utc_zone(into);
        for (i, &b) in b"UTC".iter().enumerate() {
            (into.add(172 + 2 * i) as *mut u16).write_unaligned(b as u16);
        }
    }
    0
}

/// Whether a DYNAMIC_TIME_ZONE_INFORMATION names UTC: its key name, or
/// an empty one (the current zone).
unsafe fn names_utc(dynamic: *const u8) -> bool {
    unsafe {
        let key = dynamic.add(172) as *const u16;
        let first = key.read_unaligned();
        first == 0
            || (first == b'U' as u16
                && key.add(1).read_unaligned() == b'T' as u16
                && key.add(2).read_unaligned() == b'C' as u16
                && key.add(3).read_unaligned() == 0)
    }
}

/// Whether a DYNAMIC_TIME_ZONE_INFORMATION names the machine's own zone:
/// its key name, letter for letter, or none given (the current zone).
unsafe fn names_machine(dynamic: *const u8, z: &[u8; 432]) -> bool {
    if dynamic.is_null() {
        return true;
    }
    unsafe {
        let (a, b) = (dynamic.add(172) as *const u16, z.as_ptr().add(172) as *const u16);
        if a.read_unaligned() == 0 {
            return true;
        }
        for i in 0..128 {
            let (x, y) = (a.add(i).read_unaligned(), b.add(i).read_unaligned());
            if x != y {
                return false;
            }
            if x == 0 {
                break;
            }
        }
        true
    }
}

/// `GetTimeZoneInformationForYear`: the machine's zone, or UTC, whose
/// rules are the same every year. The machine's zone is told with the
/// rule the kernel read for the year it started in: a year in which the
/// zone's rule was another is answered with this one - no zone in the
/// United States or the European Union has changed its rule since 2007.
/// Another zone asked for by name is not one this system has: FALSE with
/// ERROR_FILE_NOT_FOUND, which is what Windows says when the zone's
/// registry key is not there.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTimeZoneInformationForYear(
    _year: u16, dynamic: *const u8, into: *mut u8,
) -> i32 {
    if into.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if let Some(z) = wanted_by_putty::machine_zone() {
        if unsafe { names_machine(dynamic, z) } {
            unsafe { core::ptr::copy_nonoverlapping(z.as_ptr(), into, 172) };
            return 1;
        }
    }
    if !dynamic.is_null() && !unsafe { names_utc(dynamic) } {
        set_error(ERROR_FILE_NOT_FOUND);
        return 0;
    }
    unsafe { utc_zone(into) };
    1
}

// ---- counted strings ------------------------------------------------------------
//
// ntdll's `UNICODE_STRING` and `ANSI_STRING`: a length in bytes, the
// room in bytes, and a pointer at offset 8. Not necessarily NUL-
// terminated - the length is the authority.

const STATUS_SUCCESS: i32 = 0;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;
const STATUS_INVALID_PARAMETER_2: i32 = 0xC000_00F0u32 as i32;

unsafe fn counted(s: *const u8) -> (u16, u16, u64) {
    unsafe {
        (
            (s as *const u16).read_unaligned(),
            (s.add(2) as *const u16).read_unaligned(),
            (s.add(8) as *const u64).read_unaligned(),
        )
    }
}

unsafe fn set_counted(s: *mut u8, length: u16, room: u16, buffer: u64) {
    unsafe {
        (s as *mut u16).write_unaligned(length);
        (s.add(2) as *mut u16).write_unaligned(room);
        (s.add(4) as *mut u32).write_unaligned(0);
        (s.add(8) as *mut u64).write_unaligned(buffer);
    }
}

/// `RtlInitAnsiString`: points the string at a NUL-terminated one, the
/// room counting the NUL. A null source is the empty string with no room.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlInitAnsiString(dest: *mut u8, source: *const u8) {
    if dest.is_null() {
        return;
    }
    unsafe {
        if source.is_null() {
            set_counted(dest, 0, 0, 0);
            return;
        }
        let mut n = 0usize;
        while n < 0xFFFE && source.add(n).read() != 0 {
            n += 1;
        }
        set_counted(dest, n as u16, (n + 1).min(0xFFFF) as u16, source as u64);
    }
}

/// `RtlInitUnicodeString`: the same for a wide string, lengths in bytes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlInitUnicodeString(dest: *mut u8, source: *const u16) {
    if dest.is_null() {
        return;
    }
    unsafe {
        if source.is_null() {
            set_counted(dest, 0, 0, 0);
            return;
        }
        let mut n = 0usize;
        while n < 0x7FFE && source.add(n).read_unaligned() != 0 {
            n += 1;
        }
        set_counted(dest, (n * 2) as u16, (n * 2 + 2) as u16, source as u64);
    }
}

/// `RtlAnsiStringToUnicodeString`: through the ANSI code page, as
/// `MultiByteToWideChar(CP_ACP)` converts. Allocating, the buffer comes
/// from the process heap and `RtlFreeUnicodeString` gives it back; not
/// allocating, a destination without room is STATUS_BUFFER_OVERFLOW. The
/// result is NUL-terminated when there is room for one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlAnsiStringToUnicodeString(dest: *mut u8, source: *const u8, allocate: u8) -> i32 {
    if dest.is_null() || source.is_null() {
        return STATUS_INVALID_PARAMETER_2;
    }
    unsafe {
        let (length, _, buffer) = counted(source);
        let chars = if length == 0 {
            0
        } else {
            MultiByteToWideChar(0, 0, buffer as *const u8, length as i32, core::ptr::null_mut(), 0) as usize
        };
        let bytes = chars * 2;
        if bytes > 0xFFFC {
            return STATUS_INVALID_PARAMETER_2;
        }
        let (room, into) = if allocate != 0 {
            let p = crate::heap_alloc(bytes + 2) as *mut u16;
            if p.is_null() {
                return STATUS_NO_MEMORY;
            }
            ((bytes + 2) as u16, p)
        } else {
            let (_, room, buffer) = counted(dest);
            if (room as usize) < bytes {
                return STATUS_BUFFER_OVERFLOW;
            }
            (room, buffer as *mut u16)
        };
        if chars > 0 {
            MultiByteToWideChar(0, 0, buffer as *const u8, length as i32, into, chars as i32);
        }
        if (room as usize) >= bytes + 2 {
            into.add(chars).write_unaligned(0);
        }
        set_counted(dest, bytes as u16, room, into as u64);
    }
    STATUS_SUCCESS
}

/// `RtlUnicodeStringToAnsiString`: the other way, by the same rules.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlUnicodeStringToAnsiString(dest: *mut u8, source: *const u8, allocate: u8) -> i32 {
    if dest.is_null() || source.is_null() {
        return STATUS_INVALID_PARAMETER_2;
    }
    unsafe {
        let (length, _, buffer) = counted(source);
        let chars = length as usize / 2;
        let bytes = if chars == 0 {
            0
        } else {
            WideCharToMultiByte(0, 0, buffer as *const u16, chars as i32, core::ptr::null_mut(), 0,
                                core::ptr::null(), core::ptr::null_mut()) as usize
        };
        if bytes > 0xFFFE {
            return STATUS_INVALID_PARAMETER_2;
        }
        let (room, into) = if allocate != 0 {
            let p = crate::heap_alloc(bytes + 1);
            if p.is_null() {
                return STATUS_NO_MEMORY;
            }
            ((bytes + 1) as u16, p)
        } else {
            let (_, room, buffer) = counted(dest);
            if (room as usize) < bytes {
                return STATUS_BUFFER_OVERFLOW;
            }
            (room, buffer as *mut u8)
        };
        if bytes > 0 {
            WideCharToMultiByte(0, 0, buffer as *const u16, chars as i32, into, bytes as i32,
                                core::ptr::null(), core::ptr::null_mut());
        }
        if (room as usize) > bytes {
            into.add(bytes).write(0);
        }
        set_counted(dest, bytes as u16, room, into as u64);
    }
    STATUS_SUCCESS
}

/// `RtlFreeUnicodeString`: gives back a buffer one of the allocating
/// conversions made, and leaves the string empty.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlFreeUnicodeString(s: *mut u8) {
    if s.is_null() {
        return;
    }
    unsafe {
        let (_, _, buffer) = counted(s);
        if buffer != 0 {
            crate::heap_free(buffer as *mut u8);
        }
        set_counted(s, 0, 0, 0);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlFreeAnsiString(s: *mut u8) {
    unsafe { RtlFreeUnicodeString(s) }
}

// ---- API sets -----------------------------------------------------------------

/// The kernel's answer for a set name given as a `UNICODE_STRING`:
/// (present here, known to the schema).
unsafe fn api_set(name: *const u8) -> Option<(bool, bool)> {
    if name.is_null() {
        return None;
    }
    let (length, _, buffer) = unsafe { counted(name) };
    let chars = (length as usize / 2).min(255);
    let mut narrow = [0u8; 256];
    for i in 0..chars {
        let c = unsafe { (buffer as *const u16).add(i).read_unaligned() };
        narrow[i] = if c < 0x80 { (c as u8).to_ascii_lowercase() } else { b'?' };
    }
    let mut library = [0u8; 64];
    let answer = unsafe {
        call_four(SYS_LIBRARY, 8, narrow.as_ptr() as u64, chars as u64, library.as_mut_ptr() as u64)
    };
    Some((answer & 0x100 != 0, answer & 0x200 != 0))
}

/// `ApiSetQueryApiSetPresence`: whether a set is here - in Windows'
/// schema, with a host this system has (the shim, or a library on the
/// disk). The same table the loader substitutes from, so a set this says
/// is present is one an import from will bind.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ApiSetQueryApiSetPresence(name: *const u8, present: *mut u8) -> i32 {
    match unsafe { api_set(name) } {
        Some((here, _)) if !present.is_null() => {
            unsafe { present.write(here as u8) };
            STATUS_SUCCESS
        }
        _ => 0xC000_000Du32 as i32, // STATUS_INVALID_PARAMETER
    }
}

/// `ApiSetQueryApiSetPresenceEx`: also whether the schema names the set
/// at all, present or not.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ApiSetQueryApiSetPresenceEx(
    name: *const u8, in_schema: *mut u8, present: *mut u8,
) -> i32 {
    match unsafe { api_set(name) } {
        Some((here, known)) if !present.is_null() && !in_schema.is_null() => {
            unsafe {
                in_schema.write(known as u8);
                present.write(here as u8);
            }
            STATUS_SUCCESS
        }
        _ => 0xC000_000Du32 as i32,
    }
}
