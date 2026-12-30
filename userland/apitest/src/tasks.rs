//! Processes and threads as things a program has handles to: a child
//! started suspended, looked into and written to, stopped, ended; what each
//! right allows; and what is left of one that is over.
//!
//! Every expectation holds on Windows, where this was run to check it.

use crate::family::{is, start, How, Made, Words, CREATE_NO_WINDOW};
use crate::{check, check_val, last_error, section, set_last_error, w};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn CreateFileMappingW(file: Handle, security: *const c_void, protect: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void, how: u32, flags: u32, template: Handle) -> Handle;
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *const c_void, size: u32) -> i32;
    fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn ReadFile(h: Handle, into: *mut u8, n: u32, got: *mut u32, overlapped: *mut c_void) -> i32;
    fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
    fn WriteFile(h: Handle, from: *const u8, n: u32, put: *mut u32, overlapped: *mut c_void) -> i32;
    fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn CreateThread(security: *const c_void, stack: usize, f: unsafe extern "system" fn(usize) -> u32, a: usize, flags: u32, id: *mut u32) -> Handle;
    fn DuplicateHandle(from: Handle, h: Handle, to: Handle, made: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn ExitThread(code: u32) -> !;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn GetExitCodeThread(h: Handle, code: *mut u32) -> i32;
    fn GetHandleInformation(h: Handle, flags: *mut u32) -> i32;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetModuleHandleW(name: *const u16) -> *const u8;
    fn GetProcessId(h: Handle) -> u32;
    fn GetProcessIdOfThread(h: Handle) -> u32;
    fn GetProcessTimes(h: Handle, began: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn GetSystemTimeAsFileTime(at: *mut u64);
    fn GetThreadContext(h: Handle, context: *mut u8) -> i32;
    fn GetThreadId(h: Handle) -> u32;
    fn GetThreadPriority(h: Handle) -> i32;
    fn GetThreadTimes(h: Handle, began: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn QueryFullProcessImageNameW(h: Handle, flags: u32, into: *mut u16, size: *mut u32) -> i32;
    fn ReadProcessMemory(h: Handle, at: *const c_void, into: *mut c_void, size: usize, read: *mut usize) -> i32;
    fn ResumeThread(h: Handle) -> u32;
    fn SetThreadContext(h: Handle, context: *const u8) -> i32;
    fn SetThreadPriority(h: Handle, priority: i32) -> i32;
    fn Sleep(ms: u32);
    fn SuspendThread(h: Handle) -> u32;
    fn TerminateProcess(h: Handle, code: u32) -> i32;
    fn TerminateThread(h: Handle, code: u32) -> i32;
    fn VirtualAllocEx(h: Handle, at: *const c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFreeEx(h: Handle, at: *const c_void, bytes: usize, kind: u32) -> i32;
    fn VirtualProtectEx(h: Handle, at: *const c_void, bytes: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualQueryEx(h: Handle, at: *const c_void, into: *mut [u64; 6], size: usize) -> usize;
    fn WaitForMultipleObjects(n: u32, h: *const Handle, all: i32, ms: u32) -> u32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn WriteProcessMemory(h: Handle, at: *mut c_void, from: *const c_void, size: usize, put: *mut usize) -> i32;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQueryInformationProcess(h: Handle, class: u32, into: *mut u64, size: u32, got: *mut u32) -> i32;
}

const CREATE_SUSPENDED: u32 = 4;
const STILL_ACTIVE: u32 = 259;
const TIMEOUT: u64 = 0x102;
const FAILED: u64 = 0xFFFF_FFFF;

// Rights.
const SYNCHRONIZE: u32 = 0x0010_0000;
const ALL: u32 = 0x001F_FFFF;
const LIMITED: u32 = 0x1000;

// The words between the two.
/// Set by the child as it begins.
const HERE: usize = 0;
/// How it is to end: the exit code, once it is not zero.
const GO: usize = 1;
/// Counts for as long as the child runs.
const BEATS: usize = 2;
/// What it finds in `LEFT`.
const FOUND: usize = 3;
const IDS: usize = 4;
/// Handles of the child's own, which it leaves here: a pipe's two ends, a
/// section, and a file.
const ITS: usize = 8;
/// One it has been given to write a byte to.
const GIVEN: usize = 16;
/// What it finds its own to be once it is told to look: 1 for a handle.
const LOOK: usize = 17;
const FINDS: usize = 18;

/// Written by the parent before the child has run.
static mut LEFT: u64 = 1;

pub fn child() {
    if ![b" task-child ".as_slice(), b" task-leaver ", b" task-holder ", b" task-faller "].iter().any(|&what| is(what)) {
        return;
    }
    unsafe {
        let Some(words) = Words::new(w!("apitestTasks"), true) else { ExitProcess(99) };
        words.set(FOUND, (&raw const LEFT).read_volatile());
        words.set(IDS, GetCurrentProcessId() as u64);
        words.set(IDS + 1, GetCurrentThreadId() as u64);
        if is(b" task-holder ") {
            holds(&words);
        }
        words.set(HERE, 1);
        if is(b" task-leaver ") {
            CreateThread(null(), 0, stays, 0, 0, null_mut());
            ExitThread(5);
        }
        if is(b" task-faller ") {
            CreateThread(null(), 0, falls, 0, 0, null_mut());
            stays(0);
        }
        while words.get(GO) == 0 {
            words.set(BEATS, words.get(BEATS) + 1);
            if words.get(LOOK) == 1 {
                for i in 0..5 {
                    let mut flags = 0;
                    let there = GetHandleInformation(words.get(ITS + i) as usize as Handle, &mut flags);
                    words.set(FINDS + i, there as u64);
                }
                words.set(LOOK, 2);
            }
            Sleep(1);
        }
        ExitProcess(words.get(GO) as u32);
    }
}

unsafe fn holds(words: &Words) {
    unsafe {
        let mut n = 0;
        WriteFile(words.get(GIVEN) as usize as Handle, b"g".as_ptr(), 1, &mut n, null_mut());
        let [mut r, mut w] = [null_mut(); 2];
        CreatePipe(&mut r, &mut w, null(), 0);
        WriteFile(w, b"abc".as_ptr(), 3, &mut n, null_mut());
        let m = CreateFileMappingW(-1isize as Handle, null(), 4, 0, 4096, null());
        let at = MapViewOfFile(m, 6, 0, 0, 0) as *mut u64;
        at.write_volatile(0x5EC7_1015);
        let mut own = [0u16; 300];
        GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300);
        let f = CreateFileW(own.as_ptr(), 0x8000_0000, 7, null(), 3, 0, null_mut());
        let mut kept = null_mut();
        DuplicateHandle(GetCurrentProcess(), f, GetCurrentProcess(), &mut kept, 0, 0, 2);
        SetHandleInformation(kept, 2, 2);
        for (i, h) in [r, w, m, f, kept].into_iter().enumerate() {
            words.set(ITS + i, h as u64);
        }
    }
}

/// Goes on when the thread that began the program has gone.
unsafe extern "system" fn stays(_: usize) -> u32 {
    unsafe {
        let Some(words) = Words::new(w!("apitestTasks"), true) else { return 98 };
        while words.get(GO) == 0 {
            Sleep(1);
        }
        words.get(GO) as u32
    }
}

/// The answer of a call that says yes or no, or the error above 1000.
fn answer(ok: i32) -> u64 {
    if ok != 0 { 1 } else { 1000 + last_error() as u64 }
}

/// Until the child has said that it is there.
unsafe fn arrives(words: &Words) -> bool {
    (0..3000).any(|_| {
        let there = words.get(HERE) != 0;
        if !there {
            unsafe { Sleep(1) };
        }
        there
    })
}

unsafe fn begin(words: &Words, what: &[u8], flags: u32) -> Option<Made> {
    words.clear();
    let (error, made) = unsafe { start(&How { what, flags: CREATE_NO_WINDOW | flags, ..How::USUAL }) };
    check_val(error == 0, b"a child", error as u64).then_some(made)
}

unsafe fn suspended(words: &Words) -> Option<Made> {
    unsafe {
        let made = begin(words, b" task-child ", CREATE_SUSPENDED)?;
        let (p, t) = (made.process, made.thread);
        Sleep(50);
        let mut code = 0;
        GetExitCodeProcess(p, &mut code);
        check(words.get(HERE) == 0 && code == STILL_ACTIVE, b"started suspended it is there and has run nothing");
        check(made.process_id != GetCurrentProcessId() && made.process_id % 4 == 0 && made.process_id != made.thread_id,
              b"its number is its own, a multiple of four, and not its thread's");
        check(GetProcessId(p) == made.process_id && GetThreadId(t) == made.thread_id && GetProcessIdOfThread(t) == made.process_id,
              b"and is what the handles say");
        set_last_error(777);
        check(GetProcessId(t) == 0 && last_error() == 6 && GetThreadId(p) == 0 && last_error() == 6,
              b"each handle is only of its own kind");

        // The child's memory. Its PEB is where ProcessBasicInformation says,
        // and has where the image is at 0x10.
        let mut basic = [0u64; 6];
        let status = NtQueryInformationProcess(p, 0, basic.as_mut_ptr(), 48, null_mut());
        check_val(status == 0 && basic[0] as u32 == STILL_ACTIVE && basic[4] == made.process_id as u64
                  && basic[5] == GetCurrentProcessId() as u64, b"ProcessBasicInformation: running, its number and its parent's",
                  status as u64);
        let mut base = 0u64;
        let mut n = 0usize;
        let ok = ReadProcessMemory(p, (basic[1] + 0x10) as *const c_void, &raw mut base as *mut c_void, 8, &mut n);
        check(ok == 1 && n == 8 && base != 0, b"its PEB can be read before it has run");
        let mut head = 0u16;
        ReadProcessMemory(p, base as *const c_void, &raw mut head as *mut c_void, 2, &mut n);
        check(head == 0x5A4D, b"and its image");
        let ours = GetModuleHandleW(null()) as u64;
        let value = 0x1234_5678_9ABC_DEF0u64;
        let there = (&raw const LEFT) as u64 - ours + base;
        let ok = WriteProcessMemory(p, there as *mut c_void, &raw const value as *const c_void, 8, &mut n);
        check(ok == 1 && n == 8 && (&raw const LEFT).read_volatile() == 1, b"a variable of its is written, and not this program's");

        let m = VirtualAllocEx(p, null(), 0x3000, 0x3000, 4) as u64;
        let mut info = [0u64; 6];
        let got = VirtualQueryEx(p, m as *const c_void, &mut info, 48);
        check(m != 0 && got == 48 && info[0] == m && info[3] == 0x3000 && info[4] == 0x4_0000_1000, b"memory got in it, and asked about");
        let long = [0x5Au8; 600];
        let ok = WriteProcessMemory(p, (m + 0xF00) as *mut c_void, long.as_ptr() as *const c_void, 600, &mut n);
        let mut back = [0u8; 700];
        let read = ReadProcessMemory(p, (m + 0xF00) as *const c_void, back.as_mut_ptr() as *mut c_void, 700, null_mut());
        check(ok == 1 && n == 600 && read == 1 && back[..600].iter().all(|&b| b == 0x5A) && back[600] == 0, b"written across a page, and read back");
        n = 77;
        let end = answer(ReadProcessMemory(p, (m + 0x2FF0) as *const c_void, back.as_mut_ptr() as *mut c_void, 32, &mut n));
        check_val(end == 1299, b"reading past its end: ERROR_PARTIAL_COPY", end);
        check_val(n == 16, b"with what there was", n as u64);
        let none = answer(ReadProcessMemory(p, 0x10 as *const c_void, back.as_mut_ptr() as *mut c_void, 8, &mut n));
        check_val(none == 1299 && n == 0, b"where there is nothing: the same", none);
        let mut was = 0;
        let ok = VirtualProtectEx(p, m as *const c_void, 0x1000, 2, &mut was);
        check(ok == 1 && was == 4, b"made read-only");
        n = 77;
        let no = answer(WriteProcessMemory(p, m as *mut c_void, long.as_ptr() as *const c_void, 8, &mut n));
        check_val(no == 1998 && n == 77, b"it is not written: ERROR_NOACCESS, and nothing said of how much", n as u64);
        check(VirtualFreeEx(p, m as *const c_void, 0, 0x8000) == 1 && VirtualQueryEx(p, m as *const c_void, &mut info, 48) == 48
              && info[4] as u32 == 0x1_0000, b"and freed");

        // Its registers, before its first instruction.
        #[repr(align(16))]
        struct Context([u8; 1232]);
        let mut c = Context([0; 1232]);
        c.0[0x30..0x34].copy_from_slice(&0x0010_0003u32.to_le_bytes());
        let ok = GetThreadContext(t, c.0.as_mut_ptr());
        let rip = u64::from_le_bytes([c.0[0xF8], c.0[0xF9], c.0[0xFA], c.0[0xFB], c.0[0xFC], c.0[0xFD], c.0[0xFE], c.0[0xFF]]);
        check(ok == 1 && rip != 0 && SetThreadContext(t, c.0.as_ptr()) == 1, b"its first registers, read and put back");

        let was = ResumeThread(t);
        check_val(was == 1 && arrives(words), b"ResumeThread: it runs", was as u64);
        check_val(words.get(FOUND) == value, b"and finds what was written", words.get(FOUND));
        check(words.get(IDS) == made.process_id as u64 && words.get(IDS + 1) == made.thread_id as u64, b"it knows itself by the same numbers");
        let was = SuspendThread(t);
        let beats = words.get(BEATS);
        Sleep(30);
        check(was == 0 && words.get(BEATS) == beats, b"suspended while it runs, it stops");
        check(ResumeThread(t) == 1 && ResumeThread(t) == 0, b"and goes on");
        Some(made)
    }
}

unsafe fn rights(made: &Made) {
    unsafe {
        let me = GetCurrentProcess();
        set_last_error(777);
        let none = |h: Handle| h.is_null() && { let e = last_error(); set_last_error(777); e == 87 };
        check(none(OpenProcess(ALL, 0, 0)) && none(OpenProcess(ALL, 0, 0x7FFF_FFF0)) && none(OpenThread(ALL, 0, 0))
              && none(OpenThread(ALL, 0, 0x7FFF_FFF0)), b"no process and no thread of a number: ERROR_INVALID_PARAMETER");
        let h = OpenProcess(ALL, 1, made.process_id + 1);
        let mut flags = 0;
        GetHandleInformation(h, &mut flags);
        check(GetProcessId(h) == made.process_id && flags == 1, b"a process opened, by its number or near it, and marked for a child");
        CloseHandle(h);

        let mut v = 0u64;
        let mut n = 0usize;
        let mut code = 0;
        let h = OpenProcess(LIMITED, 0, made.process_id);
        check(GetExitCodeProcess(h, &mut code) == 1 && code == STILL_ACTIVE, b"with the right to ask, it can be asked");
        let ended = answer(TerminateProcess(h, 1));
        let read = answer(ReadProcessMemory(h, 0x10000 as *const c_void, &raw mut v as *mut c_void, 8, &mut n));
        let waited = WaitForSingleObject(h, 0);
        check_val(ended == 1005 && read == 1005 && waited as u64 == FAILED && last_error() == 5,
                  b"and not ended, read or waited for: ERROR_ACCESS_DENIED", ended << 32 | read);
        CloseHandle(h);
        let h = OpenProcess(SYNCHRONIZE, 0, made.process_id);
        let asked = answer(GetExitCodeProcess(h, &mut code));
        check_val(WaitForSingleObject(h, 0) as u64 == TIMEOUT && asked == 1005, b"with the right to wait, the reverse", asked);
        CloseHandle(h);
        let h = OpenProcess(0x400, 0, made.process_id);
        check(GetExitCodeProcess(h, &mut code) == 1, b"the full right to ask has the limited one in it");
        CloseHandle(h);

        let mut less = null_mut();
        DuplicateHandle(me, made.process, me, &mut less, SYNCHRONIZE, 0, 0);
        let asked = answer(GetExitCodeProcess(less, &mut code));
        check_val(WaitForSingleObject(less, 0) as u64 == TIMEOUT && asked == 1005, b"a duplicate that allows less allows less", asked);
        CloseHandle(less);
        let mut mine = null_mut();
        DuplicateHandle(me, me, me, &mut mine, 0, 0, 2);
        check(GetProcessId(mine) == GetCurrentProcessId() && WaitForSingleObject(mine, 0) as u64 == TIMEOUT,
              b"GetCurrentProcess duplicated is a handle to this process");
        CloseHandle(mine);

        let h = OpenThread(0x800, 0, made.thread_id);
        let stopped = SuspendThread(h);
        let error = last_error();
        check(GetThreadId(h) == made.thread_id && stopped as u64 == FAILED && error == 5, b"a thread, the same");
        let set = answer(SetThreadPriority(h, 1));
        check_val(GetThreadPriority(h) == 0 && set == 1005, b"whose priority it may ask and not set", set);
        CloseHandle(h);
        let h = OpenThread(0x400, 0, made.thread_id);
        let set = answer(SetThreadPriority(h, -1));
        let asked = GetThreadPriority(h);
        check_val(set == 1 && asked == i32::MAX && last_error() == 5 && GetThreadPriority(made.thread) == -1,
                  b"and with the right to set it, the reverse", set);
        CloseHandle(h);
        let asked = GetThreadPriority(made.process);
        let error = last_error();
        let set = answer(SetThreadPriority(null_mut(), 0));
        check_val(asked == i32::MAX && error == 6 && set == 1006, b"what is no thread has none: ERROR_INVALID_HANDLE", set);

        let mut path = [0u16; 300];
        let mut own = [0u16; 300];
        let mut n = 300;
        let len = GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300);
        check(QueryFullProcessImageNameW(made.process, 0, path.as_mut_ptr(), &mut n) == 1 && n == len
              && (0..len as usize).all(|i| path[i] == own[i]), b"its file is this one");
        n = len;
        let no = answer(QueryFullProcessImageNameW(made.process, 0, path.as_mut_ptr(), &mut n));
        check_val(no == 1122, b"which without room for it is ERROR_INSUFFICIENT_BUFFER", no);
    }
}

unsafe fn over(made: Made) {
    unsafe {
        let (p, t) = (made.process, made.thread);
        let event = CreateEventW(null(), 0, 0, null());
        check(WaitForMultipleObjects(2, [event, p].as_ptr(), 0, 20) as u64 == TIMEOUT, b"waiting for an event or the process");
        let done = answer(TerminateProcess(p, 77));
        let waited = WaitForMultipleObjects(2, [event, p].as_ptr(), 0, 10_000);
        check_val(done == 1 && waited == 1, b"TerminateProcess, and the wait is over", done << 32 | waited as u64);
        let (mut code, mut other) = (0, 0);
        GetExitCodeProcess(p, &mut code);
        WaitForSingleObject(t, 10_000);
        GetExitCodeThread(t, &mut other);
        check_val(code == 77 && other == 77, b"with that code, and its thread's the same", other as u64);
        let again = answer(TerminateProcess(p, 78));
        check_val(again == 1005, b"which cannot be done twice", again);
        let mut v = 0u64;
        let mut n = 0usize;
        let read = answer(ReadProcessMemory(p, 0x10000 as *const c_void, &raw mut v as *mut c_void, 8, &mut n));
        check_val(read == 1299, b"its memory is gone", read);
        let was = SuspendThread(t);
        check_val(was as u64 == FAILED && last_error() == 5, b"its thread cannot be stopped", (was as u64) << 32 | last_error() as u64);
        check(ResumeThread(t) == 0, b"but let go on, which is nothing");
        let ended = answer(TerminateThread(t, 78));
        GetExitCodeThread(t, &mut other);
        check_val(ended == 1 && other == 77, b"nor ended again, but that is no error", ended);
        let kept = GetThreadPriority(t);
        check_val(kept == -1 && SetThreadPriority(t, 2) == 1 && GetThreadPriority(t) == 2,
                  b"its priority is what it was, and can still be set", kept as u32 as u64);
        let mut now = 0;
        GetSystemTimeAsFileTime(&mut now);
        let [mut began, mut ended, mut kernel, mut user] = [0u64; 4];
        let ok = GetProcessTimes(p, &mut began, &mut ended, &mut kernel, &mut user);
        const MINUTE: u64 = 600_000_000;
        check(ok == 1 && began < ended && ended <= now && began + MINUTE > now, b"when it began and ended is known");
        let ok = GetThreadTimes(t, &mut began, &mut ended, &mut kernel, &mut user);
        check(ok == 1 && began < ended && ended <= now && began + MINUTE > now, b"and its thread");
        let h = OpenProcess(LIMITED, 0, made.process_id);
        check(GetExitCodeProcess(h, &mut code) == 1 && code == 77, b"while a handle is open it can still be opened");
        for h in [h, p, t, event] {
            CloseHandle(h);
        }
        set_last_error(777);
        let h = OpenProcess(LIMITED, 0, made.process_id);
        check_val(h.is_null() && last_error() == 87, b"and then no more", last_error() as u64);
    }
}

/// Handles from one process to another, both ways.
unsafe fn between(words: &Words) {
    unsafe {
        let Some(made) = begin(words, b" task-holder ", CREATE_SUSPENDED) else { return };
        let (me, p) = (GetCurrentProcess(), made.process);
        let [mut r, mut w] = [null_mut(); 2];
        CreatePipe(&mut r, &mut w, null(), 0);
        let mut there = null_mut();
        let put = answer(DuplicateHandle(me, w, p, &mut there, 0, 0, 2 | 1));
        let mut flags = 0;
        check_val(put == 1 && GetHandleInformation(w, &mut flags) == 0, b"a pipe put into a process that has not run, and closed here", put);
        words.set(GIVEN, there as u64);
        ResumeThread(made.thread);
        let mut byte = 0u8;
        let mut n = 0;
        ReadFile(r, &mut byte, 1, &mut n, null_mut());
        check(arrives(words) && byte == b'g', b"which writes to it");
        let its = |i: usize| words.get(ITS + i) as usize as Handle;

        let mut h = null_mut();
        let took = answer(DuplicateHandle(p, its(0), me, &mut h, 0, 0, 2));
        let mut text = [0u8; 3];
        ReadFile(h, text.as_mut_ptr(), 3, &mut n, null_mut());
        check_val(took == 1 && n == 3 && text == *b"abc", b"a pipe taken out of it, with what was in it", took);
        CloseHandle(h);
        let took = answer(DuplicateHandle(p, its(2), me, &mut h, 0, 1, 2 | 1));
        let at = MapViewOfFile(h, 6, 0, 0, 0) as *mut u64;
        GetHandleInformation(h, &mut flags);
        check_val(took == 1 && !at.is_null() && at.read_volatile() == 0x5EC7_1015 && flags == 1,
                  b"a section, marked for a child of this one's, and its own closed", took);
        UnmapViewOfFile(at as *const c_void);
        CloseHandle(h);
        let took = answer(DuplicateHandle(p, its(4), me, &mut h, 0, 0, 2 | 1));
        let mut head = [0u8; 2];
        ReadFile(h, head.as_mut_ptr(), 2, &mut n, null_mut());
        check_val(took == 1 && head == *b"MZ", b"a file", took);
        CloseHandle(h);
        let took = answer(DuplicateHandle(p, its(3), null_mut(), null_mut(), 0, 0, 1));
        check_val(took == 1, b"DUPLICATE_CLOSE_SOURCE and no target only closes one", took);
        words.set(LOOK, 1);
        while words.get(LOOK) != 2 {
            Sleep(1);
        }
        check((0..5).all(|i| words.get(FINDS + i) == [1, 1, 0, 0, 1][i]), b"it has what was not closed, and the one that is protected");

        let took = answer(DuplicateHandle(p, -1isize as Handle, me, &mut h, 0, 0, 2));
        check_val(took == 1 && GetProcessId(h) == made.process_id, b"-1 of another process is that process", took);
        CloseHandle(h);
        let took = answer(DuplicateHandle(p, its(3), me, &mut h, 0, 0, 2));
        check_val(took == 1006, b"what it no longer has: ERROR_INVALID_HANDLE", took);
        let took = answer(DuplicateHandle(p, null_mut(), me, &mut h, 0, 0, 2));
        check_val(took == 1006, b"nor nothing", took);
        let weak = OpenProcess(LIMITED, 0, made.process_id);
        let took = answer(DuplicateHandle(weak, its(0), me, &mut h, 0, 0, 2));
        let gave = answer(DuplicateHandle(me, r, weak, &mut h, 0, 0, 2));
        check_val(took == 1005 && gave == 1005, b"by a handle that does not allow it, neither way: ERROR_ACCESS_DENIED", took << 32 | gave);
        CloseHandle(weak);

        // Its handles as a child's, by way of the list.
        SetHandleInformation(r, 1, 1);
        let mut marked = null_mut();
        DuplicateHandle(me, r, p, &mut marked, 0, 1, 2);
        words.set(HERE, 0);
        let how = How { what: b" task-child ", inherit: true, flags: CREATE_NO_WINDOW, list: Some(&[marked]), parent: Some(p), ..How::USUAL };
        let (error, second) = start(&how);
        let mut h = null_mut();
        let from = answer(DuplicateHandle(second.process, marked, me, &mut h, 0, 0, 2));
        check_val(error == 0 && from == 1, b"a child of another's has that one's handles", (error as u64) << 32 | from);
        CloseHandle(h);
        arrives(words);
        words.set(GO, 3);
        WaitForSingleObject(second.process, 10_000);
        WaitForSingleObject(p, 10_000);
        let gave = answer(DuplicateHandle(me, r, p, &mut h, 0, 0, 2));
        check_val(gave == 1005, b"into one that has ended: ERROR_ACCESS_DENIED", gave);
        for h in [r, p, made.thread, second.process, second.thread] {
            CloseHandle(h);
        }
    }
}

unsafe fn leaves(words: &Words) {
    unsafe {
        let Some(made) = begin(words, b" task-leaver ", 0) else { return };
        let first = WaitForSingleObject(made.thread, 10_000);
        let mut code = 0;
        GetExitCodeThread(made.thread, &mut code);
        check_val(first == 0 && code == 5 && WaitForSingleObject(made.process, 30) as u64 == TIMEOUT,
                  b"its first thread ends, and the program goes on", code as u64);
        words.set(GO, 21);
        let last = WaitForSingleObject(made.process, 10_000);
        GetExitCodeProcess(made.process, &mut code);
        check_val(last == 0 && code == 21, b"until the last does, with its code", code as u64);
        CloseHandle(made.thread);
        CloseHandle(made.process);
    }
}

unsafe extern "system" fn falls(_: usize) -> u32 {
    unsafe { core::arch::asm!("int 0x29", in("ecx") 7, options(noreturn)) }
}

/// Not its first, which the kernel puts back into order another way. What
/// is wrong afterwards is so for whoever has that core next, so there is
/// something to have it.
unsafe fn fallen(words: &Words) {
    unsafe {
        let mut good = 0;
        for _ in 0..8 {
            let Some(made) = begin(words, b" task-faller ", 0) else { return };
            let mut code = 0;
            WaitForSingleObject(made.process, 10_000);
            GetExitCodeProcess(made.process, &mut code);
            good += (code == 0xC000_0409) as u64;
            for _ in 0..20 {
                Sleep(1);
            }
            CloseHandle(made.thread);
            CloseHandle(made.process);
        }
        check_val(good == 8, b"a second thread's fault ends it, with what it was", good);
    }
}

unsafe fn adopted(words: &Words) {
    unsafe {
        let Some(parent) = begin(words, b" task-child ", CREATE_SUSPENDED) else { return };
        let (error, made) = start(&How { what: b" task-child ", flags: CREATE_NO_WINDOW, parent: Some(parent.process), ..How::USUAL });
        let mut basic = [0u64; 6];
        NtQueryInformationProcess(made.process, 0, basic.as_mut_ptr(), 48, null_mut());
        check_val(error == 0 && basic[5] == parent.process_id as u64, b"a child made another's by PROC_THREAD_ATTRIBUTE_PARENT_PROCESS",
                  error as u64);
        let runs = arrives(words);
        words.set(GO, 9);
        let mut code = 0;
        WaitForSingleObject(made.process, 10_000);
        GetExitCodeProcess(made.process, &mut code);
        check_val(runs && code == 9, b"which runs", code as u64);
        let weak = OpenProcess(LIMITED, 0, parent.process_id);
        let (error, _) = start(&How { what: b" task-child ", flags: CREATE_NO_WINDOW, parent: Some(weak), ..How::USUAL });
        check_val(error == 5, b"but not by a handle that does not allow it", error as u64);
        TerminateProcess(parent.process, 1);
        WaitForSingleObject(parent.process, 10_000);
        for h in [weak, parent.process, parent.thread, made.process, made.thread] {
            CloseHandle(h);
        }
    }
}

pub fn run() {
    let words = Words::new(w!("apitestTasks"), false);
    check(words.is_some(), b"a section both programs know by name");
    let Some(words) = words else { return };
    unsafe {
        section(b"a child started suspended");
        let made = suspended(&words);
        if let Some(made) = made {
            section(b"what a handle allows");
            rights(&made);
            section(b"a process that is over");
            over(made);
        }
        section(b"a program whose first thread leaves");
        leaves(&words);
        section(b"a program whose second thread falls");
        fallen(&words);
        section(b"handles between processes");
        between(&words);
        section(b"a child of another's");
        adopted(&words);
    }
    words.done();
}
