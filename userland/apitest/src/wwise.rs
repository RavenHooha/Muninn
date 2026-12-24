//! What the Wwise sound engine and the game's managed code asked for on
//! the 2026-12-24 boot: the machine's name, reads and writes that finish
//! through a completion routine, ntdll's queries about the process, its
//! threads and the system, XInput, and where the user's folders are.
//!
//! The expected answers are Windows 11's (build 26300), read off it by
//! calling the same functions there - including the three places where
//! `ReadFileEx` does not do what its documentation suggests (see
//! kernel32's io_ex.rs).

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq, Handle};
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetComputerNameA(into: *mut u8, size: *mut u32) -> i32;
    fn GetComputerNameW(into: *mut u16, size: *mut u32) -> i32;
    fn GetComputerNameExA(kind: u32, into: *mut u8, size: *mut u32) -> i32;
    fn GetComputerNameExW(kind: u32, into: *mut u16, size: *mut u32) -> i32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn ReadFileEx(h: Handle, buffer: *mut u8, n: u32, overlapped: *mut usize, routine: usize) -> i32;
    fn WriteFileEx(h: Handle, buffer: *const u8, n: u32, overlapped: *mut usize, routine: usize) -> i32;
    fn GetOverlappedResult(h: Handle, overlapped: *mut usize, n: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(h: Handle, overlapped: *mut usize) -> i32;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn WaitForSingleObjectEx(h: Handle, ms: u32, alertable: i32) -> u32;
    fn WaitForMultipleObjectsEx(count: u32, handles: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn Sleep(ms: u32);
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void,
                    flags: u32, id: *mut u32) -> Handle;
    fn GetExitCodeThread(h: Handle, code: *mut u32) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn LoadLibraryA(name: *const u8) -> Handle;
    #[link_name = "GetProcAddress"]
    fn GetProcAddress_(module: Handle, name: *const u8) -> *mut c_void;
    fn GetTempPathW(room: u32, into: *mut u16) -> u32;
    fn GetSystemDirectoryA(into: *mut u8, room: u32) -> u32;
    fn GetWindowsDirectoryA(into: *mut u8, room: u32) -> u32;
    fn GetCommandLineA() -> *const u8;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQueryInformationProcess(h: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32) -> i32;
    fn NtQueryInformationThread(h: Handle, class: u32, info: *mut u8, length: u32, returned: *mut u32) -> i32;
    fn NtQuerySystemInformation(class: u32, info: *mut u8, length: u32, returned: *mut u32) -> i32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn gethostname(name: *mut u8, length: i32) -> i32;
    fn WSAGetLastError() -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MsgWaitForMultipleObjectsEx(count: u32, handles: *const Handle, ms: u32, mask: u32, flags: u32) -> u32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: Handle, path: *mut *mut u16) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemFree(p: *mut c_void);
}

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_HANDLE_EOF: u32 = 38;
const ERROR_NOT_FOUND: u32 = 1168;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_IO_COMPLETION: u32 = 0xC0;
const STATUS_END_OF_FILE: usize = 0xC000_0011;

pub fn run() {
    names();
    completion_routines();
    queries();
    xinput();
    folders();
}

/// GetProcAddress as a number, to compare and to call through.
unsafe fn proc_address(module: Handle, name: *const u8) -> usize {
    unsafe { GetProcAddress_(module, name) as usize }
}

fn writing() -> bool {
    unsafe {
        let line = GetCommandLineA();
        let mut n = 0;
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        !(n >= 7 && core::slice::from_raw_parts(line.add(n - 7), 7) == b"nowrite")
    }
}

fn bytes_eq(p: *const u8, s: &[u8]) -> bool {
    unsafe { core::slice::from_raw_parts(p, s.len()) == s && *p.add(s.len()) == 0 }
}

// ---- the machine's name ---------------------------------------------------------

fn names() {
    section(b"the machine's name, kept once");
    unsafe {
        let mut wide = [0u16; 64];
        let mut narrow = [0u8; 64];
        let mut size = 64u32;
        check(GetComputerNameW(wide.as_mut_ptr(), &mut size) == 1 && size == 6 && wide_eq(wide.as_ptr(), "MUNINN"),
              b"GetComputerNameW: MUNINN, six characters");
        size = 64;
        check(GetComputerNameA(narrow.as_mut_ptr(), &mut size) == 1 && size == 6 && bytes_eq(narrow.as_ptr(), b"MUNINN"),
              b"GetComputerNameA says the same");
        size = 6;
        set_last_error(0);
        check(GetComputerNameA(narrow.as_mut_ptr(), &mut size) == 0 && size == 7 && last_error() == ERROR_BUFFER_OVERFLOW,
              b"  with room for the name but not its NUL: ERROR_BUFFER_OVERFLOW, 7 needed");
        size = 7;
        check(GetComputerNameW(wide.as_mut_ptr(), &mut size) == 1 && size == 6,
              b"  with exactly enough room it fits");
        size = 0;
        set_last_error(0);
        check(GetComputerNameW(core::ptr::null_mut(), &mut size) == 0 && size == 7
                  && last_error() == ERROR_BUFFER_OVERFLOW,
              b"  with no buffer: ERROR_BUFFER_OVERFLOW and the size");

        let forms: [(u32, &str); 8] = [
            (0, "MUNINN"), (1, "muninn"), (2, ""), (3, "muninn"),
            (4, "MUNINN"), (5, "muninn"), (6, ""), (7, "muninn"),
        ];
        let mut all = true;
        for (kind, want) in forms {
            size = 64;
            let ok = GetComputerNameExW(kind, wide.as_mut_ptr(), &mut size) == 1
                && size as usize == want.len() && wide_eq(wide.as_ptr(), want);
            if !ok {
                crate::say(b"        (format ");
                crate::say_dec(kind as u64);
                crate::say(b" was not right)\n");
            }
            all &= ok;
        }
        check(all, b"GetComputerNameExW, all eight formats: NetBIOS in capitals, DNS as written, no domain");
        size = 64;
        set_last_error(0);
        check(GetComputerNameExW(8, wide.as_mut_ptr(), &mut size) == 0 && last_error() == ERROR_INVALID_PARAMETER,
              b"  a ninth format: ERROR_INVALID_PARAMETER");
        size = 2;
        set_last_error(0);
        check(GetComputerNameExW(1, wide.as_mut_ptr(), &mut size) == 0 && size == 7 && last_error() == ERROR_MORE_DATA,
              b"  too small: ERROR_MORE_DATA and 7 needed");
        size = 0;
        set_last_error(0);
        check(GetComputerNameExW(2, core::ptr::null_mut(), &mut size) == 0 && size == 1 && last_error() == ERROR_MORE_DATA,
              b"  the empty domain with no buffer: ERROR_MORE_DATA, room for the NUL");
        size = 64;
        check(GetComputerNameExA(3, narrow.as_mut_ptr(), &mut size) == 1 && size == 6 && bytes_eq(narrow.as_ptr(), b"muninn"),
              b"GetComputerNameExA(ComputerNameDnsFullyQualified): muninn, no domain after it");

        let n = GetEnvironmentVariableW(w!("COMPUTERNAME").as_ptr(), wide.as_mut_ptr(), 64);
        check(n == 6 && wide_eq(wide.as_ptr(), "MUNINN"), b"COMPUTERNAME is the NetBIOS name");
        let n = GetEnvironmentVariableW(w!("USERDOMAIN").as_ptr(), wide.as_mut_ptr(), 64);
        check(n == 6 && wide_eq(wide.as_ptr(), "MUNINN"), b"USERDOMAIN, on a machine in no domain, is too");

        let mut host = [0u8; 64];
        check(gethostname(host.as_mut_ptr(), 64) == 0 && bytes_eq(host.as_ptr(), b"muninn"),
              b"gethostname is the DNS host name GetComputerNameEx gives");
        check(gethostname(host.as_mut_ptr(), 6) == -1 && WSAGetLastError() == 10014,
              b"  with no room for its NUL: SOCKET_ERROR, WSAEFAULT");
    }
}

// ---- completion routines --------------------------------------------------------

static CALLS: AtomicU32 = AtomicU32::new(0);
static LAST_ERROR: AtomicU32 = AtomicU32::new(0);
static LAST_BYTES: AtomicU32 = AtomicU32::new(0);
static LAST_OVERLAPPED: AtomicU64 = AtomicU64::new(0);
static LAST_THREAD: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn routine(error: u32, bytes: u32, overlapped: *mut usize) {
    CALLS.fetch_add(1, Ordering::SeqCst);
    LAST_ERROR.store(error, Ordering::SeqCst);
    LAST_BYTES.store(bytes, Ordering::SeqCst);
    LAST_OVERLAPPED.store(overlapped as u64, Ordering::SeqCst);
    LAST_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
}

fn ran(calls_before: u32, error: u32, bytes: u32, overlapped: &[usize; 4]) -> bool {
    CALLS.load(Ordering::SeqCst) == calls_before + 1
        && LAST_ERROR.load(Ordering::SeqCst) == error
        && LAST_BYTES.load(Ordering::SeqCst) == bytes
        && LAST_OVERLAPPED.load(Ordering::SeqCst) == overlapped.as_ptr() as u64
        && LAST_THREAD.load(Ordering::SeqCst) == unsafe { GetCurrentThreadId() }
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const CREATE_ALWAYS: u32 = 2;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

static WORKER_FILE: AtomicU64 = AtomicU64::new(0);
static ISSUED: AtomicU64 = AtomicU64::new(0);
static GO: AtomicU64 = AtomicU64::new(0);

/// Issues a read on its own thread, says so, waits (not alertably) to be
/// told to go on, then waits alertably: its routine must run there, on
/// it, and not on the thread that waited alertably in between.
unsafe extern "system" fn worker(_: *mut c_void) -> u32 {
    unsafe {
        static mut OV: [usize; 4] = [0; 4];
        static mut BUF: [u8; 8] = [0; 8];
        let ov = &raw mut OV as *mut usize;
        if ReadFileEx(WORKER_FILE.load(Ordering::SeqCst) as Handle, &raw mut BUF as *mut u8, 4, ov,
                      routine as *const () as usize) == 0 {
            return 1;
        }
        SetEvent(ISSUED.load(Ordering::SeqCst) as Handle);
        WaitForSingleObject(GO.load(Ordering::SeqCst) as Handle, 5000);
        if SleepEx(2000, 1) != WAIT_IO_COMPLETION {
            return 2;
        }
        if LAST_THREAD.load(Ordering::SeqCst) != GetCurrentThreadId() {
            return 3;
        }
        0
    }
}

fn completion_routines() {
    section(b"ReadFileEx and WriteFileEx: completion routines in alertable waits");
    unsafe {
        // HELLO.TXT is on every disk: "Muninn read this off the disk.\n...".
        let h = CreateFileW(w!("C:\\HELLO.TXT").as_ptr(), GENERIC_READ, 3, core::ptr::null_mut(),
                            OPEN_EXISTING, FILE_FLAG_OVERLAPPED, core::ptr::null_mut());
        if !check(h as isize != -1, b"HELLO.TXT opens for overlapped reading") {
            return;
        }
        let event = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let mut buf = [0u8; 16];
        let mut ov = [0usize; 4];
        ov[2] = 7; // "read this"
        ov[3] = event as usize;
        let before = CALLS.load(Ordering::SeqCst);
        set_last_error(1234);
        let r = ReadFileEx(h, buf.as_mut_ptr(), 9, ov.as_mut_ptr(), routine as *const () as usize);
        check(r == 1 && last_error() == 1234, b"ReadFileEx: TRUE, and the last error left alone");
        check(ov[0] == 0 && ov[1] == 9, b"  the OVERLAPPED already says success and 9 bytes");
        check(&buf[..9] == b"read this", b"  the bytes are the ones at the OVERLAPPED's offset");
        check(WaitForSingleObject(event, 0) == WAIT_TIMEOUT, b"  its hEvent is the program's: not set");
        let mut moved = 0u32;
        check(GetOverlappedResult(h, ov.as_mut_ptr(), &mut moved, 1) == 1 && moved == 9,
              b"  GetOverlappedResult finds it done, 9 bytes");
        Sleep(1);
        check(WaitForSingleObjectEx(event, 0, 0) == WAIT_TIMEOUT && CALLS.load(Ordering::SeqCst) == before,
              b"  the routine has not run in Sleep or a wait that is not alertable");
        set_last_error(0);
        check(CancelIoEx(h, ov.as_mut_ptr()) == 0 && last_error() == ERROR_NOT_FOUND,
              b"  CancelIoEx: ERROR_NOT_FOUND, there is nothing left to cancel");
        check(SleepEx(1000, 1) == WAIT_IO_COMPLETION && ran(before, 0, 9, &ov),
              b"  SleepEx alertable runs it on this thread: (0, 9, the OVERLAPPED), WAIT_IO_COMPLETION");
        check(SleepEx(0, 1) == 0, b"  and it runs once");

        // At the end and across it.
        let mut ov = [0usize; 4];
        ov[2] = 4096;
        let before = CALLS.load(Ordering::SeqCst);
        check(ReadFileEx(h, buf.as_mut_ptr(), 4, ov.as_mut_ptr(), routine as *const () as usize) == 1
                  && ov[0] == STATUS_END_OF_FILE && ov[1] == 0,
              b"ReadFileEx past the end: TRUE, the OVERLAPPED says STATUS_END_OF_FILE");
        check(WaitForSingleObjectEx(event, 1000, 1) == WAIT_IO_COMPLETION && ran(before, ERROR_HANDLE_EOF, 0, &ov),
              b"  WaitForSingleObjectEx alertable runs the routine with ERROR_HANDLE_EOF, 0 bytes");
        set_last_error(0);
        check(GetOverlappedResult(h, ov.as_mut_ptr(), &mut moved, 0) == 0 && last_error() == ERROR_HANDLE_EOF,
              b"  GetOverlappedResult: FALSE, ERROR_HANDLE_EOF");
        let mut ov = [0usize; 4];
        ov[2] = 82; // the text is 87 bytes
        let before = CALLS.load(Ordering::SeqCst);
        check(ReadFileEx(h, buf.as_mut_ptr(), 16, ov.as_mut_ptr(), routine as *const () as usize) == 1
                  && WaitForMultipleObjectsEx(1, &event, 0, 1000, 1) == WAIT_IO_COMPLETION
                  && ran(before, 0, 5, &ov),
              b"ReadFileEx across the end: 5 bytes, run by WaitForMultipleObjectsEx alertable");
        let mut ov = [0usize; 4];
        let before = CALLS.load(Ordering::SeqCst);
        check(ReadFileEx(h, buf.as_mut_ptr(), 6, ov.as_mut_ptr(), routine as *const () as usize) == 1
                  && MsgWaitForMultipleObjectsEx(0, core::ptr::null(), 1000, 0x4FF, 2) == WAIT_IO_COMPLETION
                  && ran(before, 0, 6, &ov) && &buf[..6] == b"Muninn",
              b"  and by MsgWaitForMultipleObjectsEx with MWMO_ALERTABLE");
        set_last_error(0);
        check(ReadFileEx(h, buf.as_mut_ptr(), 4, core::ptr::null_mut(), routine as *const () as usize) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"ReadFileEx with no OVERLAPPED: ERROR_INVALID_PARAMETER");

        // Another thread's read is that thread's to complete.
        let issued = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let go = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        WORKER_FILE.store(h as u64, Ordering::SeqCst);
        ISSUED.store(issued as u64, Ordering::SeqCst);
        GO.store(go as u64, Ordering::SeqCst);
        let mut id = 0u32;
        let t = CreateThread(core::ptr::null_mut(), 0, worker as *const () as usize, core::ptr::null_mut(), 0, &mut id);
        let started = WaitForSingleObject(issued, 5000) == 0;
        let before = CALLS.load(Ordering::SeqCst);
        let mine = SleepEx(20, 1);
        check(started && mine == 0 && CALLS.load(Ordering::SeqCst) == before,
              b"another thread's ReadFileEx: this thread's alertable wait does not run its routine");
        SetEvent(go);
        let mut code = 99u32;
        let finished = WaitForSingleObject(t, 5000) == 0 && GetExitCodeThread(t, &mut code) == 1;
        check_val(finished && code == 0 && LAST_THREAD.load(Ordering::SeqCst) == id,
                  b"  its own alertable wait does, on it", code as u64);
        CloseHandle(t);
        CloseHandle(issued);
        CloseHandle(go);

        // Opened without FILE_FLAG_OVERLAPPED: done, reported, no routine.
        let plain = CreateFileW(w!("C:\\HELLO.TXT").as_ptr(), GENERIC_READ, 3, core::ptr::null_mut(),
                                OPEN_EXISTING, 0, core::ptr::null_mut());
        let mut ov = [0usize; 4];
        let before = CALLS.load(Ordering::SeqCst);
        check(ReadFileEx(plain, buf.as_mut_ptr(), 6, ov.as_mut_ptr(), routine as *const () as usize) == 1
                  && ov[0] == 0 && ov[1] == 6 && SleepEx(0, 1) == 0 && CALLS.load(Ordering::SeqCst) == before,
              b"ReadFileEx on a handle opened without FILE_FLAG_OVERLAPPED: read and reported, no routine");
        // Associated with a completion port: refused.
        let port = CreateIoCompletionPort(plain, core::ptr::null_mut(), 5, 0);
        set_last_error(0);
        check(!port.is_null() && ReadFileEx(plain, buf.as_mut_ptr(), 6, ov.as_mut_ptr(), routine as *const () as usize) == 0
                  && last_error() == ERROR_INVALID_PARAMETER,
              b"ReadFileEx on a handle with a completion port: ERROR_INVALID_PARAMETER");
        CloseHandle(plain);
        CloseHandle(port);
        CloseHandle(h);

        if writing() {
            let name = w!("C:\\APCTEST.BIN");
            let f = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, core::ptr::null_mut(),
                                CREATE_ALWAYS, FILE_FLAG_OVERLAPPED, core::ptr::null_mut());
            let mut ov = [0usize; 4];
            ov[3] = event as usize;
            let before = CALLS.load(Ordering::SeqCst);
            check(WriteFileEx(f, b"0123456789".as_ptr(), 10, ov.as_mut_ptr(), routine as *const () as usize) == 1
                      && ov[0] == 0 && ov[1] == 10 && CALLS.load(Ordering::SeqCst) == before
                      && WaitForSingleObject(event, 0) == WAIT_TIMEOUT,
                  b"WriteFileEx: TRUE, the OVERLAPPED says 10 bytes, no routine yet, hEvent untouched");
            check(SleepEx(1000, 1) == WAIT_IO_COMPLETION && ran(before, 0, 10, &ov),
                  b"  SleepEx alertable runs it: (0, 10, the OVERLAPPED)");
            let mut ov = [0usize; 4];
            ov[2] = usize::MAX; // all ones: at the end
            let before = CALLS.load(Ordering::SeqCst);
            check(WriteFileEx(f, b"AB".as_ptr(), 2, ov.as_mut_ptr(), routine as *const () as usize) == 1
                      && SleepEx(1000, 1) == WAIT_IO_COMPLETION && ran(before, 0, 2, &ov),
                  b"  at the end of the file (an offset of all ones)");
            let mut ov = [0usize; 4];
            ov[2] = 8;
            let before = CALLS.load(Ordering::SeqCst);
            check(ReadFileEx(f, buf.as_mut_ptr(), 8, ov.as_mut_ptr(), routine as *const () as usize) == 1
                      && SleepEx(1000, 1) == WAIT_IO_COMPLETION && ran(before, 0, 4, &ov)
                      && &buf[..4] == b"89AB",
                  b"  and read back: 89AB");
            CloseHandle(f);
            DeleteFileW(name.as_ptr());
        }
        CloseHandle(event);
    }
}

// ---- ntdll's queries -----------------------------------------------------------

const STATUS_INVALID_INFO_CLASS: i32 = 0xC000_0003u32 as i32;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;
const STATUS_PORT_NOT_SET: i32 = 0xC000_0353u32 as i32;

fn gs(offset: u64) -> u64 {
    let v: u64;
    unsafe {
        match offset {
            0x30 => core::arch::asm!("mov {}, gs:[0x30]", out(reg) v, options(nostack, readonly)),
            0x40 => core::arch::asm!("mov {}, gs:[0x40]", out(reg) v, options(nostack, readonly)),
            0x48 => core::arch::asm!("mov {}, gs:[0x48]", out(reg) v, options(nostack, readonly)),
            _ => core::arch::asm!("mov {}, gs:[0x60]", out(reg) v, options(nostack, readonly)),
        }
    }
    v
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

static PARK: AtomicU64 = AtomicU64::new(0);
static PARKED: AtomicU64 = AtomicU64::new(0);

/// Says it is running - by then its thread block has its ClientId - and
/// waits to be let go.
unsafe extern "system" fn parked(_: *mut c_void) -> u32 {
    unsafe {
        SetEvent(PARKED.load(Ordering::SeqCst) as Handle);
        WaitForSingleObject(PARK.load(Ordering::SeqCst) as Handle, 5000);
    }
    0
}

fn queries() {
    section(b"ntdll's queries: the process, its threads, the system");
    unsafe {
        let me = GetCurrentProcess();
        let mut b = [0xAAu8; 600];
        let mut got = 0xDEADu32;
        let s = NtQueryInformationProcess(me, 0, b.as_mut_ptr(), 48, &mut got);
        check_val(s == 0 && got == 48 && u32_at(&b, 0) == 0x103 && u64_at(&b, 8) == gs(0x60)
                      && u64_at(&b, 32) == GetCurrentProcessId() as u64 && u32_at(&b, 24) == 8,
                  b"ProcessBasicInformation: still active, the PEB GS points at, this process's id", s as u32 as u64);
        check(gs(0x60) != 0 && u64_at(&b, 16) != 0, b"  a real PEB address and an affinity mask");
        let s = NtQueryInformationProcess(me, 0, b.as_mut_ptr(), 64, &mut got);
        check(s == 0 && got == 64 && u64_at(&b, 0) == 64 && u64_at(&b, 16) == gs(0x60) && u32_at(&b, 56) == 0,
              b"  the extended form (64 bytes): its size first, then the same, no flags");
        got = 0xDEAD;
        check(NtQueryInformationProcess(me, 0, b.as_mut_ptr(), 40, &mut got) == STATUS_INFO_LENGTH_MISMATCH
                  && got == 0xDEAD,
              b"  40 bytes: STATUS_INFO_LENGTH_MISMATCH, nothing written");
        b[..8].copy_from_slice(&[0xAA; 8]);
        check(NtQueryInformationProcess(me, 7, b.as_mut_ptr(), 8, &mut got) == 0 && u64_at(&b, 0) == 0,
              b"ProcessDebugPort: 0, no debugger");
        check(NtQueryInformationProcess(me, 7, b.as_mut_ptr(), 4, &mut got) == STATUS_INFO_LENGTH_MISMATCH,
              b"  in 4 bytes: STATUS_INFO_LENGTH_MISMATCH");
        b[..8].copy_from_slice(&[0xAA; 8]);
        check(NtQueryInformationProcess(me, 30, b.as_mut_ptr(), 8, &mut got) == STATUS_PORT_NOT_SET
                  && u64_at(&b, 0) == 0,
              b"ProcessDebugObjectHandle: STATUS_PORT_NOT_SET and no handle");
        check(NtQueryInformationProcess(me, 31, b.as_mut_ptr(), 4, &mut got) == 0 && u32_at(&b, 0) == 1,
              b"ProcessDebugFlags: 1, not being debugged");
        check(NtQueryInformationProcess(me, 26, b.as_mut_ptr(), 8, &mut got) == 0 && u64_at(&b, 0) == 0,
              b"ProcessWow64Information: 0, a native 64-bit process");
        check(NtQueryInformationProcess(me, 75, b.as_mut_ptr(), 4, &mut got) == 0 && u32_at(&b, 0) == 0,
              b"ProcessSubsystemInformation: 0, Win32");
        let mut path = [0u16; 300];
        let n = GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 300) as usize;
        let s = NtQueryInformationProcess(me, 43, b.as_mut_ptr(), b.len() as u32, &mut got);
        let text = u64_at(&b, 8) as *const u16;
        let same = s == 0 && (b[0] as usize | (b[1] as usize) << 8) == n * 2 && got as usize == 16 + (n + 1) * 2
            && text == b.as_ptr().add(16) as *const u16
            && (0..=n).all(|i| text.add(i).read_unaligned() == path[i]);
        check_val(same, b"ProcessImageFileNameWin32: GetModuleFileNameW's path, after its UNICODE_STRING", s as u32 as u64);
        check(NtQueryInformationProcess(me, 43, b.as_mut_ptr(), 8, &mut got) == STATUS_INFO_LENGTH_MISMATCH
                  && got as usize == 16 + (n + 1) * 2,
              b"  too small: STATUS_INFO_LENGTH_MISMATCH and the length it takes");
        check(NtQueryInformationProcess(me, 27, b.as_mut_ptr(), b.len() as u32, &mut got) == STATUS_NOT_SUPPORTED,
              b"ProcessImageFileName (\\Device\\...): STATUS_NOT_SUPPORTED, no such namespace here");
        check(NtQueryInformationProcess(me, 200, b.as_mut_ptr(), 8, &mut got) == STATUS_INVALID_INFO_CLASS,
              b"a class this system does not have: STATUS_INVALID_INFO_CLASS");
        check(NtQueryInformationProcess(0x1234 as Handle, 0, b.as_mut_ptr(), 48, &mut got) == STATUS_INVALID_HANDLE,
              b"a handle that is not one: STATUS_INVALID_HANDLE");

        check(gs(0x40) == GetCurrentProcessId() as u64 && gs(0x48) == GetCurrentThreadId() as u64,
              b"the thread block's ClientId: this process's and this thread's ids");
        let s = NtQueryInformationThread(GetCurrentThread(), 0, b.as_mut_ptr(), 48, &mut got);
        check_val(s == 0 && got == 48 && u32_at(&b, 0) == 0x103 && u64_at(&b, 8) == gs(0x30)
                      && u64_at(&b, 16) == GetCurrentProcessId() as u64
                      && u64_at(&b, 24) == GetCurrentThreadId() as u64,
                  b"ThreadBasicInformation: still active, this thread's block, its ids", s as u32 as u64);
        check(NtQueryInformationThread(GetCurrentThread(), 0, b.as_mut_ptr(), 56, &mut got) == STATUS_INFO_LENGTH_MISMATCH,
              b"  56 bytes: STATUS_INFO_LENGTH_MISMATCH");
        let park = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let running = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        PARK.store(park as u64, Ordering::SeqCst);
        PARKED.store(running as u64, Ordering::SeqCst);
        let mut id = 0u32;
        let t = CreateThread(core::ptr::null_mut(), 0, parked as *const () as usize, core::ptr::null_mut(), 0, &mut id);
        WaitForSingleObject(running, 5000);
        let s = NtQueryInformationThread(t, 0, b.as_mut_ptr(), 48, &mut got);
        let block = u64_at(&b, 8);
        check_val(s == 0 && u32_at(&b, 0) == 0x103 && block != 0 && block != gs(0x30)
                      && u64_at(&b, 24) == id as u64 && (block as *const u64).add(9).read() == id as u64,
                  b"  of another thread: its own block, whose ClientId names it", block);
        SetEvent(park);
        WaitForSingleObject(t, 5000);
        let s = NtQueryInformationThread(t, 0, b.as_mut_ptr(), 48, &mut got);
        check(s == 0 && u32_at(&b, 0) == 0 && u64_at(&b, 8) == 0,
              b"  once it has finished: its exit code, and no block");
        check(NtQueryInformationThread(t, 20, b.as_mut_ptr(), 4, &mut got) == 0 && u32_at(&b, 0) == 1,
              b"ThreadIsTerminated: 1 for that thread");
        CloseHandle(t);
        CloseHandle(park);
        CloseHandle(running);
        b[0] = 0xAA;
        check(NtQueryInformationThread(GetCurrentThread(), 17, b.as_mut_ptr(), 1, &mut got) == 0 && b[0] == 0 && got == 1,
              b"ThreadHideFromDebugger: one byte, 0");
        check(NtQueryInformationThread(GetCurrentThread(), 17, b.as_mut_ptr(), 4, &mut got) == STATUS_INFO_LENGTH_MISMATCH,
              b"  in 4 bytes: STATUS_INFO_LENGTH_MISMATCH");

        b[..4].copy_from_slice(&[0xAA; 4]);
        check(NtQuerySystemInformation(35, b.as_mut_ptr(), 4, &mut got) == 0 && got == 2 && b[0] == 0 && b[1] == 1,
              b"SystemKernelDebuggerInformation: not enabled, not present");
        check(NtQuerySystemInformation(35, b.as_mut_ptr(), 1, &mut got) == STATUS_INFO_LENGTH_MISMATCH && got == 2,
              b"  in 1 byte: STATUS_INFO_LENGTH_MISMATCH, 2 needed");
        b[..8].copy_from_slice(&[8, 0, 0, 0, 0xAA, 0xAA, 0xAA, 0xAA]);
        check(NtQuerySystemInformation(103, b.as_mut_ptr(), 8, &mut got) == 0 && u32_at(&b, 0) == 8 && u32_at(&b, 4) == 0,
              b"SystemCodeIntegrityInformation: no options, nothing is required to be signed");
        b[..4].copy_from_slice(&[0; 4]);
        check(NtQuerySystemInformation(103, b.as_mut_ptr(), 8, &mut got) == STATUS_INFO_LENGTH_MISMATCH && got == 8,
              b"  without its length set first: STATUS_INFO_LENGTH_MISMATCH");
        let s = NtQuerySystemInformation(0, b.as_mut_ptr(), 64, &mut got);
        check_val(s == 0 && got == 64 && u32_at(&b, 8) == 4096 && u32_at(&b, 24) == 65536 && b[56] >= 1
                      && u32_at(&b, 12) > 0,
                  b"SystemBasicInformation: 4 KiB pages, 64 KiB granularity, its pages and processors", s as u32 as u64);
        check(NtQuerySystemInformation(0x1000, b.as_mut_ptr(), 8, &mut got) == STATUS_INVALID_INFO_CLASS,
              b"a system class this system does not have: STATUS_INVALID_INFO_CLASS");
    }
}

// ---- XInput --------------------------------------------------------------------

type Two = unsafe extern "system" fn(u32, *mut u8) -> u32;
type Three = unsafe extern "system" fn(u32, u32, *mut u8) -> u32;

fn xinput() {
    section(b"XInput: no controller connected");
    unsafe {
        let mut state = [0xAAu8; 64];
        for (dll, get_state, caps) in [(&b"xinput1_4.dll\0"[..], 2usize, 4usize),
                                        (&b"xinput1_3.dll\0"[..], 2, 4),
                                        (&b"xinput9_1_0.dll\0"[..], 4, 2)] {
            let m = LoadLibraryA(dll.as_ptr());
            crate::say(b"  ");
            crate::say(&dll[..dll.len() - 1]);
            crate::say(b":\n");
            if !check(!m.is_null(), b"    it loads") {
                continue;
            }
            let by_name = proc_address(m, b"XInputGetState\0".as_ptr());
            check(by_name != 0 && proc_address(m, get_state as *const u8) == by_name
                      && proc_address(m, caps as *const u8) == proc_address(m, b"XInputGetCapabilities\0".as_ptr()),
                  b"    XInputGetState and XInputGetCapabilities at Windows' numbers");
            let f: Two = core::mem::transmute(by_name);
            check(f(0, state.as_mut_ptr()) == 1167 && f(3, state.as_mut_ptr()) == 1167 && state[0] == 0xAA,
                  b"    XInputGetState(0..3): ERROR_DEVICE_NOT_CONNECTED, nothing written");
            check(f(4, state.as_mut_ptr()) == 160 && f(0, core::ptr::null_mut()) == 160,
                  b"    user 4, or no state to fill: ERROR_BAD_ARGUMENTS");
            let c: Three = core::mem::transmute(proc_address(m, b"XInputGetCapabilities\0".as_ptr()));
            check(c(0, 1, state.as_mut_ptr()) == 1167 && c(0, 2, state.as_mut_ptr()) == 160,
                  b"    XInputGetCapabilities: not connected; an unknown flag is ERROR_BAD_ARGUMENTS");
            check(proc_address(m, b"XInputGetStateEx\0".as_ptr()) == 0,
                  b"    XInputGetStateEx has no name, as on Windows");
        }
        let m = LoadLibraryA(b"xinput1_4.dll\0".as_ptr());
        let k: Three = core::mem::transmute(proc_address(m, b"XInputGetKeystroke\0".as_ptr()));
        check(k(0xFF, 0, state.as_mut_ptr()) == 4306 && k(1, 0, state.as_mut_ptr()) == 1167,
              b"XInputGetKeystroke: ERROR_EMPTY for any user, not connected for one");
        let b: Three = core::mem::transmute(proc_address(m, b"XInputGetBatteryInformation\0".as_ptr()));
        state[0] = 0xAA;
        state[1] = 0xAA;
        check(b(0, 0, state.as_mut_ptr()) == 1167 && state[0] == 0 && state[1] == 0,
              b"XInputGetBatteryInformation: not connected, the report cleared to disconnected and empty");
        let ex = proc_address(m, 100 as *const u8);
        check(ex != 0 && core::mem::transmute::<usize, Two>(ex)(0, state.as_mut_ptr()) == 1167,
              b"#100, XInputGetStateEx by number: not connected");
        let nine = LoadLibraryA(b"xinput9_1_0.dll\0".as_ptr());
        check(proc_address(nine, b"XInputEnable\0".as_ptr()) == 0,
              b"xinput9_1_0 has no XInputEnable, as on Windows");
    }
}

// ---- the user's folders ---------------------------------------------------------

const PROFILE: Guid = Guid { data1: 0x5E6C858F, data2: 0x0E22, data3: 0x4760,
                             data4: [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73] };
const LOCAL_APP_DATA: Guid = Guid { data1: 0xF1B32785, data2: 0x6FBA, data3: 0x4FCF,
                                    data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91] };
const ROAMING_APP_DATA: Guid = Guid { data1: 0x3EB685DB, data2: 0x65F9, data3: 0x4CF6,
                                      data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D] };

/// A known folder's path (without making or checking it) against an
/// environment variable's value and the path expected.
unsafe fn folder_is(id: &Guid, variable: &[u16], want: &str) -> bool {
    const KF_FLAG_DONT_VERIFY: u32 = 0x4000;
    unsafe {
        let mut path: *mut u16 = core::ptr::null_mut();
        let r = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, core::ptr::null_mut(), &mut path);
        let mut value = [0u16; 260];
        let n = GetEnvironmentVariableW(variable.as_ptr(), value.as_mut_ptr(), 260);
        let ok = r == 0 && wide_eq(path, want) && n as usize == want.len() && wide_eq(value.as_ptr(), want);
        CoTaskMemFree(path as *mut c_void);
        ok
    }
}

fn folders() {
    section(b"the user's folders, said the same way everywhere");
    unsafe {
        check(folder_is(&PROFILE, w!("USERPROFILE"), "C:\\"),
              b"the profile is C:\\ - FOLDERID_Profile and USERPROFILE");
        check(folder_is(&LOCAL_APP_DATA, w!("LOCALAPPDATA"), "C:\\AppData\\Local"),
              b"FOLDERID_LocalAppData and LOCALAPPDATA: C:\\AppData\\Local");
        check(folder_is(&ROAMING_APP_DATA, w!("APPDATA"), "C:\\AppData\\Roaming"),
              b"FOLDERID_RoamingAppData and APPDATA: C:\\AppData\\Roaming");
        let mut t = [0u16; 64];
        let n = GetTempPathW(64, t.as_mut_ptr());
        let mut e = [0u16; 64];
        let m = GetEnvironmentVariableW(w!("TEMP").as_ptr(), e.as_mut_ptr(), 64);
        check(n == 3 && wide_eq(t.as_ptr(), "C:\\") && m == 3 && wide_eq(e.as_ptr(), "C:\\"),
              b"GetTempPathW and TEMP: C:\\, with its drive");
        let mut a = [0u8; 16];
        let mut b = [0u8; 16];
        // The Windows directory is C:\Windows where the laptop's Windows
        // tree is visible and the root otherwise (screen.rs checks which);
        // either way it has its drive.
        let nw = GetWindowsDirectoryA(b.as_mut_ptr(), 16);
        check(GetSystemDirectoryA(a.as_mut_ptr(), 16) == 3 && bytes_eq(a.as_ptr(), b"C:\\")
                  && nw >= 3 && b[0] == b'C' && b[1] == b':' && b[2] == b'\\',
              b"GetSystemDirectoryA is C:\\, and GetWindowsDirectoryA starts C:\\, so a name added to them is not a UNC path");
        check(GetSystemDirectoryA(a.as_mut_ptr(), 3) == 4, b"  too small: the room it takes, NUL included");
        let n = GetEnvironmentVariableW(w!("HOMEDRIVE").as_ptr(), t.as_mut_ptr(), 64);
        let m = GetEnvironmentVariableW(w!("HOMEPATH").as_ptr(), e.as_mut_ptr(), 64);
        check(n == 2 && wide_eq(t.as_ptr(), "C:") && m == 1 && wide_eq(e.as_ptr(), "\\"),
              b"HOMEDRIVE and HOMEPATH add up to the profile");
    }
}
