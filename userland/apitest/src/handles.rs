//! Handles as Windows has them: a duplicate is a second handle on the
//! same object, closed on its own, and the object lives until the last
//! handle goes. For every kind of handle there is: duplicate, close the
//! original, use the duplicate, close it, and find it closed.
//!
//! Also DUPLICATE_CLOSE_SOURCE, waits on duplicates, the handle flags,
//! the console opened by name (CONOUT$, CONIN$, CON), and the module
//! file names - the program's and a library's, with the drive, and the
//! buffer-too-small rules.

use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DuplicateHandle(source_process: Handle, source: Handle, target_process: Handle,
                       target: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn GetProcessId(h: Handle) -> u32;
    fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn GetExitCodeThread(h: Handle, code: *mut u32) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void,
                    flags: u32, id: *mut u32) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn ResetEvent(h: Handle) -> i32;
    fn CreateMutexW(security: *mut c_void, owned: i32, name: *const u16) -> Handle;
    fn ReleaseMutex(h: Handle) -> i32;
    fn CreateSemaphoreW(security: *mut c_void, initial: i32, max: i32, name: *const u16) -> Handle;
    fn ReleaseSemaphore(h: Handle, add: i32, previous: *mut i32) -> i32;
    fn CreateWaitableTimerW(security: *mut c_void, manual: i32, name: *const u16) -> Handle;
    fn SetWaitableTimer(h: Handle, due: *const i64, period: i32, routine: *mut c_void, arg: *mut c_void,
                        resume: i32) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32) -> u32;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn PostQueuedCompletionStatus(port: Handle, bytes: u32, key: usize, ov: *mut c_void) -> i32;
    fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, ov: *mut *mut c_void,
                                 ms: u32) -> i32;
    fn CreateFileMappingW(file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32,
                          name: *const u16) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut u8;
    fn UnmapViewOfFile(at: *const u8) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(h: Handle, buf: *mut u8, n: u32, read: *mut u32, ov: *mut usize) -> i32;
    fn WriteFile(h: Handle, buf: *const u8, n: u32, wrote: *mut u32, ov: *mut usize) -> i32;
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *mut c_void, size: u32) -> i32;
    fn GetStdHandle(which: u32) -> Handle;
    fn GetFileType(h: Handle) -> u32;
    fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetHandleInformation(h: Handle, flags: *mut u32) -> i32;
    fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
    fn FindFirstFileW(pattern: *const u16, data: *mut u8) -> Handle;
    fn FindClose(h: Handle) -> i32;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetModuleFileNameA(module: Handle, into: *mut u8, room: u32) -> u32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn K32GetModuleFileNameExW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail: i32) -> i32;
    fn GetCommandLineA() -> *const u8;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(wanted: u16, data: *mut u8) -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn closesocket(s: usize) -> i32;
    fn WSAPoll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: usize,
    events: i16,
    revents: i16,
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = u32::MAX;
const INVALID: Handle = usize::MAX as Handle;
const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const HANDLE_FLAG_INHERIT: u32 = 1;
const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 2;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_TYPE_CHAR: u32 = 2;
const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

/// What the boot check looks for on the console. Written only through a
/// CONOUT$ handle, so it is on the console only if CONOUT$ is the console.
const MARKER: &[u8] = b"handles: this line was written through CONOUT$\n";

fn me() -> Handle {
    unsafe { GetCurrentProcess() }
}

/// A same-access duplicate in this process, or null.
fn dup(h: Handle) -> Handle {
    let mut d: Handle = core::ptr::null_mut();
    if unsafe { DuplicateHandle(me(), h, me(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
        return core::ptr::null_mut();
    }
    d
}

/// Whether closing a handle is refused as a handle that is not open.
fn closed(h: Handle) -> bool {
    set_last_error(0);
    unsafe { CloseHandle(h) == 0 && last_error() == ERROR_INVALID_HANDLE }
}

pub fn run() {
    section(b"kernel32: handles");
    sync_objects();
    names();
    threads_and_processes();
    ports_and_mappings();
    files_and_pipes();
    sockets();
    console();
    close_source();
    flags();
    refusals();
    numbers();
    types();
    module_names();
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlNtStatusToDosError(status: u32) -> u32;
    fn NtQueryObject(h: Handle, class: u32, into: *mut u8, room: u32, needed: *mut u32) -> u32;
}

/// What a handle is on, as `NtQueryObject` says it: the type by name, the
/// most it can allow, and what this one does.
fn types() {
    const BASIC: u32 = 0;
    const TYPE: u32 = 2;
    #[repr(align(8))]
    struct Room([u8; 256]);
    let mut room = Room([0xCC; 256]);
    let at = room.0.as_mut_ptr();
    let word = |i: usize| unsafe { (at.add(i) as *const u32).read() };
    unsafe {
        let own = CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null());
        let named = CreateMutexW(core::ptr::null_mut(), 0, w!("apitestTypes.m").as_ptr());
        let sem = CreateSemaphoreW(core::ptr::null_mut(), 0, 1, w!("apitestTypes.s").as_ptr());
        let timer = CreateWaitableTimerW(core::ptr::null_mut(), 0, core::ptr::null());
        let port = CreateIoCompletionPort(-1isize as Handle, core::ptr::null_mut(), 0, 0);
        let map = CreateFileMappingW(-1isize as Handle, core::ptr::null_mut(), 4, 0, 4096, core::ptr::null());
        let me = OpenProcess(0x1000, 0, GetCurrentProcessId());
        let mut thread = core::ptr::null_mut();
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut thread, 0x10_0800, 0, 0);
        let mut looks = core::ptr::null_mut();
        DuplicateHandle(GetCurrentProcess(), map, GetCurrentProcess(), &mut looks, 4, 0, 0);
        let (mut reads, mut writes) = (core::ptr::null_mut(), core::ptr::null_mut());
        CreatePipe(&mut reads, &mut writes, core::ptr::null_mut(), 0);
        let mut path = [0u16; 260];
        GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 260);
        let file = CreateFileW(path.as_ptr(), 0x8000_0000, 3, core::ptr::null_mut(), 3, 0, core::ptr::null_mut());
        let console = CreateFileW(w!("CONOUT$").as_ptr(), 0xC000_0000, 3, core::ptr::null_mut(), 3, 0, core::ptr::null_mut());
        for (h, name, size, valid, access) in [
            (own, "Event", 120, 0x1F_0003, 0x1F_0003),
            (named, "Mutant", 120, 0x1F_0001, 0x1F_0001),
            (sem, "Semaphore", 128, 0x1F_0003, 0x1F_0003),
            (timer, "Timer", 120, 0x1F_0003, 0x1F_0003),
            (port, "IoCompletion", 136, 0x1F_0003, 0x1F_0003),
            (map, "Section", 120, 0x1F_001F, 0xF_0007),
            (looks, "Section", 120, 0x1F_001F, 4),
            (me, "Process", 120, 0x1F_FFFF, 0x1000),
            (GetCurrentProcess(), "Process", 120, 0x1F_FFFF, 0x1F_FFFF),
            (thread, "Thread", 120, 0x1F_FFFF, 0x10_0800),
            (reads, "File", 120, 0x1F_01FF, 0x12_0189),
            (writes, "File", 120, 0x1F_01FF, 0x12_0196),
            (file, "File", 120, 0x1F_01FF, 0x12_0089),
            (console, "File", 120, 0x1F_01FF, 0x12_019F),
        ] {
            let mut needed = 0;
            let status = NtQueryObject(h, TYPE, at, 256, &mut needed);
            let text = (at.add(8) as *const u64).read() as *const u16;
            let same = status == 0 && needed == size && word(0) == (2 * name.len() as u32) | (2 * name.len() as u32 + 2) << 16
                && text == at.add(104) as *const u16
                && name.bytes().enumerate().all(|(i, b)| text.add(i).read() == b as u16) && text.add(name.len()).read() == 0;
            check_val(same && word(84) == valid, b"NtQueryObject: the type by name", (status as u64) << 32 | word(84) as u64);
            let status = NtQueryObject(h, BASIC, at, 56, core::ptr::null_mut());
            check_val(status == 0 && word(0) == 0 && word(4) == access, b"and what the handle allows", (status as u64) << 32 | word(4) as u64);
        }
        SetHandleInformation(map, 1, 1);
        NtQueryObject(map, BASIC, at, 56, core::ptr::null_mut());
        check_val(word(0) == 2, b"marked for a child, in its attributes", word(0) as u64);
        let mut needed = 7;
        let small = NtQueryObject(own, TYPE, at, 119, &mut needed);
        check_val(small == 0xC000_0004 && needed == 120, b"too small: STATUS_INFO_LENGTH_MISMATCH, and how much", small as u64);
        needed = 7;
        let small = NtQueryObject(own, BASIC, at, 57, &mut needed);
        check_val(small == 0xC000_0004 && needed == 7, b"not the size it has: the same, and nothing more", needed as u64);
        for h in [own, named, sem, timer, port, map, looks, me, thread, reads, writes, file, console] {
            CloseHandle(h);
        }
        let gone = NtQueryObject(own, TYPE, at, 256, core::ptr::null_mut());
        check_val(gone == 0xC000_0008, b"no handle: STATUS_INVALID_HANDLE", gone as u64);
    }
}

/// Handles count in fours, because programs use the bits below: the
/// lowest of an event's in an OVERLAPPED asks for no packet. An event with
/// an odd number of its own lost its packets, and set another event.
fn numbers() {
    const EVENTS: usize = 6;
    const WAIT_TIMEOUT: u32 = 258;
    const ERROR_IO_PENDING: u32 = 997;
    unsafe {
        let mut events = [core::ptr::null_mut(); EVENTS];
        for e in &mut events {
            *e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        }
        let port = CreateIoCompletionPort(INVALID, core::ptr::null_mut(), 0, 1);
        let mut thread = core::ptr::null_mut();
        DuplicateHandle(me(), GetCurrentThread(), me(), &mut thread, 0, 0, DUPLICATE_SAME_ACCESS);
        check(events.iter().chain([&port, &thread]).all(|&h| !h.is_null() && h as usize & 3 == 0),
              b"events, ports and threads have numbers in fours");
        CloseHandle(thread);
        check(SetEvent((events[0] as usize | 1) as Handle) == 1 && WaitForSingleObject(events[0], 0) == 0
                  && ResetEvent((events[0] as usize | 2) as Handle) == 1
                  && WaitForSingleObject(events[0], 0) == WAIT_TIMEOUT,
              b"  and the low bits are not looked at");

        let mut path = [0u16; 512];
        GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 511);
        const OVERLAPPED: u32 = 0x4000_0000;
        let file = CreateFileW(path.as_ptr(), 0x8000_0000, 1, core::ptr::null_mut(), 3, OVERLAPPED, core::ptr::null_mut());
        check(!CreateIoCompletionPort(file, port, 9, 0).is_null(), b"  a file read through a port, with each event in turn");
        let (mut set, mut told, mut quiet) = (true, true, true);
        for i in 0..EVENTS * 2 {
            let event = events[i % EVENTS];
            let no_packet = i >= EVENTS;
            let mut buffer = [0u8; 8];
            let mut ov = [0usize, 0, 0, event as usize | no_packet as usize];
            let ok = ReadFile(file, buffer.as_mut_ptr(), 8, core::ptr::null_mut(), ov.as_mut_ptr());
            set &= (ok != 0 || last_error() == ERROR_IO_PENDING) && WaitForSingleObject(event, 2000) == 0;
            set &= events.iter().all(|&e| e == event || WaitForSingleObject(e, 0) == WAIT_TIMEOUT);
            ResetEvent(event);
            let (mut n, mut key, mut whose) = (0, 0, core::ptr::null_mut());
            let packet = GetQueuedCompletionStatus(port, &mut n, &mut key, &mut whose, if no_packet { 20 } else { 2000 });
            if no_packet {
                quiet &= packet == 0 && whose.is_null();
            } else {
                told &= packet != 0 && n == 8 && key == 9 && whose == ov.as_mut_ptr() as *mut c_void;
            }
        }
        check(set, b"  sets that event and no other");
        check(told, b"  and gives the port its packet");
        check(quiet, b"  but for an event with its lowest bit set, none");
        for h in events.into_iter().chain([file, port]) {
            CloseHandle(h);
        }
    }

    section(b"ntdll: what error a status means");
    let all = [
        (0u32, 0u32), (0x103, 997), (0x8000_0005, 234), (0xC000_0008, 6), (0xC000_0011, 38), (0xC000_0120, 995),
        (0xC000_014B, 109), (0xC000_00B5, 121), (0xC000_0236, 1225), (0xC000_0241, 1236), (0xC000_023C, 1231),
        (0xC000_020D, 64), (0xD000_0022, 5), (0xC007_00AA, 170), (0xC001_0005, 5), (0xDEAD_BEEF, 317),
        (0x8000_0003, 0x8000_0003), (0x9000_0005, 317),
    ];
    for (status, error) in all {
        let got = unsafe { RtlNtStatusToDosError(status) };
        if got != error {
            check_val(false, b"a status", status as u64);
            check_val(false, b"  meant", got as u64);
            return;
        }
    }
    check(true, b"eighteen of them, a port refused and a connection reset among them");
}

fn sync_objects() {
    unsafe {
        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let d = dup(e);
        check(!d.is_null() && d != e, b"an event's duplicate is a handle of its own");
        check(CloseHandle(e) == 1, b"  the original closes");
        check(SetEvent(d) == 1 && WaitForSingleObject(d, 0) == 0,
              b"  and the duplicate still sets it and waits on it");
        check(SetEvent(e) == 0 && last_error() == ERROR_INVALID_HANDLE,
              b"  the closed original is refused");
        check(CloseHandle(d) == 1 && closed(d), b"  the duplicate closes once");

        let m = CreateMutexW(core::ptr::null_mut(), 1, core::ptr::null());
        let d = dup(m);
        check(!d.is_null() && d != m && CloseHandle(m) == 1, b"a mutex's duplicate; the original closed");
        check(ReleaseMutex(d) == 1 && WaitForSingleObject(d, 0) == 0 && ReleaseMutex(d) == 1,
              b"  the duplicate releases the mutex and takes it again");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");

        let s = CreateSemaphoreW(core::ptr::null_mut(), 0, 2, core::ptr::null());
        let d = dup(s);
        check(!d.is_null() && d != s && CloseHandle(s) == 1, b"a semaphore's duplicate; the original closed");
        check(ReleaseSemaphore(d, 1, core::ptr::null_mut()) == 1 && WaitForSingleObject(d, 0) == 0
                  && WaitForSingleObject(d, 0) == WAIT_TIMEOUT,
              b"  the duplicate releases one and takes one");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");

        let t = CreateWaitableTimerW(core::ptr::null_mut(), 1, core::ptr::null());
        let d = dup(t);
        check(!d.is_null() && d != t && CloseHandle(t) == 1, b"a waitable timer's duplicate; the original closed");
        let due: i64 = -10_000 * 5;
        check(SetWaitableTimer(d, &due, 0, core::ptr::null_mut(), core::ptr::null_mut(), 0) == 1
                  && WaitForSingleObject(d, 2000) == 0,
              b"  the duplicate sets it, and a wait on it sees it fire");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");

        // Waits: one object through two handles.
        let e = CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null());
        let d = dup(e);
        SetEvent(e);
        check(WaitForSingleObject(d, 0) == 0 && WaitForSingleObject(e, 0) == WAIT_TIMEOUT,
              b"an auto-reset event set through one handle is taken once, through the other");
        SetEvent(d);
        let both = [e, d];
        check(WaitForMultipleObjects(2, both.as_ptr(), 0, 0) == 0,
              b"  WaitForMultipleObjects sees the one object through either handle");
        CloseHandle(e);
        set_last_error(0);
        check(WaitForSingleObject(e, 0) == WAIT_FAILED && last_error() == ERROR_INVALID_HANDLE,
              b"  a wait on the closed handle fails with ERROR_INVALID_HANDLE");
        SetEvent(d);
        check(WaitForSingleObject(d, 0) == 0, b"  and the duplicate still waits");
        CloseHandle(d);
    }
}

fn names() {
    unsafe {
        let name = w!("MuninnHandlesEvent");
        let a = CreateEventW(core::ptr::null_mut(), 1, 0, name.as_ptr());
        let b = CreateEventW(core::ptr::null_mut(), 1, 0, name.as_ptr());
        let o = OpenEventW(0x1F_0003, 0, name.as_ptr());
        check(!a.is_null() && !b.is_null() && !o.is_null() && a != b && b != o && a != o,
              b"a name created twice and opened once gives three handles of their own");
        check(CloseHandle(a) == 1 && CloseHandle(b) == 1, b"  two of them close");
        check(SetEvent(o) == 1 && WaitForSingleObject(o, 0) == 0, b"  and the third still works");
        let again = OpenEventW(0x1F_0003, 0, name.as_ptr());
        check(!again.is_null(), b"  and the name still names it");
        CloseHandle(again);
        CloseHandle(o);
        set_last_error(0);
        check(OpenEventW(0x1F_0003, 0, name.as_ptr()).is_null() && last_error() == ERROR_FILE_NOT_FOUND,
              b"  closed by every handle, the event and its name are gone");
    }
}

static GATE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

extern "system" fn waits_then_seven(_: *mut c_void) -> u32 {
    unsafe { WaitForSingleObject(GATE.load(core::sync::atomic::Ordering::SeqCst) as Handle, 10_000) };
    7
}

fn threads_and_processes() {
    unsafe {
        let gate = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        GATE.store(gate as usize, core::sync::atomic::Ordering::SeqCst);
        let t = CreateThread(core::ptr::null_mut(), 0, waits_then_seven as usize, core::ptr::null_mut(), 0,
                             core::ptr::null_mut());
        let d = dup(t);
        check(!t.is_null() && !d.is_null() && d != t, b"a thread's duplicate is a handle of its own");
        check(CloseHandle(t) == 1, b"  the original closes");
        let mut code = 0u32;
        set_last_error(0);
        check(GetExitCodeThread(t, &mut code) == 0 && last_error() == ERROR_INVALID_HANDLE,
              b"  and is refused afterwards");
        check(WaitForSingleObject(d, 0) == WAIT_TIMEOUT, b"  the duplicate waits on the running thread");
        SetEvent(gate);
        check(WaitForSingleObject(d, 10_000) == 0 && GetExitCodeThread(d, &mut code) == 1 && code == 7,
              b"  and sees it end, with its exit code");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");
        CloseHandle(gate);

        let mut own: Handle = core::ptr::null_mut();
        let ok = DuplicateHandle(me(), GetCurrentThread(), me(), &mut own, 0, 0, DUPLICATE_SAME_ACCESS);
        check(ok == 1 && !own.is_null() && own as isize != -2 && CloseHandle(own) == 1 && closed(own),
              b"this thread's pseudo-handle duplicates to a real handle, which closes");

        let mut p: Handle = core::ptr::null_mut();
        let ok = DuplicateHandle(me(), me(), me(), &mut p, 0, 0, DUPLICATE_SAME_ACCESS);
        check(ok == 1 && !p.is_null() && p as isize != -1 && GetProcessId(p) == GetCurrentProcessId()
                  && GetExitCodeProcess(p, &mut code) == 1 && code == 259,
              b"this process's pseudo-handle duplicates to a real handle to this running process");
        let q = dup(p);
        check(!q.is_null() && q != p && CloseHandle(p) == 1 && GetExitCodeProcess(q, &mut code) == 1
                  && code == 259,
              b"  whose own duplicate outlives it");
        let mut r: Handle = core::ptr::null_mut();
        check(DuplicateHandle(q, GetCurrentThread(), q, &mut r, 0, 0, DUPLICATE_SAME_ACCESS) == 1
                  && CloseHandle(r) == 1,
              b"  and names this process as a source and a target");
        check(CloseHandle(q) == 1 && closed(q), b"  and closes once");
    }
}

fn ports_and_mappings() {
    unsafe {
        let port = CreateIoCompletionPort(INVALID, core::ptr::null_mut(), 0, 0);
        let d = dup(port);
        check(!port.is_null() && !d.is_null() && d != port && CloseHandle(port) == 1,
              b"a completion port's duplicate; the original closed");
        let (mut bytes, mut key, mut ov) = (0u32, 0usize, core::ptr::null_mut());
        check(PostQueuedCompletionStatus(d, 12, 34, core::ptr::null_mut()) == 1
                  && GetQueuedCompletionStatus(d, &mut bytes, &mut key, &mut ov, 0) == 1
                  && bytes == 12 && key == 34,
              b"  the duplicate posts to the port and takes the packet");
        check(CloseHandle(d) == 1 && PostQueuedCompletionStatus(d, 1, 1, core::ptr::null_mut()) == 0
                  && last_error() == ERROR_INVALID_HANDLE,
              b"  and once closed, the port refuses it");

        let m = CreateFileMappingW(INVALID, core::ptr::null_mut(), 0x04, 0, 0x1000, core::ptr::null());
        let d = dup(m);
        check(!m.is_null() && !d.is_null() && d != m && CloseHandle(m) == 1,
              b"a mapping's duplicate; the original closed");
        let view = MapViewOfFile(d, 0x0002 | 0x0004, 0, 0, 0);
        let worked = !view.is_null() && {
            view.write_volatile(0x5A);
            view.read_volatile() == 0x5A
        };
        check(worked, b"  the duplicate maps a view that reads and writes");
        if !view.is_null() {
            UnmapViewOfFile(view);
        }
        check(CloseHandle(d) == 1 && MapViewOfFile(d, 0x0004, 0, 0, 0).is_null(),
              b"  and once closed, maps nothing");
    }
}

fn files_and_pipes() {
    unsafe {
        let mut path = [0u16; 260];
        GetModuleFileNameW(core::ptr::null_mut(), path.as_mut_ptr(), 260);
        let f = CreateFileW(path.as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0,
                            core::ptr::null_mut());
        let d = dup(f);
        check(f != INVALID && !d.is_null() && d != f && CloseHandle(f) == 1,
              b"an open file's duplicate; the original closed");
        let mut two = [0u8; 2];
        let mut n = 0u32;
        check(ReadFile(d, two.as_mut_ptr(), 2, &mut n, core::ptr::null_mut()) == 1 && n == 2 && two == *b"MZ",
              b"  the duplicate reads the file");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");

        let (mut r, mut wr) = (core::ptr::null_mut(), core::ptr::null_mut());
        CreatePipe(&mut r, &mut wr, core::ptr::null_mut(), 0);
        let d = dup(wr);
        check(!d.is_null() && d != wr && CloseHandle(wr) == 1, b"a pipe end's duplicate; the original closed");
        let mut got = [0u8; 2];
        check(WriteFile(d, b"hi".as_ptr(), 2, &mut n, core::ptr::null_mut()) == 1
                  && ReadFile(r, got.as_mut_ptr(), 2, &mut n, core::ptr::null_mut()) == 1 && got == *b"hi",
              b"  the duplicate writes into the pipe");
        CloseHandle(d);
        CloseHandle(r);
    }
}

fn sockets() {
    unsafe {
        let mut data = [0u8; 512];
        WSAStartup(0x0202, data.as_mut_ptr());
        let s = socket(2, 2, 17);
        let d = dup(s as Handle) as usize;
        check(s != usize::MAX && d != 0 && d != s && closesocket(s) == 0,
              b"a socket's duplicate; the original closed with closesocket");
        let mut fd = PollFd { fd: d, events: 0x0010, revents: 0 };
        check(WSAPoll(&mut fd, 1, 0) == 1, b"  the duplicate is still a live socket");
        let mut fd = PollFd { fd: s, events: 0x0010, revents: 0 };
        check(WSAPoll(&mut fd, 1, 0) == -1, b"  the original is not");
        check(CloseHandle(d as Handle) == 1, b"  CloseHandle closes the duplicate");
        let mut fd = PollFd { fd: d, events: 0x0010, revents: 0 };
        check(WSAPoll(&mut fd, 1, 0) == -1 && closesocket(d) == -1, b"  and the socket is gone");
    }
}

fn console() {
    unsafe {
        let before = GetFileAttributesW(w!("CONOUT$").as_ptr());
        let out = CreateFileW(w!("CONOUT$").as_ptr(), GENERIC_READ | GENERIC_WRITE, 2, core::ptr::null_mut(),
                              OPEN_EXISTING, 0, core::ptr::null_mut());
        check(out != INVALID && !out.is_null(), b"CreateFileW(\"CONOUT$\") opens the console's output");
        let mut mode = 0u32;
        check(GetFileType(out) == FILE_TYPE_CHAR && GetConsoleMode(out, &mut mode) == 1,
              b"  a character device with a console mode");
        let mut n = 0u32;
        check(WriteFile(out, MARKER.as_ptr(), MARKER.len() as u32, &mut n, core::ptr::null_mut()) == 1
                  && n == MARKER.len() as u32,
              b"  WriteFile through it writes the whole line");
        check(GetFileAttributesW(w!("CONOUT$").as_ptr()) == before,
              b"  and no file of that name was made or changed");
        let d = dup(out);
        check(!d.is_null() && d != out && CloseHandle(out) == 1
                  && WriteFile(d, b"".as_ptr(), 0, &mut n, core::ptr::null_mut()) == 1,
              b"  its duplicate outlives it");
        check(CloseHandle(d) == 1 && closed(d), b"  and closes once");

        let std = GetStdHandle(STD_OUTPUT_HANDLE);
        let d = dup(std);
        check(!d.is_null() && d != std && GetFileType(d) == GetFileType(std) && CloseHandle(d) == 1,
              b"standard output's duplicate is a console handle of its own");

        let prefixed = CreateFileW(w!("\\\\.\\CONOUT$").as_ptr(), GENERIC_WRITE, 2, core::ptr::null_mut(),
                                   OPEN_EXISTING, 0, core::ptr::null_mut());
        check(prefixed != INVALID && GetFileType(prefixed) == FILE_TYPE_CHAR,
              b"\\\\.\\CONOUT$ is the console too");
        CloseHandle(prefixed);
        let input = CreateFileW(w!("conin$").as_ptr(), GENERIC_READ | GENERIC_WRITE, 1, core::ptr::null_mut(),
                                OPEN_EXISTING, 0, core::ptr::null_mut());
        check(input != INVALID && GetConsoleMode(input, &mut mode) == 1
                  && WriteFile(input, b"x".as_ptr(), 1, &mut n, core::ptr::null_mut()) == 0,
              b"CONIN$ is the console's input, which cannot be written");
        CloseHandle(input);
        let con = CreateFileW(w!("CON").as_ptr(), GENERIC_WRITE, 2, core::ptr::null_mut(), OPEN_EXISTING, 0,
                              core::ptr::null_mut());
        check(con != INVALID && GetFileType(con) == FILE_TYPE_CHAR, b"CON for writing is the console's output");
        CloseHandle(con);
        set_last_error(0);
        let both = CreateFileW(w!("CON").as_ptr(), GENERIC_READ | GENERIC_WRITE, 3, core::ptr::null_mut(),
                               OPEN_EXISTING, 0, core::ptr::null_mut());
        check(both == INVALID && last_error() == ERROR_FILE_NOT_FOUND,
              b"CON for reading and writing is ERROR_FILE_NOT_FOUND, as documented");

        let (mut r, mut wr) = (core::ptr::null_mut(), core::ptr::null_mut());
        CreatePipe(&mut r, &mut wr, core::ptr::null_mut(), 0);
        set_last_error(0);
        check(GetConsoleMode(wr, &mut mode) == 0 && last_error() == ERROR_INVALID_HANDLE,
              b"a pipe has no console mode");
        CloseHandle(r);
        CloseHandle(wr);
    }
}

fn close_source() {
    unsafe {
        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let mut d: Handle = core::ptr::null_mut();
        let ok = DuplicateHandle(me(), e, me(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS | DUPLICATE_CLOSE_SOURCE);
        check(ok == 1 && !d.is_null() && SetEvent(d) == 1 && SetEvent(e) == 0,
              b"DUPLICATE_CLOSE_SOURCE: the duplicate works and the source is closed");
        CloseHandle(d);

        let mut x: Handle = core::ptr::null_mut();
        set_last_error(0);
        check(DuplicateHandle(me(), e, me(), &mut x, 0, 0, DUPLICATE_CLOSE_SOURCE) == 0
                  && last_error() == ERROR_INVALID_HANDLE && x.is_null(),
              b"  a source that is not open is ERROR_INVALID_HANDLE, with or without it");

        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        check(DuplicateHandle(me(), e, core::ptr::null_mut(), core::ptr::null_mut(), 0, 0, DUPLICATE_CLOSE_SOURCE) == 1
                  && SetEvent(e) == 0,
              b"  with no target process it only closes the source");

        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        set_last_error(0);
        check(DuplicateHandle(me(), e, e, &mut x, 0, 0, DUPLICATE_CLOSE_SOURCE) == 0
                  && last_error() == ERROR_INVALID_HANDLE && SetEvent(e) == 0,
              b"  into what is no process: ERROR_INVALID_HANDLE, and the source closed regardless");
    }
}

fn flags() {
    unsafe {
        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        let mut f = 0xFFu32;
        check(GetHandleInformation(e, &mut f) == 1 && f == 0, b"a new handle has neither flag");
        check(SetHandleInformation(e, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 1
                  && GetHandleInformation(e, &mut f) == 1 && f == HANDLE_FLAG_INHERIT,
              b"SetHandleInformation sets HANDLE_FLAG_INHERIT and it is kept");
        check(SetHandleInformation(e, HANDLE_FLAG_PROTECT_FROM_CLOSE, HANDLE_FLAG_PROTECT_FROM_CLOSE) == 1
                  && closed(e) && SetEvent(e) == 1,
              b"  protected from close, CloseHandle refuses it and it stays open");
        let mut d: Handle = core::ptr::null_mut();
        check(DuplicateHandle(me(), e, me(), &mut d, 0, 1, DUPLICATE_SAME_ACCESS) == 1
                  && GetHandleInformation(d, &mut f) == 1 && f == HANDLE_FLAG_INHERIT,
              b"  a duplicate asked to be inheritable is, and is not protected");
        CloseHandle(d);
        check(SetHandleInformation(e, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0) == 1 && CloseHandle(e) == 1,
              b"  unprotected, it closes");
        set_last_error(0);
        check(GetHandleInformation(e, &mut f) == 0 && last_error() == ERROR_INVALID_HANDLE
                  && SetHandleInformation(e, HANDLE_FLAG_INHERIT, 0) == 0,
              b"  and a closed handle has no information to get or set");
        let e2 = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        check(GetHandleInformation(e2, &mut f) == 1 && f == 0,
              b"  a new handle given the same number starts with no flags");
        CloseHandle(e2);
    }
}

fn refusals() {
    unsafe {
        let mut d: Handle = core::ptr::null_mut();
        set_last_error(0);
        check(DuplicateHandle(me(), core::ptr::null_mut(), me(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS) == 0
                  && last_error() == ERROR_INVALID_HANDLE,
              b"DuplicateHandle of null is ERROR_INVALID_HANDLE");
        let mut data = [0u8; 600];
        let find = FindFirstFileW(w!("*").as_ptr(), data.as_mut_ptr());
        set_last_error(0);
        check(find != INVALID && DuplicateHandle(me(), find, me(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS) == 0
                  && last_error() == ERROR_INVALID_HANDLE,
              b"  so is a directory search, which is not a kernel object");
        FindClose(find);
        let e = CreateEventW(core::ptr::null_mut(), 1, 0, core::ptr::null());
        set_last_error(0);
        check(OpenProcess(0x1F_FFFF, 0, 0x7777).is_null() && last_error() == 87,
              b"  a process that is not there cannot be opened, to take a handle from");
        set_last_error(0);
        check(DuplicateHandle(GetCurrentThread(), e, me(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS) == 0
                  && last_error() == ERROR_INVALID_HANDLE,
              b"  a thread where a process goes is ERROR_INVALID_HANDLE");
        CloseHandle(e);
    }
}

/// Whether a wide string is an ASCII one, ignoring case.
fn same(p: &[u16], s: &[u8]) -> bool {
    p.len() == s.len() && p.iter().zip(s).all(|(&a, &b)| a < 0x80 && (a as u8).eq_ignore_ascii_case(&b))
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

fn module_names() {
    unsafe {
        let mut p = [0u16; 260];
        let n = GetModuleFileNameW(core::ptr::null_mut(), p.as_mut_ptr(), 260) as usize;
        check(same(&p[..n], b"C:\\APITEST.EXE") && p[n] == 0,
              b"GetModuleFileNameW(NULL) is the program's full path, with the drive");
        let mut a = [0u8; 260];
        let k = GetModuleFileNameA(core::ptr::null_mut(), a.as_mut_ptr(), 260) as usize;
        check(k == n && a[..k].eq_ignore_ascii_case(b"C:\\APITEST.EXE"), b"  and GetModuleFileNameA says the same");

        let mut small = [0xFFFFu16; 8];
        set_last_error(0);
        let got = GetModuleFileNameW(core::ptr::null_mut(), small.as_mut_ptr(), 5);
        check_val(got == 5 && small[4] == 0 && same(&small[..4], b"C:\\A") && small[5] == 0xFFFF
                      && last_error() == ERROR_INSUFFICIENT_BUFFER,
                  b"  too small: cut to the room with its NUL, the room returned, ERROR_INSUFFICIENT_BUFFER",
                  got as u64);
        let mut exact = [0u16; 260];
        set_last_error(0);
        let got = GetModuleFileNameW(core::ptr::null_mut(), exact.as_mut_ptr(), n as u32);
        check(got == n as u32 && exact[n - 1] == 0 && last_error() == ERROR_INSUFFICIENT_BUFFER,
              b"  room for the name but not its NUL is too small too");
        set_last_error(0);
        let got = GetModuleFileNameW(core::ptr::null_mut(), exact.as_mut_ptr(), n as u32 + 1);
        check(got == n as u32 && exact[n] == 0, b"  and room for both is enough");

        let ws2 = GetModuleHandleW(w!("ws2_32.dll").as_ptr());
        let n = GetModuleFileNameW(ws2, p.as_mut_ptr(), 260) as usize;
        check(!ws2.is_null() && same(&p[..n], b"C:\\WS2_32.DLL"),
              b"a library from the system directory: its own path, C:\\ws2_32.dll");
        let mut ex = [0u16; 260];
        let m = K32GetModuleFileNameExW(me(), ws2, ex.as_mut_ptr(), 260) as usize;
        check(m == n && ex[..m] == p[..n], b"  and K32GetModuleFileNameExW agrees");

        let k32 = GetModuleHandleW(w!("kernel32.dll").as_ptr());
        let n = GetModuleFileNameW(k32, p.as_mut_ptr(), 260) as usize;
        check(same(&p[..n], b"C:\\KERNEL32.SHM"), b"kernel32 is the file it was read from, C:\\KERNEL32.SHM");

        set_last_error(0);
        check(GetModuleFileNameW(0x1234 as Handle, p.as_mut_ptr(), 260) == 0 && last_error() == ERROR_MOD_NOT_FOUND,
              b"an address that is no module is ERROR_MOD_NOT_FOUND");

        if no_writing() {
            return;
        }
        // A library loaded from a folder of the program's own, the way a
        // game's are.
        CreateDirectoryW(w!("C:\\HNDTEST").as_ptr(), core::ptr::null_mut());
        CopyFileW(w!("C:\\MUNINN.DLL").as_ptr(), w!("C:\\HNDTEST\\HNDDLL.DLL").as_ptr(), 0);
        let lib = LoadLibraryW(w!("C:\\HNDTEST\\HNDDLL.DLL").as_ptr());
        let n = GetModuleFileNameW(lib, p.as_mut_ptr(), 260) as usize;
        check(!lib.is_null() && !GetProcAddress(lib, b"muninn_answer\0".as_ptr()).is_null()
                  && same(&p[..n], b"C:\\HNDTEST\\HNDDLL.DLL"),
              b"a library loaded from a folder: C:\\HNDTEST\\HNDDLL.DLL, where it was read from");
    }
}
