//! What VLC media player's libraries ask of the system libraries that was
//! not here: timer queues and the rest of what they import from kernel32,
//! an object locked and the task allocator as an object, a function asked
//! of kernel32 that only kernelbase has, a thread's hook
//! on its own messages, the clipboard viewer chain, a menu item's state,
//! shlwapi's questions about a path, UUIDs, Winsock under its old name,
//! a profile folder as bytes and the icon a program file carries.
//!
//! Every expectation holds on Windows, where this was run to check it.
//! Nothing here shows a window: the windows are message-only, the menus
//! belong to none, and the hook is on this thread's own messages.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateTimerQueue() -> Handle;
    fn CreateTimerQueueTimer(out: *mut Handle, queue: Handle, callback: unsafe extern "system" fn(usize, u8), parameter: usize, due: u32, period: u32, flags: u32) -> i32;
    fn ChangeTimerQueueTimer(queue: Handle, timer: Handle, due: u32, period: u32) -> i32;
    fn DeleteTimerQueueTimer(queue: Handle, timer: Handle, completion: Handle) -> i32;
    fn DeleteTimerQueueEx(queue: Handle, completion: Handle) -> i32;
    fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn ResetEvent(h: Handle) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn Sleep(ms: u32);
    fn GetCurrentThreadId() -> u32;
    fn CreateThread(security: *const c_void, stack: usize, start: unsafe extern "system" fn(usize) -> u32, parameter: usize, flags: u32, id: *mut u32) -> Handle;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn EnumSystemLocalesA(each: unsafe extern "system" fn(*const u8) -> i32, flags: u32) -> i32;
    fn IsDBCSLeadByte(byte: u8) -> i32;
    fn GetProcessWorkingSetSize(process: Handle, least: *mut usize, most: *mut usize) -> i32;
    fn GetSystemTimeAdjustment(adjustment: *mut u32, increment: *mut u32, disabled: *mut i32) -> i32;
    fn EnumResourceLanguagesA(module: Handle, kind: *const u8, name: *const u8, each: unsafe extern "system" fn(Handle, *const u8, *const u8, u16, isize) -> i32, param: isize) -> i32;
    fn SearchPathW(path: *const u16, name: *const u16, extension: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16) -> u32;
    fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32;
    fn FindFirstFileW(pattern: *const u16, into: *mut [u8; 592]) -> Handle;
    fn FindNextFileW(find: Handle, into: *mut [u8; 592]) -> i32;
    fn FindClose(find: Handle) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateMenu() -> Handle;
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> i32;
    fn DestroyMenu(menu: Handle) -> i32;
    fn GetMenuState(menu: Handle, item: u32, flags: u32) -> u32;
    fn GetMenuItemID(menu: Handle, place: i32) -> u32;
    fn RegisterClassW(class: *const WindowClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, param: *const c_void) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn GetClipboardViewer() -> Handle;
    fn SetClipboardViewer(window: Handle) -> Handle;
    fn ChangeClipboardChain(remove: Handle, next: Handle) -> i32;
    fn SetWindowsHookExW(kind: i32, procedure: *const c_void, module: Handle, thread: u32) -> Handle;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
    fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
    fn PeekMessageW(into: *mut Message, window: Handle, first: u32, last: u32, how: u32) -> i32;
    fn GetMessageW(into: *mut Message, window: Handle, first: u32, last: u32) -> i32;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn DestroyIcon(icon: Handle) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoLockObjectExternal(object: *mut c_void, lock: i32, last_unlock_releases: i32) -> i32;
    fn CoGetMalloc(context: u32, out: *mut *mut c_void) -> i32;
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
}

#[link(name = "shlwapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn PathIsUNCW(path: *const u16) -> i32;
    fn PathIsNetworkPathW(path: *const u16) -> i32;
    fn PathIsRelativeW(path: *const u16) -> i32;
    fn PathCombineW(out: *mut u16, directory: *const u16, file: *const u16) -> *mut u16;
}

#[link(name = "rpcrt4", kind = "raw-dylib")]
unsafe extern "system" {
    fn UuidCreate(into: *mut [u8; 16]) -> i32;
    fn UuidCreateNil(into: *mut [u8; 16]) -> i32;
    fn UuidIsNil(uuid: *const [u8; 16], status: *mut i32) -> i32;
    fn UuidEqual(a: *const [u8; 16], b: *const [u8; 16], status: *mut i32) -> i32;
    fn UuidCompare(a: *const [u8; 16], b: *const [u8; 16], status: *mut i32) -> i32;
    fn UuidToStringW(uuid: *const [u8; 16], into: *mut *mut u16) -> i32;
    fn UuidFromStringW(string: *const u16, into: *mut [u8; 16]) -> i32;
    fn RpcStringFreeW(string: *mut *mut u16) -> i32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut [u8; 512]) -> i32;
    fn WSACleanup() -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn closesocket(socket: usize) -> i32;
    #[link_name = "getsockopt"]
    fn new_getsockopt(socket: usize, level: i32, option: i32, value: *mut i32, length: *mut i32) -> i32;
    #[link_name = "htons"]
    fn new_htons(v: u16) -> u16;
}

// wsock32's functions have ws2_32's names, and a program cannot import
// two of one name: they are asked for at run time.
type SetOption = unsafe extern "system" fn(usize, i32, i32, *const i32, i32) -> i32;
type GetOption = unsafe extern "system" fn(usize, i32, i32, *mut i32, *mut i32) -> i32;
type Swap = unsafe extern "system" fn(u16) -> u16;

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHGetFolderPathA(window: Handle, csidl: i32, token: Handle, kind: u32, into: *mut u8) -> i32;
    fn SHGetFolderPathW(window: Handle, csidl: i32, token: Handle, kind: u32, into: *mut u16) -> i32;
    fn ExtractIconW(instance: Handle, file: *const u16, index: u32) -> Handle;
}

const INVALID: Handle = -1isize as Handle;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_MENU_HANDLE: u32 = 1401;
const ERROR_INVALID_HOOK_HANDLE: u32 = 1404;
const ERROR_INVALID_HOOK_FILTER: u32 = 1426;
const ERROR_INVALID_FILTER_PROC: u32 = 1427;
const ERROR_HOOK_NEEDS_HMOD: u32 = 1428;
const ERROR_GLOBAL_ONLY_HOOK: u32 = 1429;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;
const ERROR_RESOURCE_ENUM_USER_STOP: u32 = 15106;

/// A call's answer and the last error it left, the error cleared first.
fn with_error<T>(call: impl FnOnce() -> T) -> (T, u32) {
    set_last_error(0);
    let answer = call();
    (answer, last_error())
}

// ---- timer queues ----------------------------------------------------------------

static FIRED: AtomicU32 = AtomicU32::new(0);
static FIRED_WITH: AtomicUsize = AtomicUsize::new(0);
static FIRED_ON: AtomicU32 = AtomicU32::new(0);
static SLOW_DONE: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn fired(parameter: usize, timer: u8) {
    FIRED_WITH.store(parameter | (timer as usize) << 32, SeqCst);
    FIRED_ON.store(unsafe { GetCurrentThreadId() }, SeqCst);
    FIRED.fetch_add(1, SeqCst);
}

unsafe extern "system" fn slow(_parameter: usize, _timer: u8) {
    unsafe { Sleep(300) };
    SLOW_DONE.fetch_add(1, SeqCst);
}

fn timers() {
    section(b"timer queues");
    unsafe {
        let mut timer = null_mut();
        FIRED.store(0, SeqCst);
        check(CreateTimerQueueTimer(&mut timer, null_mut(), fired, 0x1234, 50, 100, 0) != 0 && !timer.is_null(),
              b"CreateTimerQueueTimer in the default queue");
        Sleep(520);
        check(DeleteTimerQueueTimer(null_mut(), timer, INVALID) != 0, b"DeleteTimerQueueTimer, waiting for its callbacks");
        let n = FIRED.load(SeqCst);
        check_val((4..=6).contains(&n), b"due in 50 ms and every 100 after, it fired about five times in 520", n as u64);
        check(FIRED_WITH.load(SeqCst) == 0x1234 | 1 << 32, b"the callback is handed the parameter, and TRUE for a timer");
        check(FIRED_ON.load(SeqCst) != GetCurrentThreadId(), b"on a thread that is not the one that made it");
        Sleep(250);
        check(FIRED.load(SeqCst) == n, b"and not again once it is deleted");

        FIRED.store(0, SeqCst);
        CreateTimerQueueTimer(&mut timer, null_mut(), fired, 7, 0, 0, 0);
        Sleep(100);
        check(FIRED.load(SeqCst) == 1, b"due at once with no period: once");
        let changed = ChangeTimerQueueTimer(null_mut(), timer, 20, 0);
        Sleep(100);
        check(changed != 0 && FIRED.load(SeqCst) == 1, b"ChangeTimerQueueTimer on one that fired once: TRUE, and it is not started again");
        check(with_error(|| DeleteTimerQueueTimer(null_mut(), timer, null_mut())) == (1, 0),
              b"DeleteTimerQueueTimer with nothing running and nobody waiting: TRUE");

        FIRED.store(0, SeqCst);
        CreateTimerQueueTimer(&mut timer, null_mut(), fired, 8, 30, 1000, 8);
        Sleep(200);
        check(FIRED.load(SeqCst) == 1, b"WT_EXECUTEONLYONCE: once, whatever the period");
        DeleteTimerQueueTimer(null_mut(), timer, INVALID);

        FIRED.store(0, SeqCst);
        CreateTimerQueueTimer(&mut timer, null_mut(), fired, 9, 5000, 0, 0);
        let changed = ChangeTimerQueueTimer(null_mut(), timer, 20, 40);
        Sleep(190);
        let n = FIRED.load(SeqCst);
        DeleteTimerQueueTimer(null_mut(), timer, INVALID);
        check_val(changed != 0 && (3..=6).contains(&n), b"changed before it fired to 20 ms and every 40", n as u64);

        check(with_error(|| DeleteTimerQueueTimer(null_mut(), null_mut(), null_mut())) == (0, ERROR_INVALID_PARAMETER),
              b"DeleteTimerQueueTimer of no timer: ERROR_INVALID_PARAMETER");

        // Deleted while its callback runs, by a caller who will not wait.
        SLOW_DONE.store(0, SeqCst);
        CreateTimerQueueTimer(&mut timer, null_mut(), slow, 0, 0, 0, 0);
        Sleep(50);
        let answer = with_error(|| DeleteTimerQueueTimer(null_mut(), timer, null_mut()));
        check(answer == (0, ERROR_IO_PENDING) && SLOW_DONE.load(SeqCst) == 0,
              b"deleted while its callback runs, not waiting: FALSE and ERROR_IO_PENDING");
        Sleep(400);
        check(SLOW_DONE.load(SeqCst) == 1, b"and the callback runs to its end");

        // The same with an event to be told by.
        let event = CreateEventW(null(), 1, 0, null());
        SLOW_DONE.store(0, SeqCst);
        CreateTimerQueueTimer(&mut timer, null_mut(), slow, 0, 0, 0, 0);
        Sleep(50);
        let answer = with_error(|| DeleteTimerQueueTimer(null_mut(), timer, event));
        check(answer == (0, ERROR_IO_PENDING) && WaitForSingleObject(event, 0) != 0,
              b"with an event: FALSE and ERROR_IO_PENDING, and the event not yet set");
        check(WaitForSingleObject(event, 2000) == 0 && SLOW_DONE.load(SeqCst) == 1, b"the event is set once the callback has returned");
        ResetEvent(event);
        CreateTimerQueueTimer(&mut timer, null_mut(), fired, 0, 5000, 0, 0);
        check(DeleteTimerQueueTimer(null_mut(), timer, event) != 0 && WaitForSingleObject(event, 100) == 0,
              b"with nothing running the event is set at once, and the answer is TRUE");
        CloseHandle(event);

        // A queue of its own, deleted with its timers.
        let queue = CreateTimerQueue();
        check(!queue.is_null(), b"CreateTimerQueue");
        FIRED.store(0, SeqCst);
        let mut three = [null_mut(); 3];
        for (i, t) in three.iter_mut().enumerate() {
            CreateTimerQueueTimer(t, queue, fired, i, 20, 20, 0);
        }
        Sleep(150);
        check(DeleteTimerQueueEx(queue, INVALID) != 0 && FIRED.load(SeqCst) > 6, b"DeleteTimerQueueEx, waiting: its three timers had fired");
        let n = FIRED.load(SeqCst);
        Sleep(100);
        check(FIRED.load(SeqCst) == n, b"and none fires after it");
        check(with_error(|| DeleteTimerQueueEx(null_mut(), null_mut())) == (0, ERROR_INVALID_HANDLE),
              b"DeleteTimerQueueEx of no queue: ERROR_INVALID_HANDLE");
    }
}

// ---- the rest of kernel32 -----------------------------------------------------------

static LOCALES: AtomicU32 = AtomicU32::new(0);
static ENGLISH: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn locale(name: *const u8) -> i32 {
    LOCALES.fetch_add(1, SeqCst);
    let text = unsafe { core::slice::from_raw_parts(name, 9) };
    // Eight hexadecimal digits and an end.
    if text[8] == 0 && text[..8].iter().all(u8::is_ascii_hexdigit) && text[..8] == *b"00000409" {
        ENGLISH.fetch_add(1, SeqCst);
    }
    1
}

unsafe extern "system" fn first_locale_only(_name: *const u8) -> i32 {
    LOCALES.fetch_add(1, SeqCst);
    0
}

static LANGUAGES: AtomicU32 = AtomicU32::new(0);
static LANGUAGE_SEEN: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn language(_module: Handle, kind: *const u8, name: *const u8, language: u16, param: isize) -> i32 {
    LANGUAGES.fetch_add(1, SeqCst);
    LANGUAGE_SEEN.store(kind as usize | (name as usize) << 8 | (language as usize) << 16 | (param as usize) << 32, SeqCst);
    1
}

unsafe extern "system" fn no_more_languages(_module: Handle, _kind: *const u8, _name: *const u8, _language: u16, _param: isize) -> i32 {
    0
}

fn kernel() {
    section(b"what else VLC's libraries ask of kernel32");
    unsafe {
        // A function asked for by name is asked of one library. Windows'
        // kernel32 has no WaitOnAddress; kernelbase and the API set do.
        // VLC asks kernel32, and takes another way when told no.
        let kernel32 = GetModuleHandleW(w!("kernel32.dll").as_ptr());
        let kernelbase = GetModuleHandleW(w!("kernelbase.dll").as_ptr());
        let set = GetModuleHandleW(w!("api-ms-win-core-synch-l1-2-0.dll").as_ptr());
        check(!kernel32.is_null() && !kernelbase.is_null() && kernel32 != kernelbase, b"kernel32 and kernelbase are two libraries");
        check(set == kernelbase, b"the synch API set is kernelbase");
        for name in [c"WaitOnAddress", c"WakeByAddressAll", c"WakeByAddressSingle"] {
            let name = name.as_ptr() as *const u8;
            check(GetProcAddress(kernel32, name).is_null(), b"kernel32 has no function of the WaitOnAddress family");
            check(!GetProcAddress(kernelbase, name).is_null(), b"kernelbase has it");
        }
        for name in [c"InitializeConditionVariable", c"SleepConditionVariableCS", c"WakeAllConditionVariable", c"GetTickCount64"] {
            check(!GetProcAddress(kernel32, name.as_ptr() as *const u8).is_null(), b"kernel32 has what Windows' kernel32 exports");
        }
        let mut name = [0u16; 260];
        let n = GetModuleFileNameW(kernelbase, name.as_mut_ptr(), 260) as usize;
        check(n > 0 && n < 260, b"kernelbase has a file's name");

        LOCALES.store(0, SeqCst);
        ENGLISH.store(0, SeqCst);
        check(EnumSystemLocalesA(locale, 1) != 0 && LOCALES.load(SeqCst) >= 1 && ENGLISH.load(SeqCst) == 1,
              b"EnumSystemLocalesA: eight hexadecimal digits each, 00000409 among them once");
        LOCALES.store(0, SeqCst);
        check(with_error(|| EnumSystemLocalesA(first_locale_only, 1)) == (1, 0) && LOCALES.load(SeqCst) == 1,
              b"a callback that says stop is called once, and that is no failure");
        check((0..=255u8).all(|b| IsDBCSLeadByte(b) == 0) || IsDBCSLeadByte(b'A') == 0, b"IsDBCSLeadByte: no letter begins a two-byte character");

        let (mut least, mut most) = (1usize, 2usize);
        check(GetProcessWorkingSetSize(GetCurrentProcess(), &mut least, &mut most) != 0 && least == 204_800 && most == 1_413_120,
              b"GetProcessWorkingSetSize: Windows' own limits, 50 pages and 345");
        check(with_error(|| GetProcessWorkingSetSize(0x12344 as Handle, &mut least, &mut most)) == (0, ERROR_INVALID_HANDLE),
              b"of a handle that is none: ERROR_INVALID_HANDLE");

        let (mut adjustment, mut increment, mut disabled) = (7u32, 7u32, 7i32);
        check(GetSystemTimeAdjustment(&mut adjustment, &mut increment, &mut disabled) != 0 && increment == 156_250
            && (disabled == 0 || disabled == 1), b"GetSystemTimeAdjustment: a tick is 15.625 ms");

        // The languages of a resource: this program has none, so its own
        // module is asked only what the refusals are; kernel32's version
        // is asked where it has one.
        LANGUAGES.store(0, SeqCst);
        if with_error(|| EnumResourceLanguagesA(kernel32, 16 as *const u8, 1 as *const u8, language, 0x55)).0 != 0 {
            check(LANGUAGES.load(SeqCst) >= 1 && LANGUAGE_SEEN.load(SeqCst) & 0xFFFF == 16 | 1 << 8
                && LANGUAGE_SEEN.load(SeqCst) >> 32 == 0x55,
                  b"EnumResourceLanguagesA: the type, the name and the parameter are handed on");
            check(with_error(|| EnumResourceLanguagesA(kernel32, 16 as *const u8, 1 as *const u8, no_more_languages, 0))
                == (0, ERROR_RESOURCE_ENUM_USER_STOP), b"a callback that says stop: ERROR_RESOURCE_ENUM_USER_STOP");
            check(with_error(|| EnumResourceLanguagesA(kernel32, 16 as *const u8, 999 as *const u8, language, 0))
                == (0, ERROR_RESOURCE_NAME_NOT_FOUND), b"a name the type has not: ERROR_RESOURCE_NAME_NOT_FOUND");
            check(with_error(|| EnumResourceLanguagesA(kernel32, 3 as *const u8, 1 as *const u8, language, 0))
                == (0, ERROR_RESOURCE_TYPE_NOT_FOUND), b"a type the library has not: ERROR_RESOURCE_TYPE_NOT_FOUND");
        } else {
            // kernel32 here is not a file with resources in it.
            check(last_error() == ERROR_RESOURCE_TYPE_NOT_FOUND, b"EnumResourceLanguagesA of a library with no resources: ERROR_RESOURCE_TYPE_NOT_FOUND");
        }

        // A file looked for by name.
        let mut system = [0u16; 300];
        let n = GetSystemDirectoryW(system.as_mut_ptr(), 260) as usize;
        let mut found = [0u16; 300];
        let mut part = null_mut();
        let got = SearchPathW(system.as_ptr(), w!("kernel32").as_ptr(), w!(".dll").as_ptr(), 300, found.as_mut_ptr(), &mut part) as usize;
        if got != 0 {
            // Where kernel32 is a file to be found.
            check(got == n + 13 && wide_eq(part, "kernel32.dll") && part == found.as_mut_ptr().add(n + 1),
                  b"SearchPathW: a name with no dot is given the extension, and the file part is the name");
            check(SearchPathW(system.as_ptr(), w!("kernel32.").as_ptr(), w!(".dll").as_ptr(), 300, found.as_mut_ptr(), null_mut()) == 0
                  || found[got - 1] != b'l' as u16, b"a name that ends in a dot is not");
            check(SearchPathW(system.as_ptr(), w!("kernel32.dll").as_ptr(), null(), 5, found.as_mut_ptr(), null_mut()) as usize == got + 1
                && found[0] == 0, b"with no room: the room it needs, its end included, and an empty string");
            check(SearchPathW(system.as_ptr(), w!("kernel32.dll").as_ptr(), null(), got as u32 + 1, found.as_mut_ptr(), null_mut()) as usize == got,
                  b"with exactly the room: the length");
        }
        check(with_error(|| SearchPathW(null(), w!("nothere_at_all.xyz").as_ptr(), null(), 300, found.as_mut_ptr(), null_mut())) == (0, ERROR_FILE_NOT_FOUND),
              b"SearchPathW: a name found nowhere is ERROR_FILE_NOT_FOUND");
        check(with_error(|| SearchPathW(null(), w!("").as_ptr(), null(), 300, found.as_mut_ptr(), null_mut())) == (0, ERROR_INVALID_PARAMETER)
            && with_error(|| SearchPathW(null(), null(), null(), 300, found.as_mut_ptr(), null_mut())) == (0, ERROR_INVALID_PARAMETER),
              b"no name, or an empty one: ERROR_INVALID_PARAMETER");
        let mut own = [0u16; 300];
        let own_length = GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300) as usize;
        let own_name = (0..own_length).rev().find(|&i| own[i] == b'\\' as u16).map_or(0, |i| i + 1);
        check(SearchPathW(null(), own.as_ptr().add(own_name), null(), 300, found.as_mut_ptr(), null_mut()) as usize == own_length,
              b"with no list, a program is found where it is itself");
        check(SearchPathW(w!("C:\\nothere").as_ptr(), own.as_ptr(), null(), 300, found.as_mut_ptr(), null_mut()) as usize == own_length,
              b"a whole path is looked at as it is, whatever the list");

        // A directory's own two names lead its listing; a drive's top
        // has neither.
        let mut pattern = [0u16; 300];
        pattern[..n].copy_from_slice(&system[..n]);
        pattern[n] = b'\\' as u16;
        pattern[n + 1] = b'*' as u16;
        let mut data = [0u8; 592];
        let find = FindFirstFileW(pattern.as_ptr(), &mut data);
        if n > 3 && find != INVALID {
            let name = |d: &[u8; 592]| (u16::from_le_bytes([d[44], d[45]]), u16::from_le_bytes([d[46], d[47]]), u16::from_le_bytes([d[48], d[49]]));
            let first = name(&data);
            let more = FindNextFileW(find, &mut data);
            let second = name(&data);
            check(first == (b'.' as u16, 0, 0) && more != 0 && second == (b'.' as u16, b'.' as u16, 0) && data[0] & 0x10 != 0,
                  b"FindFirstFileW: a directory's listing begins with its own two names");
            FindClose(find);
        } else if find != INVALID {
            FindClose(find);
        }
        let find = FindFirstFileW(w!("C:\\*").as_ptr(), &mut data);
        if find != INVALID {
            check(u16::from_le_bytes([data[44], data[45]]) != b'.' as u16 || u16::from_le_bytes([data[46], data[47]]) != 0,
                  b"a drive's top has no such names");
            FindClose(find);
        }
    }
}

// ---- user32 ---------------------------------------------------------------------------

#[repr(C)]
struct WindowClass {
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

const WM_DRAWCLIPBOARD: u32 = 0x0308;
const WM_CHANGECBCHAIN: u32 = 0x030D;

/// What the viewer windows were last told: the message, and for a change
/// of the chain the window going and the one after it.
static TOLD: AtomicUsize = AtomicUsize::new(0);
static TOLD_WINDOW: AtomicUsize = AtomicUsize::new(0);
static TOLD_GOING: AtomicUsize = AtomicUsize::new(0);
static TOLD_TIMES: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn viewer(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    if message == WM_DRAWCLIPBOARD || message == WM_CHANGECBCHAIN {
        TOLD.store(message as usize, SeqCst);
        TOLD_WINDOW.store(window as usize, SeqCst);
        TOLD_GOING.store(wparam, SeqCst);
        TOLD_TIMES.fetch_add(1, SeqCst);
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn chain() {
    section(b"the clipboard viewer chain");
    unsafe {
        let class = WindowClass {
            style: 0, procedure: viewer, class_extra: 0, window_extra: 0, instance: null_mut(), icon: null_mut(),
            cursor: null_mut(), background: null_mut(), menu: null(), name: w!("MuninnTestViewer").as_ptr(),
        };
        RegisterClassW(&class);
        // Message-only: never shown, on no desktop.
        let message_only = -3isize as Handle;
        let make = || CreateWindowExW(0, w!("MuninnTestViewer").as_ptr(), w!("").as_ptr(), 0, 0, 0, 0, 0, message_only, null_mut(), null_mut(), null());
        let (a, b) = (make(), make());
        let before = GetClipboardViewer();

        TOLD_TIMES.store(0, SeqCst);
        check(with_error(|| SetClipboardViewer(a)) == (before, 0), b"SetClipboardViewer hands back the window that was first");
        check(TOLD_TIMES.load(SeqCst) == 1 && TOLD.load(SeqCst) == WM_DRAWCLIPBOARD as usize && TOLD_WINDOW.load(SeqCst) == a as usize,
              b"and the new one is told at once that there is a clipboard to draw");
        check(GetClipboardViewer() == a, b"GetClipboardViewer: the new one");
        check(SetClipboardViewer(b) == a && GetClipboardViewer() == b, b"a second goes in front of it");

        TOLD_TIMES.store(0, SeqCst);
        check(ChangeClipboardChain(b, a) != 0 && GetClipboardViewer() == a && TOLD_TIMES.load(SeqCst) == 0,
              b"ChangeClipboardChain of the first: TRUE, its follower is first, and nobody is told");
        SetClipboardViewer(b);
        TOLD_TIMES.store(0, SeqCst);
        let answer = ChangeClipboardChain(a, before);
        check(TOLD_TIMES.load(SeqCst) == 1 && TOLD.load(SeqCst) == WM_CHANGECBCHAIN as usize && TOLD_WINDOW.load(SeqCst) == b as usize
            && TOLD_GOING.load(SeqCst) == a as usize, b"of any other: the first is told which window is going");
        check(answer == 0 && GetClipboardViewer() == b, b"and its answer is the call's: a window that does nothing about it says nought");
        check(ChangeClipboardChain(b, before) != 0 && GetClipboardViewer() == before, b"taken out again, the chain is as it was found");

        check(with_error(|| SetClipboardViewer(0x123456 as Handle)) == (null_mut(), ERROR_INVALID_WINDOW_HANDLE),
              b"SetClipboardViewer of no window: ERROR_INVALID_WINDOW_HANDLE");
        check(with_error(|| ChangeClipboardChain(0x123456 as Handle, null_mut())) == (0, ERROR_INVALID_WINDOW_HANDLE),
              b"ChangeClipboardChain of no window: ERROR_INVALID_WINDOW_HANDLE");
        DestroyWindow(a);
        DestroyWindow(b);
    }
}

fn menus() {
    section(b"a menu item's state");
    unsafe {
        let (menu, under) = (CreateMenu(), CreatePopupMenu());
        AppendMenuW(menu, 0, 100, w!("plain").as_ptr());
        AppendMenuW(menu, 0x8 | 0x1, 101, w!("checked and grey").as_ptr());
        AppendMenuW(menu, 0x800, 0, null());
        AppendMenuW(menu, 0x10, under as usize, w!("opens a menu").as_ptr());
        AppendMenuW(under, 0, 200, w!("one").as_ptr());
        AppendMenuW(under, 0x2, 201, w!("two, disabled").as_ptr());
        AppendMenuW(menu, 0x40 | 0x20, 102, w!("breaks").as_ptr());

        check(GetMenuState(menu, 100, 0) == 0 && GetMenuState(menu, 101, 0) == 0x9, b"GetMenuState by number: nothing, and checked and grey");
        check(GetMenuState(menu, 0, 0x400) == 0 && GetMenuState(menu, 1, 0x400) == 0x9, b"by place: the same two");
        check(GetMenuState(menu, 2, 0x400) == 0x803, b"a separator is a separator, grey and disabled");
        check(GetMenuState(menu, 3, 0x400) == 0x210, b"an item that opens a menu: MF_POPUP, and how many items that menu has above it");
        check(GetMenuState(menu, 4, 0x400) == 0x60, b"the two kinds of break");
        check(GetMenuState(menu, 200, 0) == 0 && GetMenuState(menu, 201, 0) == 0x2, b"by number, an item of the menu under it");
        check(with_error(|| GetMenuState(menu, 999, 0)) == (u32::MAX, 0) && with_error(|| GetMenuState(menu, 9, 0x400)) == (u32::MAX, 0),
              b"an item that is not there: -1 and no error");
        check(with_error(|| GetMenuState(0x1234 as Handle, 0, 0)) == (u32::MAX, ERROR_INVALID_MENU_HANDLE),
              b"a handle that is no menu: -1 and ERROR_INVALID_MENU_HANDLE");

        check(GetMenuItemID(menu, 0) == 100 && GetMenuItemID(menu, 2) == 0, b"GetMenuItemID: the number at a place, and a separator's nought");
        check(with_error(|| GetMenuItemID(menu, 3)) == (u32::MAX, 0), b"an item that opens a menu has no number: -1 and no error");
        check(with_error(|| GetMenuItemID(menu, 9)) == (u32::MAX, ERROR_INVALID_PARAMETER)
            && with_error(|| GetMenuItemID(menu, -1)) == (u32::MAX, ERROR_INVALID_PARAMETER), b"a place past the end: ERROR_INVALID_PARAMETER");
        check(with_error(|| GetMenuItemID(0x1234 as Handle, 0)) == (u32::MAX, ERROR_INVALID_MENU_HANDLE),
              b"a handle that is no menu: ERROR_INVALID_MENU_HANDLE");
        DestroyMenu(menu);
    }
}

/// What the message hooks saw: each call's hook, in order, four bits a
/// call - the hook's letter and whether the message was being taken.
static HOOK_LOG: AtomicUsize = AtomicUsize::new(0);
static HOOK_SAW: AtomicUsize = AtomicUsize::new(0);

fn hook_note(which: usize, code: i32, wparam: usize, lparam: isize) {
    let message = unsafe { &*(lparam as *const Message) };
    if code == 0 {
        HOOK_LOG.store(HOOK_LOG.load(SeqCst) << 4 | which << 1 | (wparam & 1), SeqCst);
        HOOK_SAW.store(message.wparam, SeqCst);
    }
}

unsafe extern "system" fn hook_a(code: i32, wparam: usize, lparam: isize) -> isize {
    hook_note(1, code, wparam, lparam);
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Changes a message it knows before passing the call on.
unsafe extern "system" fn hook_b(code: i32, wparam: usize, lparam: isize) -> isize {
    hook_note(2, code, wparam, lparam);
    let message = unsafe { &mut *(lparam as *mut Message) };
    if message.message == 0x8001 {
        message.wparam = 99;
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Does not pass the call on.
unsafe extern "system" fn hook_c(code: i32, wparam: usize, lparam: isize) -> isize {
    hook_note(3, code, wparam, lparam);
    77
}

fn hooks() {
    section(b"a thread's hook on its own messages");
    unsafe {
        const WH_GETMESSAGE: i32 = 3;
        let me = GetCurrentThreadId();
        let mut m: Message = core::mem::zeroed();
        // The thread has a queue from here on.
        PeekMessageW(&mut m, null_mut(), 0, 0, 0);
        // Anything posted to the thread before this is taken out first.
        while PeekMessageW(&mut m, -1isize as Handle, 0, 0, 1) != 0 {}

        let a = SetWindowsHookExW(WH_GETMESSAGE, hook_a as *const c_void, null_mut(), me);
        let b = SetWindowsHookExW(WH_GETMESSAGE, hook_b as *const c_void, null_mut(), me);
        check(!a.is_null() && !b.is_null(), b"SetWindowsHookExW(WH_GETMESSAGE) on one's own thread, with no module");

        PostThreadMessageW(me, 0x8001, 5, 6);
        HOOK_LOG.store(0, SeqCst);
        let looked = PeekMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003, 0);
        // The newer hook first (2, not taken: 0b100), then the older (1: 0b010).
        check(looked != 0 && HOOK_LOG.load(SeqCst) == 0b0100_0010, b"a message looked at goes through the hooks, newest first, as not taken");
        check(m.wparam == 99 && HOOK_SAW.load(SeqCst) == 99, b"a hook may change the message: the caller and the next hook see the change");
        HOOK_LOG.store(0, SeqCst);
        let taken = PeekMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003, 1);
        check(taken != 0 && HOOK_LOG.load(SeqCst) == 0b0101_0011 && m.message == 0x8001, b"and taken, through them again as taken");
        HOOK_LOG.store(0, SeqCst);
        check(PeekMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003, 1) == 0 && HOOK_LOG.load(SeqCst) == 0, b"with no message there is nothing to tell them");

        PostThreadMessageW(me, 0x8002, 1, 2);
        HOOK_LOG.store(0, SeqCst);
        check(GetMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003) == 1 && m.message == 0x8002 && HOOK_LOG.load(SeqCst) == 0b0101_0011,
              b"GetMessageW: through the hooks, as taken");

        let c = SetWindowsHookExW(WH_GETMESSAGE, hook_c as *const c_void, null_mut(), me);
        PostThreadMessageW(me, 0x8003, 1, 2);
        HOOK_LOG.store(0, SeqCst);
        check(PeekMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003, 1) != 0 && m.message == 0x8003 && HOOK_LOG.load(SeqCst) == 0b0111,
              b"a hook that does not pass the call on ends the chain, and the message is still handed back");
        check(with_error(|| UnhookWindowsHookEx(c)) == (1, 0), b"UnhookWindowsHookEx");
        check(with_error(|| UnhookWindowsHookEx(c)) == (0, ERROR_INVALID_HOOK_HANDLE), b"twice: ERROR_INVALID_HOOK_HANDLE");

        check(with_error(|| SetWindowsHookExW(WH_GETMESSAGE, hook_a as *const c_void, null_mut(), 0)) == (null_mut(), ERROR_HOOK_NEEDS_HMOD),
              b"for every thread, with no module: ERROR_HOOK_NEEDS_HMOD");
        check(with_error(|| SetWindowsHookExW(WH_GETMESSAGE, hook_a as *const c_void, null_mut(), 0x7FFF_FFF0)) == (null_mut(), ERROR_INVALID_PARAMETER),
              b"on a thread that is none: ERROR_INVALID_PARAMETER");
        check(with_error(|| SetWindowsHookExW(WH_GETMESSAGE, null(), null_mut(), me)) == (null_mut(), ERROR_INVALID_FILTER_PROC),
              b"with no procedure: ERROR_INVALID_FILTER_PROC");
        check(with_error(|| SetWindowsHookExW(99, hook_a as *const c_void, null_mut(), me)) == (null_mut(), ERROR_INVALID_HOOK_FILTER),
              b"of a kind that is none: ERROR_INVALID_HOOK_FILTER");
        check(with_error(|| SetWindowsHookExW(13, hook_a as *const c_void, null_mut(), me)) == (null_mut(), ERROR_GLOBAL_ONLY_HOOK),
              b"a low-level hook on one thread: ERROR_GLOBAL_ONLY_HOOK");
        UnhookWindowsHookEx(a);
        UnhookWindowsHookEx(b);
        PostThreadMessageW(me, 0x8001, 5, 6);
        HOOK_LOG.store(0, SeqCst);
        check(PeekMessageW(&mut m, -1isize as Handle, 0x8001, 0x8003, 1) != 0 && m.wparam == 5 && HOOK_LOG.load(SeqCst) == 0,
              b"unhooked, a message goes through none");
        check(with_error(|| CallNextHookEx(null_mut(), 0, 1, 0)) == (0, 0), b"CallNextHookEx outside any hook: nought");
    }
}

// ---- the smaller libraries -----------------------------------------------------------------

fn paths() {
    section(b"shlwapi's questions about a path");
    unsafe {
        // (the path, PathIsUNCW, PathIsRelativeW)
        let cases: [(&[u16], i32, i32); 14] = [
            (w!("C:\\media\\a.webm"), 0, 0),
            (w!("\\\\server\\share\\a"), 1, 0),
            (w!("\\\\server"), 1, 0),
            (w!("\\\\"), 1, 0),
            (w!("\\\\?\\C:\\a"), 0, 0),
            (w!("\\\\?\\UNC\\server\\share"), 1, 0),
            (w!("\\\\.\\pipe\\x"), 1, 0),
            (w!("a\\b"), 0, 1),
            (w!(""), 0, 1),
            (w!("\\a"), 0, 0),
            (w!("C:a"), 0, 0),
            (w!("/a/b"), 0, 1),
            (w!("//server/share"), 0, 1),
            (w!("\\\\?\\"), 0, 0),
        ];
        check(cases.iter().all(|&(p, unc, _)| PathIsUNCW(p.as_ptr()) == unc) && PathIsUNCW(null()) == 0,
              b"PathIsUNCW: two backslashes, but of the \\\\?\\ paths only those that go on UNC\\");
        check(cases.iter().all(|&(p, unc, _)| PathIsNetworkPathW(p.as_ptr()) == unc) && PathIsNetworkPathW(null()) == 0,
              b"PathIsNetworkPathW: the same, with no drive letter that stands for a server");
        check(cases.iter().all(|&(p, _, relative)| PathIsRelativeW(p.as_ptr()) == relative) && PathIsRelativeW(null()) == 1,
              b"PathIsRelativeW: no backslash first and no colon second; no path at all is relative");

        // (the directory, the file, the two together)
        let joins: [(Option<&[u16]>, Option<&[u16]>, &str); 15] = [
            (Some(w!("C:\\a")), Some(w!("b.txt")), "C:\\a\\b.txt"),
            (Some(w!("C:\\a\\")), Some(w!("b.txt")), "C:\\a\\b.txt"),
            (Some(w!("C:\\a")), Some(w!("\\b.txt")), "C:\\b.txt"),
            (Some(w!("C:\\a")), Some(w!("D:\\b")), "D:\\b"),
            (Some(w!("C:\\a")), Some(w!("..\\b")), "C:\\b"),
            (Some(w!("C:\\a\\b")), Some(w!("..\\..\\c")), "C:\\c"),
            (Some(w!("C:\\a")), Some(w!("")), "C:\\a"),
            (Some(w!("")), Some(w!("b")), "b"),
            (None, Some(w!("b")), "b"),
            (Some(w!("C:\\a")), None, "C:\\a"),
            (Some(w!("C:\\a")), Some(w!("\\\\srv\\sh\\x")), "\\\\srv\\sh\\x"),
            (Some(w!("a")), Some(w!("b")), "a\\b"),
            (Some(w!("C:")), Some(w!("b")), "C:\\b"),
            (Some(w!("C:\\a")), Some(w!(".\\b\\")), "C:\\a\\b\\"),
            (Some(w!("C:\\")), Some(w!("..")), "C:\\"),
        ];
        let mut all = true;
        for (directory, file, want) in joins {
            let mut out = [b'?' as u16; 300];
            let got = PathCombineW(out.as_mut_ptr(), directory.map_or(null(), |d| d.as_ptr()), file.map_or(null(), |f| f.as_ptr()));
            all &= got == out.as_mut_ptr() && wide_eq(out.as_ptr(), want) && out[want.len()] == 0;
        }
        check(all, b"PathCombineW: fifteen directories and files, each put together as Windows puts them");
        let mut out = [b'?' as u16; 300];
        check(PathCombineW(out.as_mut_ptr(), null(), null()).is_null() && out[0] == 0, b"with neither: no answer, and the buffer left empty");
    }
}

fn uuids() {
    section(b"UUIDs");
    unsafe {
        let (mut a, mut b, mut nil) = ([0u8; 16], [0u8; 16], [0xAAu8; 16]);
        let mut status = 7;
        check(UuidCreate(&mut a) == 0 && UuidCreate(&mut b) == 0 && a != b, b"UuidCreate: two, and not the same");
        check(a[7] >> 4 == 4 && a[8] >> 6 == 2, b"a random one: version 4, and the family's variant");
        check(UuidCreateNil(&mut nil) == 0 && nil == [0; 16], b"UuidCreateNil");
        check(UuidIsNil(&nil, &mut status) == 1 && status == 0 && UuidIsNil(&a, &mut status) == 0 && UuidIsNil(null(), &mut status) == 1,
              b"UuidIsNil: the nil one, and no UUID at all");
        check(UuidEqual(&a, &a, &mut status) == 1 && UuidEqual(&a, &b, &mut status) == 0 && UuidEqual(null(), &nil, &mut status) == 1,
              b"UuidEqual: and no UUID at all is the nil one");
        check(UuidCompare(&nil, &a, &mut status) == -1 && UuidCompare(&a, &nil, &mut status) == 1 && UuidCompare(&a, &a, &mut status) == 0,
              b"UuidCompare: -1, 1 and 0");

        let mut known = [0u8; 16];
        check(UuidFromStringW(w!("ABCDEF01-2345-6789-ABCD-EF0123456789").as_ptr(), &mut known) == 0
            && known == [0x01, 0xEF, 0xCD, 0xAB, 0x45, 0x23, 0x89, 0x67, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89],
              b"UuidFromStringW: the first three fields in the machine's order, the rest as written");
        let mut text = null_mut();
        check(UuidToStringW(&known, &mut text) == 0 && wide_eq(text, "abcdef01-2345-6789-abcd-ef0123456789") && *text.add(36) == 0,
              b"UuidToStringW: lower case, with hyphens");
        check(RpcStringFreeW(&mut text) == 0 && text.is_null() && RpcStringFreeW(&mut text) == 0,
              b"RpcStringFreeW clears the pointer, and one already clear is nothing to do");
        let mut untouched = [0x55u8; 16];
        check(UuidFromStringW(w!("not-a-uuid").as_ptr(), &mut untouched) == 1705
            && UuidFromStringW(w!("{00000000-0000-0000-0000-000000000000}").as_ptr(), &mut untouched) == 1705
            && UuidFromStringW(w!("0000000-0000-0000-0000-000000000000").as_ptr(), &mut untouched) == 1705,
              b"text that is no UUID's, in braces or a digit short: RPC_S_INVALID_STRING_UUID");
        check(UuidFromStringW(null(), &mut untouched) == 0 && untouched == [0; 16], b"no string at all reads as the nil one");
    }
}

fn old_winsock() {
    section(b"Winsock under its old name");
    unsafe {
        let mut data = [0u8; 512];
        if !check(WSAStartup(0x0202, &mut data) == 0, b"WSAStartup") {
            return;
        }
        let old = LoadLibraryW(w!("wsock32.dll").as_ptr());
        let find = |name: &core::ffi::CStr| GetProcAddress(old, name.as_ptr() as *const u8);
        let (set, get, swap) = (find(c"setsockopt"), find(c"getsockopt"), find(c"htons"));
        if !check(!old.is_null() && !set.is_null() && !get.is_null() && !swap.is_null(), b"wsock32.dll, and three of its functions by name") {
            WSACleanup();
            return;
        }
        let old_setsockopt: SetOption = core::mem::transmute(set);
        let old_getsockopt: GetOption = core::mem::transmute(get);
        let old_htons: Swap = core::mem::transmute(swap);
        check(old_htons(0x1234) == 0x3412 && swap == GetProcAddress(GetModuleHandleW(w!("ws2_32.dll").as_ptr()), c"htons".as_ptr() as *const u8)
            && new_htons(0x1234) == 0x3412, b"wsock32's htons is ws2_32's own");
        check(set != GetProcAddress(GetModuleHandleW(w!("ws2_32.dll").as_ptr()), c"setsockopt".as_ptr() as *const u8),
              b"and its setsockopt is not: it is wsock32's");
        // A datagram socket that is never bound or used.
        let s = socket(2, 2, 17);
        if check(s != usize::MAX, b"a socket") {
            // (the old number, the new one, a value to set)
            for (old, new, value, label) in [
                (7, 4, 33, &b"the time to live is 7 in the old numbering and 4 in the new"[..]),
                (8, 3, 8, b"the type of service is 8 and 3"),
                (3, 10, 5, b"the multicast time to live is 3 and 10"),
            ] {
                let (mut read, mut length, mut back, mut back_length) = (-1, 4, -1, 4);
                let set = old_setsockopt(s, 0, old, &value, 4);
                let got = new_getsockopt(s, 0, new, &mut read, &mut length);
                let again = old_getsockopt(s, 0, old, &mut back, &mut back_length);
                check(set == 0 && got == 0 && read == value && again == 0 && back == value, label);
            }
            // Another level's options are handed on as they are.
            let (value, mut read, mut length) = (12345, 0, 4);
            check(old_setsockopt(s, 0xFFFF, 0x1002, &value, 4) == 0 && new_getsockopt(s, 0xFFFF, 0x1002, &mut read, &mut length) == 0
                && read >= 12345, b"an option of the socket level is the same under either name");
            closesocket(s);
        }
        WSACleanup();
    }
}

fn shell() {
    section(b"a profile folder as bytes, and a program file's icon");
    unsafe {
        const CSIDL_APPDATA: i32 = 0x1A;
        let (mut narrow, mut wide) = ([0xAAu8; 260], [0u16; 260]);
        let found = SHGetFolderPathW(null_mut(), CSIDL_APPDATA, null_mut(), 0, wide.as_mut_ptr());
        check(SHGetFolderPathA(null_mut(), CSIDL_APPDATA, null_mut(), 0, narrow.as_mut_ptr()) == found,
              b"SHGetFolderPathA answers as SHGetFolderPathW does");
        if found == 0 {
            let n = wide.iter().position(|&c| c == 0).unwrap_or(0);
            check((0..=n).all(|i| wide[i] < 128 && narrow[i] == wide[i] as u8), b"and the path is the same, in bytes");
        }
        let mut narrow = [0xAAu8; 260];
        check(SHGetFolderPathA(null_mut(), 0x7F, null_mut(), 0, narrow.as_mut_ptr()) as u32 == 0x8007_0057 && narrow[0] == 0xAA,
              b"a number that is no folder's is E_INVALIDARG, and the buffer is left as it was");

        // This program carries no icon, so what can be asked of it is the
        // refusals; a file that is no program; one that is not there.
        let mut own = [0u16; 300];
        GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300);
        let count = ExtractIconW(null_mut(), own.as_ptr(), u32::MAX);
        if count.is_null() {
            // No resources at all, which this program has none of.
            const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
            check(with_error(|| ExtractIconW(null_mut(), own.as_ptr(), 0)) == (null_mut(), ERROR_RESOURCE_DATA_NOT_FOUND),
                  b"ExtractIconW of a program with no resources: nothing, and ERROR_RESOURCE_DATA_NOT_FOUND");
        } else {
            let icon = ExtractIconW(null_mut(), own.as_ptr(), 0);
            check(!icon.is_null() && icon as usize > 0xFFFF, b"ExtractIconW: the first icon of a program that has some");
            DestroyIcon(icon);
        }
        check(with_error(|| ExtractIconW(null_mut(), w!("C:\\nothere\\x.exe").as_ptr(), 0)) == (null_mut(), ERROR_FILE_NOT_FOUND)
            || last_error() == 3, b"of a file that is not there: nothing, and the file system's error");
        check(with_error(|| ExtractIconW(null_mut(), null(), 0)) == (null_mut(), ERROR_INVALID_PARAMETER)
            && with_error(|| ExtractIconW(null_mut(), w!("").as_ptr(), 0)) == (null_mut(), ERROR_INVALID_PARAMETER),
              b"of no name, or an empty one: ERROR_INVALID_PARAMETER");
    }
}

// ---- ole32 ------------------------------------------------------------------------------

/// An object that counts its own references and is nothing else: it
/// answers for IUnknown and for no other interface.
#[repr(C)]
struct Counted {
    table: *const [*const c_void; 3],
    references: AtomicU32,
}

unsafe extern "system" fn counted_query(this: *mut Counted, iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
    const IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    unsafe {
        if *iid == IUNKNOWN {
            (*this).references.fetch_add(1, SeqCst);
            *out = this as *mut c_void;
            return 0;
        }
        *out = null_mut();
        0x8000_4002u32 as i32
    }
}

unsafe extern "system" fn counted_add(this: *mut Counted) -> u32 {
    unsafe { (*this).references.fetch_add(1, SeqCst) + 1 }
}

unsafe extern "system" fn counted_release(this: *mut Counted) -> u32 {
    unsafe { (*this).references.fetch_sub(1, SeqCst) - 1 }
}

fn objects() {
    section(b"an object locked, and the task allocator as an object");
    unsafe {
        const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
        const CO_E_NOTINITIALIZED: i32 = 0x8004_01F0u32 as i32;
        let table: [*const c_void; 3] = [counted_query as *const c_void, counted_add as *const c_void, counted_release as *const c_void];
        let object = Counted { table: &table, references: AtomicU32::new(1) };
        let it = &object as *const Counted as *mut c_void;
        let count = || object.references.load(SeqCst);

        // On a thread of its own, so that whether this one is in an
        // apartment does not matter: a new thread is in none.
        unsafe extern "system" fn in_no_apartment(object: usize) -> u32 {
            unsafe { CoLockObjectExternal(object as *mut c_void, 1, 0) as u32 }
        }
        let mut answer = 0u32;
        let thread = CreateThread(null(), 0, in_no_apartment, it as usize, 0, null_mut());
        WaitForSingleObject(thread, u32::MAX);
        GetExitCodeThread(thread, &mut answer);
        CloseHandle(thread);
        check(answer as i32 == CO_E_NOTINITIALIZED && count() == 1,
              b"CoLockObjectExternal on a thread in no apartment: CO_E_NOTINITIALIZED, and the object is not touched");

        let began = CoInitializeEx(null_mut(), 2);
        check(CoLockObjectExternal(it, 1, 0) == 0 && count() == 2, b"a first lock takes one reference on the object");
        check(CoLockObjectExternal(it, 1, 0) == 0 && count() == 2, b"a second takes no more");
        check(CoLockObjectExternal(it, 0, 0) == 0 && count() == 2, b"one lock taken off, the reference is still held");
        check(CoLockObjectExternal(it, 0, 0) == 0 && count() == 1, b"the last lock taken off, it is given back");
        check(CoLockObjectExternal(it, 0, 0) == 0 && count() == 1, b"an unlock of an object that is not locked: S_OK, and nothing changes");
        check(CoLockObjectExternal(it, 1, 1) == 0 && count() == 2 && CoLockObjectExternal(it, 0, 1) == 0 && count() == 1,
              b"said to release at the last unlock, the object sees the same");
        check(CoLockObjectExternal(null_mut(), 1, 0) == E_INVALIDARG && CoLockObjectExternal(null_mut(), 0, 0) == E_INVALIDARG,
              b"no object: E_INVALIDARG");

        let (mut malloc, mut again, mut none) = (null_mut(), null_mut(), 7 as *mut c_void);
        check(CoGetMalloc(1, &mut malloc) == 0 && !malloc.is_null() && CoGetMalloc(1, &mut again) == 0 && again == malloc,
              b"CoGetMalloc: the task's allocator, the same object each time");
        check([0, 2, 3, 4].iter().all(|&context| {
            none = 7 as *mut c_void;
            CoGetMalloc(context, &mut none) == E_INVALIDARG && none.is_null()
        }), b"any context but the task's: E_INVALIDARG, and the pointer cleared");
        if !malloc.is_null() {
            let table = *(malloc as *const *const [*const c_void; 9]);
            let call_count: unsafe extern "system" fn(*mut c_void) -> u32 = core::mem::transmute((*table)[1]);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = core::mem::transmute((*table)[2]);
            let alloc: unsafe extern "system" fn(*mut c_void, usize) -> *mut c_void = core::mem::transmute((*table)[3]);
            let realloc: unsafe extern "system" fn(*mut c_void, *mut c_void, usize) -> *mut c_void = core::mem::transmute((*table)[4]);
            let free: unsafe extern "system" fn(*mut c_void, *mut c_void) = core::mem::transmute((*table)[5]);
            let size: unsafe extern "system" fn(*mut c_void, *mut c_void) -> usize = core::mem::transmute((*table)[6]);
            let did: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 = core::mem::transmute((*table)[7]);
            let query: unsafe extern "system" fn(*mut c_void, *const [u8; 16], *mut *mut c_void) -> i32 = core::mem::transmute((*table)[0]);
            check(call_count(malloc) == 1 && release(malloc) == 1 && release(malloc) == 1, b"it is not counted: AddRef and Release both say one");
            let block = alloc(malloc, 100);
            check(!block.is_null() && size(malloc, block) == 100 && did(malloc, block) == 1, b"Alloc, GetSize and DidAlloc of a block of a hundred bytes");
            let block = realloc(malloc, block, 300);
            check(!block.is_null() && size(malloc, block) == 300, b"Realloc to three hundred");
            free(malloc, block);
            let empty = alloc(malloc, 0);
            check(!empty.is_null() && size(malloc, empty) == 0, b"a block of no bytes is a block");
            free(malloc, empty);
            check(size(malloc, null_mut()) == usize::MAX && did(malloc, null_mut()) == -1, b"of no block: a size of all ones, and DidAlloc cannot tell");
            let fresh = realloc(malloc, null_mut(), 50);
            check(!fresh.is_null() && realloc(malloc, fresh, 0).is_null(), b"Realloc of no block allocates, and to no bytes frees");
            let task = CoTaskMemAlloc(40);
            check(size(malloc, task) == 40 && did(malloc, task) == 1, b"a block from CoTaskMemAlloc is this allocator's");
            free(malloc, task);
            const IMALLOC: [u8; 16] = [2, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
            let mut out = null_mut();
            check(query(malloc, &IMALLOC, &mut out) == 0 && out == malloc, b"it answers for IMalloc");
            check(query(malloc, &[9; 16], &mut out) == 0x8000_4002u32 as i32 && out.is_null(), b"and not for an interface it has not: E_NOINTERFACE");
        }
        if began >= 0 {
            CoUninitialize();
        }
    }
}

pub fn run() {
    timers();
    objects();
    kernel();
    chain();
    menus();
    hooks();
    paths();
    uuids();
    old_winsock();
    shell();
}
