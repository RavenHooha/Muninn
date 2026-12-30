//! kernel32: time, versions, the locale, lists, one-time initialisation,
//! timers, named objects, processor topology, files, overlapped reads
//! and stack traces.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq, Handle};
use core::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SystemTimeToFileTime(t: *const SystemTime, ft: *mut u64) -> i32;
    fn FileTimeToSystemTime(ft: *const u64, t: *mut SystemTime) -> i32;
    fn GetSystemTime(t: *mut SystemTime);
    fn GetSystemTimeAsFileTime(ft: *mut u64);
    fn SystemTimeToTzSpecificLocalTime(tz: *const u8, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    fn VerSetConditionMask(mask: u64, type_mask: u32, cond: u8) -> u64;
    fn VerifyVersionInfoW(info: *const u8, type_mask: u32, mask: u64) -> i32;
    fn GetVersionExW(info: *mut u8) -> i32;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn GetLocaleInfoEx(name: *const u16, lctype: u32, into: *mut u16, room: i32) -> i32;
    fn GetUserDefaultLocaleName(into: *mut u16, room: i32) -> i32;
    fn CompareStringEx(name: *const u16, flags: u32, a: *const u16, an: i32, b: *const u16, bn: i32,
                       version: *mut c_void, reserved: *mut c_void, param: isize) -> i32;
    fn InitializeSListHead(head: *mut u64);
    fn InterlockedPushEntrySList(head: *mut u64, entry: *mut u64) -> *mut u64;
    fn InterlockedPopEntrySList(head: *mut u64) -> *mut u64;
    fn InterlockedFlushSList(head: *mut u64) -> *mut u64;
    fn QueryDepthSList(head: *const u64) -> u16;
    fn InitOnceBeginInitialize(once: *mut usize, flags: u32, pending: *mut i32, ctx: *mut *mut c_void) -> i32;
    fn InitOnceComplete(once: *mut usize, flags: u32, ctx: *mut c_void) -> i32;
    fn InitOnceExecuteOnce(once: *mut usize, f: usize, param: *mut c_void, ctx: *mut *mut c_void) -> i32;
    fn FlsAlloc(callback: *mut c_void) -> u32;
    fn FlsSetValue(slot: u32, value: *mut c_void) -> i32;
    fn FlsFree(slot: u32) -> i32;
    fn GetTempPathW(room: u32, into: *mut u16) -> u32;
    fn GetWindowsDirectoryA(into: *mut u8, room: u32) -> u32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetCurrentDirectoryA(room: u32, into: *mut u8) -> u32;
    fn GetCurrentDirectoryW(room: u32, into: *mut u16) -> u32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, part: *mut *mut u16) -> u32;
    fn DuplicateHandle(source_process: Handle, source: Handle, target_process: Handle,
                       target: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, room: u32) -> u32;
    fn GetComputerNameW(into: *mut u16, size: *mut u32) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetSystemPowerStatus(status: *mut u8) -> i32;
    fn GetLogicalProcessorInformationEx(rel: u32, buffer: *mut u8, length: *mut u32) -> i32;
    fn GetSystemInfo(info: *mut u8);
    fn GetProcessAffinityMask(process: Handle, mine: *mut usize, system: *mut usize) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetCurrentThreadId() -> u32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn SetThreadAffinityMask(thread: Handle, mask: usize) -> usize;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn Thread32First(snapshot: Handle, entry: *mut c_void) -> i32;
    fn AttachConsole(pid: u32) -> i32;
    fn EncodePointer(p: *mut c_void) -> *mut c_void;
    fn DecodePointer(p: *mut c_void) -> *mut c_void;
    fn SetErrorMode(mode: u32) -> u32;
    fn GetErrorMode() -> u32;
    fn GetStartupInfoA(info: *mut u8);
    fn InitializeProcThreadAttributeList(list: *mut u8, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(list: *mut u8, flags: u32, attr: usize, value: *mut c_void, size: usize,
                                 prev: *mut c_void, ret: *mut usize) -> i32;
    fn DeleteProcThreadAttributeList(list: *mut u8);
    fn CreateProcessW(app: *const u16, line: *const u16, pa: *mut c_void, ta: *mut c_void, inherit: i32,
                      flags: u32, env: *mut c_void, dir: *const u16, startup: *mut c_void,
                      info: *mut c_void) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(h: Handle, buf: *mut u8, n: u32, read: *mut u32, ov: *mut usize) -> i32;
    fn WriteFile(h: Handle, buf: *const u8, n: u32, wrote: *mut u32, ov: *mut usize) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFileSizeEx(h: Handle, size: *mut i64) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail: i32) -> i32;
    fn ReplaceFileW(replaced: *const u16, replacement: *const u16, backup: *const u16, flags: u32,
                    exclude: *mut c_void, reserved: *mut c_void) -> i32;
    fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    fn CancelIo(h: Handle) -> i32;
    fn CancelIoEx(h: Handle, ov: *mut usize) -> i32;
    fn GetOverlappedResult(h: Handle, ov: *mut usize, n: *mut u32, wait: i32) -> i32;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn RtlCaptureStackBackTrace(skip: u32, count: u32, frames: *mut usize, hash: *mut u32) -> u16;
    fn CreateWaitableTimerExW(security: *mut c_void, name: *const u16, flags: u32, access: u32) -> Handle;
    fn CreateWaitableTimerW(security: *mut c_void, manual: i32, name: *const u16) -> Handle;
    fn SetWaitableTimer(h: Handle, due: *const i64, period: i32, routine: *mut c_void, arg: *mut c_void,
                        resume: i32) -> i32;
    fn CancelWaitableTimer(h: Handle) -> i32;
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn QueryPerformanceFrequency(out: *mut u64) -> i32;
    fn CreateMutexW(security: *mut c_void, owned: i32, name: *const u16) -> Handle;
    fn CreateMutexExW(security: *mut c_void, name: *const u16, flags: u32, access: u32) -> Handle;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn ReleaseMutex(h: Handle) -> i32;
    fn CreateSemaphoreW(security: *mut c_void, initial: i32, max: i32, name: *const u16) -> Handle;
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn ReleaseSemaphore(h: Handle, add: i32, previous: *mut i32) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void,
                    flags: u32, id: *mut u32) -> Handle;
    fn GetExitCodeThread(h: Handle, code: *mut u32) -> i32;
    fn FreeLibraryAndExitThread(module: Handle, code: u32) -> !;
    fn GetCommandLineA() -> *const u8;
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_HANDLE_EOF: u32 = 38;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_FILE_EXISTS: u32 = 80;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_OLD_WIN_VERSION: u32 = 1150;
const ERROR_NOT_FOUND: u32 = 1168;
const WAIT_TIMEOUT: u32 = 0x102;
const INVALID: Handle = usize::MAX as Handle;

pub fn run() {
    times();
    versions();
    locale();
    lists();
    once();
    small_things();
    processors();
    timers();
    names();
    files();
    overlapped();
    back_traces();
}

fn st(year: u16, month: u16, day: u16, hour: u16, minute: u16, second: u16, millis: u16) -> SystemTime {
    SystemTime { year, month, weekday: 0, day, hour, minute, second, millis }
}

fn times() {
    section(b"kernel32: time");
    unsafe {
        let mut ft = 0u64;
        let t = st(2026, 12, 23, 12, 34, 56, 789);
        check_val(SystemTimeToFileTime(&t, &mut ft) == 1 && ft == 134_425_028_967_890_000,
                  b"SystemTimeToFileTime 2026-12-23 12:34:56.789 = 134425028967890000", ft);
        let mut back = st(0, 0, 0, 0, 0, 0, 0);
        FileTimeToSystemTime(&ft, &mut back);
        let mut want = t;
        want.weekday = 3;
        check(back == want, b"  and back again, a Wednesday");
        check(SystemTimeToFileTime(&st(1601, 1, 1, 0, 0, 0, 0), &mut ft) == 1 && ft == 0,
              b"SystemTimeToFileTime 1601-01-01 is zero");
        check_val(SystemTimeToFileTime(&st(2000, 2, 29, 23, 59, 59, 999), &mut ft) == 1
                      && ft == 125_963_423_999_990_000,
                  b"SystemTimeToFileTime 2000-02-29 23:59:59.999 (a leap day)", ft);
        set_last_error(0);
        check(SystemTimeToFileTime(&st(2001, 2, 29, 0, 0, 0, 0), &mut ft) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"SystemTimeToFileTime refuses 2001-02-29: ERROR_INVALID_PARAMETER");
        set_last_error(0);
        check(SystemTimeToFileTime(&st(2026, 13, 1, 0, 0, 0, 0), &mut ft) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"SystemTimeToFileTime refuses month 13");

        let mut before = 0u64;
        let mut after = 0u64;
        let mut now = st(0, 0, 0, 0, 0, 0, 0);
        GetSystemTimeAsFileTime(&mut before);
        GetSystemTime(&mut now);
        GetSystemTimeAsFileTime(&mut after);
        let mut as_ft = 0u64;
        SystemTimeToFileTime(&now, &mut as_ft);
        check(as_ft + 10_000 > before && as_ft <= after,
              b"GetSystemTime reads the same clock as GetSystemTimeAsFileTime");

        let mut local = st(0, 0, 0, 0, 0, 0, 0);
        let utc = st(2026, 7, 1, 12, 0, 0, 0);
        check(SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut local) == 1
                  && local.hour == 12 && local.day == 1,
              b"SystemTimeToTzSpecificLocalTime with no zone: the system's, UTC");
        // US Eastern: five hours behind, an hour less from the second
        // Sunday of March to the first Sunday of November.
        static mut ZONE: [u8; 172] = [0; 172];
        let zone = &mut *core::ptr::addr_of_mut!(ZONE);
        zone[0..4].copy_from_slice(&300i32.to_le_bytes());
        let rule = |z: &mut [u8; 172], at: usize, month: u16, nth: u16| {
            let r = [0u16, month, 0, nth, 2, 0, 0, 0];
            for (i, v) in r.iter().enumerate() {
                z[at + 2 * i..at + 2 * i + 2].copy_from_slice(&v.to_le_bytes());
            }
        };
        rule(zone, 68, 11, 1);
        rule(zone, 152, 3, 2);
        zone[168..172].copy_from_slice(&(-60i32).to_le_bytes());
        check(SystemTimeToTzSpecificLocalTime(zone.as_ptr(), &utc, &mut local) == 1
                  && local.hour == 8 && local.day == 1 && local.month == 7,
              b"  US Eastern in July: 12:00 UTC is 08:00 (daylight time)");
        let winter = st(2026, 12, 23, 3, 0, 0, 0);
        check(SystemTimeToTzSpecificLocalTime(zone.as_ptr(), &winter, &mut local) == 1
                  && local.hour == 22 && local.day == 22,
              b"  and in December: 03:00 UTC on the 23rd is 22:00 on the 22nd");
    }
}

/// OSVERSIONINFOEXW, 284 bytes.
static mut VERSION: [u8; 284] = [0; 284];

unsafe fn ask_version(major: u32, minor: u32, build: u32) -> *const u8 {
    unsafe {
        let v = &mut *core::ptr::addr_of_mut!(VERSION);
        v[0..4].copy_from_slice(&284u32.to_le_bytes());
        v[4..8].copy_from_slice(&major.to_le_bytes());
        v[8..12].copy_from_slice(&minor.to_le_bytes());
        v[12..16].copy_from_slice(&build.to_le_bytes());
        v[282] = 1;
        v.as_ptr()
    }
}

fn versions() {
    section(b"kernel32: versions");
    const MINOR: u32 = 1;
    const MAJOR: u32 = 2;
    const BUILD: u32 = 4;
    const SPMAJOR: u32 = 0x20;
    const PRODUCT: u32 = 0x80;
    const GE: u8 = 3;
    const EQ: u8 = 1;
    unsafe {
        check_val(VerSetConditionMask(0, MAJOR, GE) == 0x18, b"VerSetConditionMask(major, >=) is 0x18",
                  VerSetConditionMask(0, MAJOR, GE));
        let m = VerSetConditionMask(VerSetConditionMask(VerSetConditionMask(0, MAJOR, GE), MINOR, GE), SPMAJOR, GE);
        let types = MAJOR | MINOR | SPMAJOR;
        check(VerifyVersionInfoW(ask_version(6, 3, 0), types, m) == 1,
              b"VerifyVersionInfoW: Windows 8.1 or later - yes (10.0 > 6.3 though 0 < 3)");
        check(VerifyVersionInfoW(ask_version(10, 0, 0), types, m) == 1, b"  Windows 10 or later - yes");
        set_last_error(0);
        check(VerifyVersionInfoW(ask_version(10, 1, 0), types, m) == 0 && last_error() == ERROR_OLD_WIN_VERSION,
              b"  10.1 or later - no, ERROR_OLD_WIN_VERSION");
        let b = VerSetConditionMask(0, BUILD, GE);
        check(VerifyVersionInfoW(ask_version(0, 0, 19041), BUILD, b) == 1, b"  build 19041 or later - yes");
        check(VerifyVersionInfoW(ask_version(0, 0, 22000), BUILD, b) == 0,
              b"  build 22000 (Windows 11) or later - no: this is 19045");
        check(VerifyVersionInfoW(ask_version(0, 0, 0), PRODUCT, VerSetConditionMask(0, PRODUCT, EQ)) == 1,
              b"  a workstation - yes");
        set_last_error(0);
        check(VerifyVersionInfoW(ask_version(10, 0, 0), 0, m) == 0 && last_error() == ERROR_BAD_ARGUMENTS,
              b"  no type bits: ERROR_BAD_ARGUMENTS");
        set_last_error(0);
        check(VerifyVersionInfoW(ask_version(10, 0, 0), MAJOR, 0) == 0 && last_error() == ERROR_BAD_ARGUMENTS,
              b"  a type bit with no condition: ERROR_BAD_ARGUMENTS");

        static mut INFO: [u8; 284] = [0; 284];
        let info = &mut *core::ptr::addr_of_mut!(INFO);
        info[0..4].copy_from_slice(&284u32.to_le_bytes());
        let field = |i: &[u8; 284], at: usize| u32::from_le_bytes([i[at], i[at + 1], i[at + 2], i[at + 3]]);
        check(GetVersionExW(info.as_mut_ptr()) == 1 && field(info, 4) == 10 && field(info, 8) == 0
                  && field(info, 12) == 19045 && field(info, 16) == 2 && info[282] == 1,
              b"GetVersionExW: 10.0.19045, NT, workstation");
        let ntdll = GetModuleHandleA(b"ntdll.dll\0".as_ptr());
        let f = GetProcAddress(ntdll, b"RtlGetVersion\0".as_ptr());
        if check(!f.is_null(), b"GetProcAddress(ntdll, \"RtlGetVersion\") finds it") {
            let rtl: unsafe extern "system" fn(*mut u8) -> i32 = core::mem::transmute(f);
            info[4..20].fill(0);
            check(rtl(info.as_mut_ptr()) == 0 && field(info, 4) == 10 && field(info, 12) == 19045,
                  b"  and it says 10.0.19045 too");
        }
        let f = GetProcAddress(ntdll, b"RtlGetDeviceFamilyInfoEnum\0".as_ptr());
        if check(!f.is_null(), b"GetProcAddress(ntdll, \"RtlGetDeviceFamilyInfoEnum\") finds it") {
            let rtl: unsafe extern "system" fn(*mut u64, *mut u32, *mut u32) = core::mem::transmute(f);
            let (mut v, mut family, mut form) = (0u64, 0u32, 9u32);
            rtl(&mut v, &mut family, &mut form);
            check(family == 3 && form == 0 && v >> 48 == 10 && (v >> 16) & 0xFFFF == 19045,
                  b"  the desktop family, 10.0.19045, form unknown");
        }
    }
}

static mut TEXT: [u16; 128] = [0; 128];

fn text() -> &'static mut [u16; 128] {
    unsafe { &mut *core::ptr::addr_of_mut!(TEXT) }
}

fn locale() {
    section(b"kernel32: locale");
    const LOCALE_SNAME: u32 = 0x5C;
    const LOCALE_SISO639LANGNAME: u32 = 0x59;
    unsafe {
        let t = text();
        check(GetLocaleInfoEx(core::ptr::null(), LOCALE_SNAME, t.as_mut_ptr(), 128) == 6 && wide_eq(t.as_ptr(), "en-US"),
              b"GetLocaleInfoEx(user default, LOCALE_SNAME) is \"en-US\"");
        check(GetLocaleInfoEx(w!("en-US").as_ptr(), LOCALE_SISO639LANGNAME, t.as_mut_ptr(), 128) == 3
                  && wide_eq(t.as_ptr(), "en"),
              b"GetLocaleInfoEx(\"en-US\", LOCALE_SISO639LANGNAME) is \"en\"");
        check(GetLocaleInfoEx(w!("").as_ptr(), LOCALE_SNAME, t.as_mut_ptr(), 128) == 1 && t[0] == 0,
              b"GetLocaleInfoEx(invariant, LOCALE_SNAME) is empty");
        set_last_error(0);
        check(GetLocaleInfoEx(w!("fr-FR").as_ptr(), LOCALE_SNAME, t.as_mut_ptr(), 128) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"GetLocaleInfoEx(\"fr-FR\"): no data here, ERROR_INVALID_PARAMETER");
        check(GetUserDefaultLocaleName(t.as_mut_ptr(), 85) == 6 && wide_eq(t.as_ptr(), "en-US"),
              b"GetUserDefaultLocaleName is \"en-US\"");
        set_last_error(0);
        check(GetUserDefaultLocaleName(t.as_mut_ptr(), 3) == 0 && last_error() == ERROR_INSUFFICIENT_BUFFER,
              b"  with three characters of room: ERROR_INSUFFICIENT_BUFFER");
        let null = core::ptr::null_mut();
        check(CompareStringEx(core::ptr::null(), 1, w!("Hello").as_ptr(), -1, w!("hELLO").as_ptr(), -1,
                              null, null, 0) == 2,
              b"CompareStringEx, case ignored: \"Hello\" equals \"hELLO\"");
        check(CompareStringEx(w!("en-US").as_ptr(), 0, w!("abc").as_ptr(), -1, w!("abd").as_ptr(), -1,
                              null, null, 0) == 1,
              b"CompareStringEx: \"abc\" sorts before \"abd\"");
    }
}

#[repr(C, align(16))]
struct Aligned([u64; 2]);

static mut HEAD: Aligned = Aligned([7, 7]);
static mut ENTRIES: [Aligned; 3] = [Aligned([0, 0]), Aligned([0, 0]), Aligned([0, 0])];

// Calls `f(a, b)` with rbx zero. A 16-byte exchange needs rbx for itself,
// and a library that puts something else there too gets away with it or
// not by what its caller had left in it.
core::arch::global_asm!(
    ".globl with_rbx_zero",
    "with_rbx_zero:",
    "push rbx",
    "sub rsp, 32",
    "xor ebx, ebx",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "call rax",
    "add rsp, 32",
    "pop rbx",
    "ret",
);

unsafe extern "system" {
    fn with_rbx_zero(f: *const c_void, a: *mut u64, b: *mut u64) -> *mut u64;
}

fn lists() {
    section(b"kernel32: lock-free lists");
    unsafe {
        let head = (*core::ptr::addr_of_mut!(HEAD)).0.as_mut_ptr();
        let e = &mut *core::ptr::addr_of_mut!(ENTRIES);
        let (a, b, c) = (e[0].0.as_mut_ptr(), e[1].0.as_mut_ptr(), e[2].0.as_mut_ptr());
        InitializeSListHead(head);
        check(QueryDepthSList(head) == 0 && InterlockedPopEntrySList(head).is_null(),
              b"an initialised list is empty");
        check(InterlockedPushEntrySList(head, a).is_null(), b"pushing onto it returns the old first, none");
        check(InterlockedPushEntrySList(head, b) == a, b"  then the old first is the last pushed");
        InterlockedPushEntrySList(head, c);
        check(QueryDepthSList(head) == 3, b"three pushed, depth three");
        check(*head.add(1) & !0xF == c as u64, b"  and the header holds the first entry where Windows keeps it");
        check(InterlockedPopEntrySList(head) == c, b"pop returns the last pushed");
        let all = InterlockedFlushSList(head);
        check(all == b && *b == a as u64 && QueryDepthSList(head) == 0,
              b"flush hands back the rest, still linked, and leaves it empty");
        check(InterlockedPopEntrySList(head).is_null() && InterlockedFlushSList(head).is_null(),
              b"  and an empty list pops and flushes nothing");

        let push = InterlockedPushEntrySList as *const c_void;
        let pop = InterlockedPopEntrySList as *const c_void;
        check(with_rbx_zero(push, head, a).is_null() && with_rbx_zero(push, head, b) == a
                  && *b == a as u64 && QueryDepthSList(head) == 2,
              b"a push is done once, whatever the caller has in rbx");
        check(with_rbx_zero(pop, head, core::ptr::null_mut()) == b
                  && with_rbx_zero(pop, head, core::ptr::null_mut()) == a && QueryDepthSList(head) == 0,
              b"  and so is a pop");
    }
}

static mut CALLS: u32 = 0;

extern "system" fn initialise(_once: *mut usize, param: *mut c_void, ctx: *mut *mut c_void) -> i32 {
    unsafe {
        CALLS += 1;
        *ctx = param;
    }
    1
}

fn once() {
    section(b"kernel32: one-time initialisation");
    unsafe {
        let mut o = 0usize;
        let (mut pending, mut ctx) = (0i32, core::ptr::null_mut());
        check(InitOnceBeginInitialize(&mut o, 0, &mut pending, &mut ctx) == 1 && pending == 1,
              b"InitOnceBeginInitialize: the first caller is told to initialise");
        check(InitOnceComplete(&mut o, 0, 0x1000 as *mut c_void) == 1, b"InitOnceComplete with a context");
        check(InitOnceBeginInitialize(&mut o, 0, &mut pending, &mut ctx) == 1 && pending == 0
                  && ctx as usize == 0x1000,
              b"  after which it is done, and hands back the context");
        check(InitOnceBeginInitialize(&mut o, 1, &mut pending, &mut ctx) == 1 && pending == 0,
              b"  and INIT_ONCE_CHECK_ONLY says so");

        let mut f = 0usize;
        InitOnceBeginInitialize(&mut f, 0, &mut pending, &mut ctx);
        check(InitOnceComplete(&mut f, 4, core::ptr::null_mut()) == 1, b"InitOnceComplete with the init-failed flag (4)");
        check(InitOnceBeginInitialize(&mut f, 0, &mut pending, &mut ctx) == 1 && pending == 1,
              b"  and the next caller is told to try again");
        InitOnceComplete(&mut f, 0, core::ptr::null_mut());

        let mut fresh = 0usize;
        set_last_error(0);
        check(InitOnceBeginInitialize(&mut fresh, 1, &mut pending, &mut ctx) == 0 && last_error() == ERROR_GEN_FAILURE,
              b"INIT_ONCE_CHECK_ONLY before it is done: FALSE, error 31 (general failure)");
        InitOnceBeginInitialize(&mut fresh, 0, &mut pending, &mut ctx);
        set_last_error(0);
        check(InitOnceComplete(&mut fresh, 0, 3 as *mut c_void) == 0 && last_error() == ERROR_INVALID_PARAMETER,
              b"  a context using the two reserved bits: ERROR_INVALID_PARAMETER");

        let mut a = 0usize;
        let (mut p1, mut p2) = (0i32, 0i32);
        InitOnceBeginInitialize(&mut a, 2, &mut p1, &mut ctx);
        InitOnceBeginInitialize(&mut a, 2, &mut p2, &mut ctx);
        check(p1 == 1 && p2 == 1, b"INIT_ONCE_ASYNC: two callers may both initialise");
        check(InitOnceComplete(&mut a, 2, 0x2000 as *mut c_void) == 1, b"  the first to complete wins");
        set_last_error(0);
        check(InitOnceComplete(&mut a, 2, 0x3000 as *mut c_void) == 0 && last_error() == ERROR_ALREADY_EXISTS,
              b"  the second is told ERROR_ALREADY_EXISTS");

        let mut e = 0usize;
        let mut c1 = core::ptr::null_mut();
        let mut c2 = core::ptr::null_mut();
        InitOnceExecuteOnce(&mut e, initialise as *const () as usize, 0x4000 as *mut c_void, &mut c1);
        InitOnceExecuteOnce(&mut e, initialise as *const () as usize, 0x5000 as *mut c_void, &mut c2);
        check(CALLS == 1 && c1 as usize == 0x4000 && c2 as usize == 0x4000,
              b"InitOnceExecuteOnce runs the callback once and both callers get its context");
    }
}

static mut BYTES: [u8; 256] = [0; 256];

static TIMER_ROUTINE_ARG: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static TIMER_ROUTINE_THREAD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

extern "system" fn timer_routine(argument: usize, _low: u32, _high: u32) {
    TIMER_ROUTINE_ARG.store(argument, core::sync::atomic::Ordering::SeqCst);
    TIMER_ROUTINE_THREAD.store(unsafe { GetCurrentThreadId() }, core::sync::atomic::Ordering::SeqCst);
}

extern "system" fn ends_itself(_param: *mut c_void) -> u32 {
    unsafe { FreeLibraryAndExitThread(GetModuleHandleA(b"kernel32.dll\0".as_ptr()), 7) }
}

fn small_things() {
    section(b"kernel32: paths, names, the console, pointers, attributes");
    unsafe {
        let slot = FlsAlloc(core::ptr::null_mut());
        FlsSetValue(slot, 0x1234 as *mut c_void);
        let k = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
        let f = GetProcAddress(k, b"FlsGetValue2\0".as_ptr());
        if check(!f.is_null(), b"GetProcAddress(kernel32, \"FlsGetValue2\") finds it") {
            let get: unsafe extern "system" fn(u32) -> *mut c_void = core::mem::transmute(f);
            set_last_error(4321);
            check(get(slot) as usize == 0x1234 && last_error() == 4321,
                  b"  it reads the slot and leaves the last error alone");
        }
        FlsFree(slot);

        let t = text();
        let mut other = [0u16; 16];
        let f = GetProcAddress(k, b"GetTempPath2W\0".as_ptr());
        if check(!f.is_null(), b"GetProcAddress(kernel32, \"GetTempPath2W\") finds it") {
            let get: unsafe extern "system" fn(u32, *mut u16) -> u32 = core::mem::transmute(f);
            let n = get(128, t.as_mut_ptr());
            let m = GetTempPathW(16, other.as_mut_ptr());
            check(n == m && n > 0 && t[..n as usize] == other[..n as usize], b"  and says what GetTempPathW says");
        }
        let mut narrow = [0u8; 16];
        let n = GetWindowsDirectoryA(narrow.as_mut_ptr(), 16);
        let m = GetWindowsDirectoryW(t.as_mut_ptr(), 128);
        check(n == m && n > 0 && (0..n as usize).all(|i| t[i] == narrow[i] as u16),
              b"GetWindowsDirectoryW says what GetWindowsDirectoryA says");

        // Windows always names the current directory with its drive, and
        // Mono's Path.GetFullPath reads its second character to see
        // whether that is a drive letter: `\` alone threw
        // IndexOutOfRangeException out of System.Console's constructor.
        let n = GetCurrentDirectoryW(128, t.as_mut_ptr());
        check_val(n == 3 && wide_eq(t.as_ptr(), "C:\\"),
                  b"GetCurrentDirectoryW is the root with its drive, C:\\", n as u64);
        check(GetCurrentDirectoryW(3, other.as_mut_ptr()) == 4,
              b"  too little room says how much it takes, the NUL included");
        let m = GetFullPathNameW(w!(".").as_ptr(), 16, other.as_mut_ptr(), core::ptr::null_mut());
        check(m == n && other[..4] == t[..4], b"  and is what GetFullPathNameW says \".\" is");
        let mut narrow = [0u8; 16];
        check(GetCurrentDirectoryA(16, narrow.as_mut_ptr()) == 3 && narrow[..4] == *b"C:\\\0",
              b"GetCurrentDirectoryA says the same");

        // The duplicate of "this thread" is a handle to the thread that
        // made it - not the pseudo-handle again, which would mean
        // whichever thread later used it.
        let mut mine: Handle = core::ptr::null_mut();
        let made = DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(),
                                   &mut mine, 0, 0, 2);
        let mut code = 0u32;
        check_val(made == 1 && mine as isize != -2 && !mine.is_null()
                      && GetExitCodeThread(mine, &mut code) == 1 && code == 259,
                  b"DuplicateHandle of GetCurrentThread() is a real handle to this running thread",
                  mine as u64);

        SetEnvironmentVariableW(w!("MUNINNTEST").as_ptr(), w!("abc").as_ptr());
        let n = ExpandEnvironmentStringsW(w!("<%MUNINNTEST%|%NOSUCHVARIABLE%>").as_ptr(), t.as_mut_ptr(), 128);
        check_val(n == 23 && wide_eq(t.as_ptr(), "<abc|%NOSUCHVARIABLE%>"),
                  b"ExpandEnvironmentStringsW: a variable replaced, an unknown one left as written", n as u64);
        check(ExpandEnvironmentStringsW(w!("<%MUNINNTEST%|%NOSUCHVARIABLE%>").as_ptr(), t.as_mut_ptr(), 4) == 23,
              b"  and too little room still says how much it takes");

        let mut size = 128u32;
        check(GetComputerNameW(t.as_mut_ptr(), &mut size) == 1 && size == 6 && wide_eq(t.as_ptr(), "MUNINN"),
              b"GetComputerNameW is \"MUNINN\", gethostname's name in capitals");
        size = 3;
        set_last_error(0);
        check(GetComputerNameW(t.as_mut_ptr(), &mut size) == 0 && size == 7 && last_error() == ERROR_BUFFER_OVERFLOW,
              b"  with three characters of room: ERROR_BUFFER_OVERFLOW and the size needed");

        check(GetDriveTypeW(w!("C:\\").as_ptr()) == 3, b"GetDriveTypeW(\"C:\\\") is DRIVE_FIXED");
        check(GetDriveTypeW(w!("Q:\\").as_ptr()) == 1, b"GetDriveTypeW(\"Q:\\\") is DRIVE_NO_ROOT_DIR");
        check(GetDriveTypeW(w!("C:\\Windows").as_ptr()) == 1,
              b"GetDriveTypeW of a directory, not a root: DRIVE_NO_ROOT_DIR");

        let mut power = [0u8; 12];
        check(GetSystemPowerStatus(power.as_mut_ptr()) == 1 && power[0] == 255 && power[1] == 255
                  && power[2] == 255 && power[4..12].iter().all(|&b| b == 0xFF),
              b"GetSystemPowerStatus: every field \"unknown\" - nothing reads the battery");

        set_last_error(0);
        check(AttachConsole(u32::MAX) == 0 && last_error() == ERROR_ACCESS_DENIED,
              b"AttachConsole: already attached to one, ERROR_ACCESS_DENIED");
        let p = 0x1234_5678usize as *mut c_void;
        check(DecodePointer(EncodePointer(p)) == p, b"DecodePointer undoes EncodePointer");
        let was = SetErrorMode(3);
        check(GetErrorMode() == 3, b"GetErrorMode gives back what SetErrorMode set");
        SetErrorMode(was);
        let info = &mut *core::ptr::addr_of_mut!(BYTES);
        GetStartupInfoA(info.as_mut_ptr());
        check(u32::from_le_bytes([info[0], info[1], info[2], info[3]]) == 104, b"GetStartupInfoA: a 104-byte record");

        let mut needed = 0usize;
        set_last_error(0);
        check(InitializeProcThreadAttributeList(core::ptr::null_mut(), 1, 0, &mut needed) == 0
                  && last_error() == ERROR_INSUFFICIENT_BUFFER && needed > 0 && needed <= 256,
              b"InitializeProcThreadAttributeList: asked for its size, it gives one");
        let list = info.as_mut_ptr();
        let mut have = 256usize;
        check(InitializeProcThreadAttributeList(list, 1, 0, &mut have) == 1, b"  and initialises in that much");
        let mut parent: Handle = GetCurrentProcess();
        let null = core::ptr::null_mut();
        check(UpdateProcThreadAttribute(list, 0, 0x20000, &mut parent as *mut Handle as *mut c_void, 8, null,
                                        core::ptr::null_mut()) == 1,
              b"UpdateProcThreadAttribute records one");
        set_last_error(0);
        check(UpdateProcThreadAttribute(list, 0, 0x20002, &mut parent as *mut Handle as *mut c_void, 8, null,
                                        core::ptr::null_mut()) == 0
                  && last_error() == ERROR_INSUFFICIENT_BUFFER,
              b"  and a second, past the count it was made for, is refused");
        DeleteProcThreadAttributeList(list);

        set_last_error(0);
        let mut pi = [0u64; 3];
        check(CreateProcessW(core::ptr::null(), core::ptr::null(), null, null, 0, 0, null, core::ptr::null(),
                             null, pi.as_mut_ptr() as *mut c_void) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"CreateProcessW with nothing to run: ERROR_INVALID_PARAMETER");
        set_last_error(0);
        static mut STARTUP: [u8; 104] = [0; 104];
        let startup = &mut *core::ptr::addr_of_mut!(STARTUP);
        startup[0] = 104;
        check(CreateProcessW(w!("NOSUCH.EXE").as_ptr(), core::ptr::null(), null, null, 0, 0, null,
                             core::ptr::null(), startup.as_mut_ptr() as *mut c_void,
                             pi.as_mut_ptr() as *mut c_void) == 0 && last_error() != 0,
              b"CreateProcessW of a program that is not there fails with an error");

        let me = OpenThread(0x1F_FFFF, 0, GetCurrentThreadId());
        check(!me.is_null() && WaitForSingleObject(me, 0) == WAIT_TIMEOUT,
              b"OpenThread on this thread: a handle that waits on a running thread");
        set_last_error(0);
        check(OpenThread(0x1F_FFFF, 0, 0).is_null() && last_error() == ERROR_INVALID_PARAMETER,
              b"OpenThread(0): ERROR_INVALID_PARAMETER");
        set_last_error(0);
        check(Thread32First(INVALID, info.as_mut_ptr() as *mut c_void) == 0 && last_error() == ERROR_INVALID_HANDLE,
              b"Thread32First: no snapshot can be made here, so ERROR_INVALID_HANDLE");
        let t = CreateThread(null, 0, ends_itself as *const () as usize, null, 0, core::ptr::null_mut());
        let mut code = 0u32;
        check(!t.is_null() && WaitForSingleObject(t, 5000) == 0 && GetExitCodeThread(t, &mut code) == 1 && code == 7,
              b"FreeLibraryAndExitThread ends the thread with its code");
        CloseHandle(t);

        let exe = w!("APITEST.EXE").as_ptr();
        let attrs = GetFileAttributesW(exe);
        check(attrs != u32::MAX && SetFileAttributesW(exe, attrs & !0x10) == 1,
              b"SetFileAttributesW to the attributes it already has: nothing to change, TRUE");
        if attrs & 1 == 0 {
            set_last_error(0);
            check(SetFileAttributesW(exe, (attrs & !0x10) | 1) == 0 && last_error() == ERROR_NOT_SUPPORTED,
                  b"  making it read-only cannot be done yet: ERROR_NOT_SUPPORTED, not a pretend success");
            check(SetFileAttributesW(exe, 0x80) == (attrs & 7 == 0) as i32,
                  b"  FILE_ATTRIBUTE_NORMAL on a file with none of the three: TRUE");
        }
        set_last_error(0);
        check(SetFileAttributesW(w!("NOSUCH.EXE").as_ptr(), 0x80) == 0 && last_error() == ERROR_FILE_NOT_FOUND,
              b"  on a file that is not there: ERROR_FILE_NOT_FOUND");
    }
}

static mut PROCESSORS: [u8; 4096] = [0; 4096];

fn processors() {
    section(b"kernel32: processors");
    unsafe {
        let info = &mut *core::ptr::addr_of_mut!(BYTES);
        GetSystemInfo(info.as_mut_ptr());
        let n = u32::from_le_bytes([info[32], info[33], info[34], info[35]]);
        let mut len = 0u32;
        set_last_error(0);
        check(GetLogicalProcessorInformationEx(0xFFFF, core::ptr::null_mut(), &mut len) == 0
                  && last_error() == ERROR_INSUFFICIENT_BUFFER && len > 0 && len <= 4096,
              b"GetLogicalProcessorInformationEx: asked for its size, it gives one");
        let buf = &mut *core::ptr::addr_of_mut!(PROCESSORS);
        let mut room = 4096u32;
        check(GetLogicalProcessorInformationEx(0xFFFF, buf.as_mut_ptr(), &mut room) == 1 && room == len,
              b"  and fills that much");
        let (mut at, mut cores, mut groups, mut active, mut packages) = (0usize, 0u32, 0u32, 0u32, 0u32);
        let mut sized = true;
        while at < len as usize {
            let kind = u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
            let size = u32::from_le_bytes([buf[at + 4], buf[at + 5], buf[at + 6], buf[at + 7]]) as usize;
            if size == 0 {
                sized = false;
                break;
            }
            match kind {
                0 => cores += 1,
                3 => packages += 1,
                4 => {
                    groups += 1;
                    active = buf[at + 8 + 24 + 1] as u32;
                }
                _ => {}
            }
            at += size;
        }
        check(sized && at == len as usize, b"  records whose sizes add up to the length");
        check_val(cores == n && packages == 1 && groups == 1 && active == n,
                  b"  a core per processor GetSystemInfo counts, one package, one group", cores as u64);
        let (mut mine, mut system) = (0usize, 0usize);
        GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut system);
        check(SetThreadAffinityMask(GetCurrentThread(), usize::MAX) == mine,
              b"SetThreadAffinityMask with every processor: the previous mask is the process's");
        check_val(n > 64 || mine.count_ones() == n, b"  which is as many as GetSystemInfo counts", mine as u64);
        set_last_error(0);
        check(SetThreadAffinityMask(GetCurrentThread(), !mine) == 0 && last_error() == ERROR_INVALID_PARAMETER,
              b"  and a mask outside the process's: ERROR_INVALID_PARAMETER");
    }
}

fn ms_since(start: u64) -> u64 {
    let (mut now, mut hz) = (0u64, 0u64);
    unsafe {
        QueryPerformanceCounter(&mut now);
        QueryPerformanceFrequency(&mut hz);
    }
    (now - start) * 1000 / hz.max(1)
}

fn timers() {
    section(b"kernel32: waitable timers");
    unsafe {
        let null = core::ptr::null_mut();
        let t = CreateWaitableTimerExW(null, core::ptr::null(), 0, 0x1F_0003);
        check(!t.is_null(), b"CreateWaitableTimerExW: a synchronisation timer");
        let due = -200_000i64; // 20 ms from now
        let mut start = 0u64;
        QueryPerformanceCounter(&mut start);
        check(SetWaitableTimer(t, &due, 0, null, null, 0) == 1, b"SetWaitableTimer, 20 ms from now");
        check(WaitForSingleObject(t, 0) == WAIT_TIMEOUT, b"  not signalled yet");
        let r = WaitForSingleObject(t, 2000);
        let took = ms_since(start);
        check_val(r == 0 && took >= 19 && took < 1000, b"  a wait ends when it fires, after 20 ms", took);
        check(WaitForSingleObject(t, 0) == WAIT_TIMEOUT, b"  and the wait reset it, being a synchronisation timer");

        let m = CreateWaitableTimerW(null, 1, core::ptr::null());
        let due = -100_000i64;
        SetWaitableTimer(m, &due, 10, null, null, 0);
        check(WaitForSingleObject(m, 2000) == 0 && WaitForSingleObject(m, 0) == 0,
              b"a manual-reset periodic timer fires and stays signalled");
        check(CancelWaitableTimer(m) == 1, b"CancelWaitableTimer");
        // A completion routine: queued to this thread when the timer
        // fires, run at its next alertable wait with the argument.
        TIMER_ROUTINE_ARG.store(0, core::sync::atomic::Ordering::SeqCst);
        let soon = -100_000i64;
        check(SetWaitableTimer(m, &soon, 0, timer_routine as *const () as usize as *mut c_void,
                               0x77 as *mut c_void, 0) == 1,
              b"SetWaitableTimer with a completion routine");
        check(TIMER_ROUTINE_ARG.load(core::sync::atomic::Ordering::SeqCst) == 0,
              b"  the routine has not run before the thread waits alertably");
        let r = SleepEx(2000, 1);
        check(r == 0xC0 && TIMER_ROUTINE_ARG.load(core::sync::atomic::Ordering::SeqCst) == 0x77
                  && TIMER_ROUTINE_THREAD.load(core::sync::atomic::Ordering::SeqCst) == GetCurrentThreadId(),
              b"  an alertable SleepEx runs it on this thread with its argument: WAIT_IO_COMPLETION");
        CloseHandle(t);
        CloseHandle(m);
    }
}

fn names() {
    section(b"kernel32: named objects");
    unsafe {
        let null = core::ptr::null_mut();
        set_last_error(99);
        let a = CreateMutexW(null, 0, w!("apitest-mutex").as_ptr());
        check(!a.is_null() && last_error() == 0, b"CreateMutexW with a new name: made, last error 0");
        let b = CreateMutexW(null, 0, w!("apitest-mutex").as_ptr());
        check(!b.is_null() && last_error() == ERROR_ALREADY_EXISTS,
              b"  the same name again: the same mutex, ERROR_ALREADY_EXISTS");
        let c = OpenMutexW(0x1F_0001, 0, w!("apitest-mutex").as_ptr());
        check(!c.is_null(), b"OpenMutexW finds it by name");
        set_last_error(0);
        check(OpenMutexW(0x1F_0001, 0, w!("apitest-nothing").as_ptr()).is_null()
                  && last_error() == ERROR_FILE_NOT_FOUND,
              b"OpenMutexW of a name nothing has: ERROR_FILE_NOT_FOUND");
        set_last_error(0);
        check(OpenSemaphoreW(0x1F_0003, 0, w!("apitest-mutex").as_ptr()).is_null()
                  && last_error() == ERROR_INVALID_HANDLE,
              b"OpenSemaphoreW of a mutex's name: ERROR_INVALID_HANDLE");
        check(WaitForSingleObject(a, 0) == 0 && ReleaseMutex(c) == 1,
              b"  taken through one handle, released through another: one mutex");
        CloseHandle(a);
        CloseHandle(b);
        let d = OpenMutexW(0x1F_0001, 0, w!("apitest-mutex").as_ptr());
        check(!d.is_null(), b"  still there while a handle is open");
        CloseHandle(c);
        CloseHandle(d);
        check(OpenMutexW(0x1F_0001, 0, w!("apitest-mutex").as_ptr()).is_null(),
              b"  and gone, name and all, when the last is closed");
        let owned = CreateMutexExW(null, w!("apitest-owned").as_ptr(), 1, 0x1F_0001);
        check(!owned.is_null() && ReleaseMutex(owned) == 1,
              b"CreateMutexExW with CREATE_MUTEX_INITIAL_OWNER: owned");
        CloseHandle(owned);
        let s = CreateSemaphoreW(null, 0, 5, w!("apitest-sem").as_ptr());
        let s2 = OpenSemaphoreW(0x1F_0003, 0, w!("apitest-sem").as_ptr());
        let mut before = -1i32;
        check(!s2.is_null() && ReleaseSemaphore(s2, 2, &mut before) == 1 && before == 0
                  && WaitForSingleObject(s, 0) == 0 && WaitForSingleObject(s, 0) == 0
                  && WaitForSingleObject(s, 0) == WAIT_TIMEOUT,
              b"OpenSemaphoreW: released through the opened handle, taken through the first");
        CloseHandle(s);
        CloseHandle(s2);
    }
}

fn no_writing() -> bool {
    unsafe {
        let line = GetCommandLineA();
        let mut n = 0;
        while *line.add(n) != 0 {
            if n >= 6 && core::slice::from_raw_parts(line.add(n - 6), 7) == b"nowrite" {
                return true;
            }
            n += 1;
        }
        false
    }
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

unsafe fn write_file(name: *const u16, bytes: &[u8]) -> bool {
    unsafe {
        let h = CreateFileW(name, GENERIC_WRITE, 0, core::ptr::null_mut(), 2, 0x80, core::ptr::null_mut());
        if h == INVALID {
            return false;
        }
        let mut put = 0u32;
        let ok = WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut put, core::ptr::null_mut()) == 1;
        CloseHandle(h);
        ok && put as usize == bytes.len()
    }
}

unsafe fn file_is(name: *const u16, bytes: &[u8]) -> bool {
    unsafe {
        let h = CreateFileW(name, GENERIC_READ, 1, core::ptr::null_mut(), 3, 0, core::ptr::null_mut());
        if h == INVALID {
            return false;
        }
        let mut got = [0u8; 32];
        let mut n = 0u32;
        let ok = ReadFile(h, got.as_mut_ptr(), 32, &mut n, core::ptr::null_mut()) == 1;
        CloseHandle(h);
        ok && &got[..n as usize] == bytes
    }
}

fn files() {
    section(b"kernel32: copying and replacing files");
    if no_writing() {
        crate::say(b"  (told not to write files on this machine - skipped)\n");
        return;
    }
    unsafe {
        let (one, two, copy, backup) = (w!("APITEST1.TMP").as_ptr(), w!("APITEST2.TMP").as_ptr(),
                                        w!("APITESTC.TMP").as_ptr(), w!("APITESTB.TMP").as_ptr());
        for n in [one, two, copy, backup] {
            DeleteFileW(n);
        }
        check(write_file(one, b"hello") && write_file(two, b"world"), b"two files written");
        check(CopyFileW(one, copy, 1) == 1 && file_is(copy, b"hello"), b"CopyFileW makes a copy with the same bytes");
        set_last_error(0);
        check(CopyFileW(two, copy, 1) == 0 && last_error() == ERROR_FILE_EXISTS && file_is(copy, b"hello"),
              b"  and refuses to overwrite when told to fail if it exists: ERROR_FILE_EXISTS");
        set_last_error(0);
        check(CopyFileW(w!("APITESTX.TMP").as_ptr(), copy, 0) == 0 && last_error() == ERROR_FILE_NOT_FOUND,
              b"  a source that is not there: ERROR_FILE_NOT_FOUND");
        let null = core::ptr::null_mut();
        check(ReplaceFileW(copy, two, backup, 0, null, null) == 1, b"ReplaceFileW with a backup name");
        check(file_is(copy, b"world") && file_is(backup, b"hello") && GetFileAttributesW(two) == u32::MAX,
              b"  the replacement in place, the old file under the backup name, the replacement's name gone");
        set_last_error(0);
        check(ReplaceFileW(w!("APITESTX.TMP").as_ptr(), one, core::ptr::null(), 0, null, null) == 0
                  && last_error() == ERROR_FILE_NOT_FOUND,
              b"ReplaceFileW of a file that is not there: ERROR_FILE_NOT_FOUND");
        check(ReplaceFileW(copy, one, core::ptr::null(), 0, null, null) == 1 && file_is(copy, b"hello"),
              b"ReplaceFileW with no backup");
        for n in [one, two, copy, backup] {
            DeleteFileW(n);
        }
    }
}

/// OVERLAPPED: status, count, offset low and high, event.
static mut OV: [usize; 4] = [0; 4];

fn overlapped() {
    section(b"kernel32: overlapped reads");
    unsafe {
        let h = CreateFileW(w!("APITEST.EXE").as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), 3, 0x4000_0000,
                            core::ptr::null_mut());
        if !check(h != INVALID, b"APITEST.EXE opens for overlapped reading") {
            return;
        }
        let ov = &mut *core::ptr::addr_of_mut!(OV);
        let event = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        ov[2] = 0x3C;
        ov[3] = event as usize;
        let mut word = [0u8; 4];
        let mut n = 0u32;
        check(ReadFile(h, word.as_mut_ptr(), 4, &mut n, ov.as_mut_ptr()) == 1 && n == 4,
              b"ReadFile with an OVERLAPPED at offset 0x3C");
        let pe = u32::from_le_bytes(word);
        let mut moved = 0u32;
        check(ov[0] == 0 && ov[1] == 4 && WaitForSingleObject(event, 0) == 0
                  && GetOverlappedResult(h, ov.as_mut_ptr(), &mut moved, 1) == 1 && moved == 4,
              b"  finished: status 0, four bytes, its event set, GetOverlappedResult agrees");
        ov[2] = pe as usize;
        check(ReadFile(h, word.as_mut_ptr(), 4, &mut n, ov.as_mut_ptr()) == 1 && &word == b"PE\0\0",
              b"  and a read at the offset that names reads the PE signature");
        let mut size = 0i64;
        GetFileSizeEx(h, &mut size);
        ov[2] = size as usize;
        set_last_error(0);
        check(ReadFile(h, word.as_mut_ptr(), 4, &mut n, ov.as_mut_ptr()) == 0 && last_error() == ERROR_HANDLE_EOF,
              b"ReadFile with an OVERLAPPED at the end: ERROR_HANDLE_EOF");
        set_last_error(0);
        check(GetOverlappedResult(h, ov.as_mut_ptr(), &mut moved, 0) == 0 && last_error() == ERROR_HANDLE_EOF
                  && moved == 0,
              b"  and GetOverlappedResult says the same");
        check(CancelIo(h) == 1, b"CancelIo: nothing in flight, TRUE");
        set_last_error(0);
        check(CancelIoEx(h, ov.as_mut_ptr()) == 0 && last_error() == ERROR_NOT_FOUND,
              b"CancelIoEx: every read here has finished, so ERROR_NOT_FOUND");
        CloseHandle(event);
        CloseHandle(h);
    }
}

#[inline(never)]
fn traced(skip: u32, frames: &mut [usize; 8], hash: &mut u32) -> u16 {
    let n = unsafe { RtlCaptureStackBackTrace(skip, 8, frames.as_mut_ptr(), hash) };
    core::hint::black_box(n)
}

#[inline(never)]
fn one_deeper(skip: u32, frames: &mut [usize; 8], hash: &mut u32) -> u16 {
    let n = traced(skip, frames, hash);
    core::hint::black_box(n)
}

fn back_traces() {
    section(b"kernel32: stack back-traces");
    let mut frames = [0usize; 8];
    let mut skipped = [0usize; 8];
    let (mut hash, mut hash2) = (0u32, 0u32);
    let n = one_deeper(0, &mut frames, &mut hash);
    let m = one_deeper(1, &mut skipped, &mut hash2);
    let base = unsafe { GetModuleHandleW(core::ptr::null()) } as usize;
    let inside = |a: usize| a > base && a < base + 0x100_0000;
    check_val(n >= 3 && inside(frames[0]) && inside(frames[1]) && inside(frames[2]),
              b"RtlCaptureStackBackTrace: at least three frames, each in this program", n as u64);
    let sum = frames[..n as usize].iter().fold(0u32, |s, &f| s.wrapping_add(f as u32));
    check(hash == sum, b"  its hash is the sum of the addresses");
    // Above the first two frames the second walk came from another call
    // site in this function, and above that the same callers again.
    let above = n.min(m + 1) as usize;
    check((m + 1 == n || m == 8) && m >= 2 && skipped[0] == frames[1] && inside(skipped[1])
              && skipped[2..above - 1] == frames[3..above],
          b"  and skipping one starts a frame further up");
    let mut frames2 = [0usize; 8];
    let mut h3 = 0u32;
    let n2 = traced(0, &mut frames2, &mut h3);
    check(n2 >= 2 && frames2[0] == frames[0] && frames2[1] != frames[1] && inside(frames2[1]),
          b"  called from elsewhere, the same first frame and a different caller");
}
