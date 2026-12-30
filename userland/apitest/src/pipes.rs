//! Pipes: anonymous, named, overlapped, and in messages
//! (kernel32/src/pipes.rs, and the kernel's pipe.rs behind it). Every
//! answer expected here is the one Windows 11 gave when this was run
//! there.

use crate::{check, check_val, last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn Sleep(ms: u32);
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn GetTickCount64() -> u64;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle) -> Handle;
    fn CreateFileA(name: *const u8, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle) -> Handle;
    fn GetFileType(h: Handle) -> u32;
    fn FlushFileBuffers(h: Handle) -> i32;
    fn DuplicateHandle(a: Handle, h: Handle, b: Handle, out: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn ReadFile(h: Handle, buf: *mut u8, n: u32, read: *mut u32, ov: *mut Overlapped) -> i32;
    fn WriteFile(h: Handle, buf: *const u8, n: u32, wrote: *mut u32, ov: *mut Overlapped) -> i32;
    fn ReadFileEx(h: Handle, buf: *mut u8, n: u32, ov: *mut Overlapped, routine: usize) -> i32;
    fn GetOverlappedResult(h: Handle, ov: *mut Overlapped, n: *mut u32, wait: i32) -> i32;
    fn CancelIo(h: Handle) -> i32;
    fn CancelIoEx(h: Handle, ov: *mut Overlapped) -> i32;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, n: u32) -> Handle;
    fn GetQueuedCompletionStatus(port: Handle, n: *mut u32, key: *mut usize, ov: *mut *mut Overlapped, ms: u32) -> i32;
    fn SetFileCompletionNotificationModes(h: Handle, modes: u8) -> i32;

    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *mut c_void, size: u32) -> i32;
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, most: u32, out: u32, inn: u32, ms: u32, security: *mut c_void) -> Handle;
    fn CreateNamedPipeA(name: *const u8, open: u32, mode: u32, most: u32, out: u32, inn: u32, ms: u32, security: *mut c_void) -> Handle;
    fn ConnectNamedPipe(h: Handle, ov: *mut Overlapped) -> i32;
    fn DisconnectNamedPipe(h: Handle) -> i32;
    fn WaitNamedPipeW(name: *const u16, ms: u32) -> i32;
    fn PeekNamedPipe(h: Handle, buf: *mut u8, room: u32, read: *mut u32, there: *mut u32, left: *mut u32) -> i32;
    fn SetNamedPipeHandleState(h: Handle, mode: *const u32, most: *const u32, ms: *const u32) -> i32;
    fn GetNamedPipeHandleStateW(h: Handle, mode: *mut u32, instances: *mut u32, most: *mut u32, ms: *mut u32, user: *mut u16, room: u32) -> i32;
    fn GetFileInformationByHandleEx(h: Handle, class: u32, info: *mut u8, room: u32) -> i32;
    fn GetNamedPipeInfo(h: Handle, flags: *mut u32, out: *mut u32, inn: *mut u32, most: *mut u32) -> i32;
    fn GetNamedPipeClientProcessId(h: Handle, id: *mut u32) -> i32;
    fn GetNamedPipeServerProcessId(h: Handle, id: *mut u32) -> i32;
    fn TransactNamedPipe(h: Handle, send: *const u8, n: u32, into: *mut u8, room: u32, read: *mut u32, ov: *mut Overlapped) -> i32;
}

#[repr(C)]
struct Overlapped {
    status: usize,
    count: usize,
    offset: u64,
    event: Handle,
}

impl Overlapped {
    const fn new(event: Handle) -> Overlapped {
        Overlapped { status: 0, count: 0, offset: 0, event }
    }
}

const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const INBOUND: u32 = 1;
const OUTBOUND: u32 = 2;
const DUPLEX: u32 = 3;
const FIRST_INSTANCE: u32 = 0x8_0000;
const TYPE_MESSAGE: u32 = 4;
const READ_MESSAGE: u32 = 2;
const NOWAIT: u32 = 1;
const BAD: Handle = usize::MAX as Handle;

pub fn run() {
    unsafe {
        anonymous();
        names();
        connecting();
        overlapped();
        ports();
        ends();
        messages();
        large();
        waiting();
        blocking();
    }
}

unsafe fn server(name: &[u16], open: u32, mode: u32, most: u32) -> Handle {
    unsafe { CreateNamedPipeW(name.as_ptr(), open, mode, most, 4096, 4096, 0, null_mut()) }
}

unsafe fn client(name: &[u16], flags: u32) -> Handle {
    unsafe { CreateFileW(name.as_ptr(), READ | WRITE, 0, null_mut(), OPEN_EXISTING, flags, null_mut()) }
}

/// What a read answers: 1 or the error, and how many bytes.
unsafe fn read(h: Handle, buf: &mut [u8]) -> (u32, u32) {
    unsafe {
        let mut n = 0;
        set_last_error(0);
        let ok = ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, null_mut());
        (if ok != 0 { 0 } else { last_error() }, n)
    }
}

unsafe fn write(h: Handle, bytes: &[u8]) -> (u32, u32) {
    unsafe {
        let mut n = 0;
        set_last_error(0);
        let ok = WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut n, null_mut());
        (if ok != 0 { 0 } else { last_error() }, n)
    }
}

fn both(r: (u32, u32)) -> u64 {
    (r.0 as u64) << 32 | r.1 as u64
}

unsafe fn error_of(ok: i32) -> u32 {
    if ok != 0 { 0 } else { last_error() }
}

unsafe fn anonymous() {
    section(b"an anonymous pipe");
    unsafe {
        let (mut r, mut w) = (null_mut(), null_mut());
        check(CreatePipe(&mut r, &mut w, null_mut(), 0) != 0, b"CreatePipe");
        check_val(GetFileType(r) == 3 && GetFileType(w) == 3, b"GetFileType is a pipe's", GetFileType(r) as u64);
        let mut info = [0xAAu8; 16];
        let ok = GetFileInformationByHandleEx(r, 2, info.as_mut_ptr(), 16);
        check_val(ok != 0 && info[..5] == [0, 0, 0, 0, 0xAA], b"and it has no name: FILE_NAME_INFO of no length", info[0] as u64);
        let (mut got, mut there) = (9, 9);
        let mut buf = [0u8; 16];
        let ok = PeekNamedPipe(r, null_mut(), 0, null_mut(), &mut there, null_mut());
        check_val(ok != 0 && there == 0, b"PeekNamedPipe of an empty one: nothing there", there as u64);
        let wrote = write(w, b"hello");
        check_val(wrote == (0, 5), b"a write", both(wrote));
        let ok = PeekNamedPipe(r, buf.as_mut_ptr(), 3, &mut got, &mut there, null_mut());
        check_val(ok != 0 && got == 3 && there == 5 && &buf[..3] == b"hel", b"PeekNamedPipe takes nothing out", (got as u64) << 32 | there as u64);
        let a = read(r, &mut buf[..3]);
        let b = read(r, &mut buf[3..]);
        check_val(a == (0, 3) && b == (0, 2) && &buf[..5] == b"hello", b"two reads take it in order", both(b));
        set_last_error(0);
        let e = error_of(ReadFile(w, buf.as_mut_ptr(), 1, &mut got, null_mut()));
        check_val(e == 5, b"the writing end is not read: ERROR_ACCESS_DENIED", e as u64);
        let e = write(r, b"x");
        check_val(e.0 == 5, b"nor the reading end written", e.0 as u64);
        let (mut flags, mut most) = (9, 9);
        let ok = GetNamedPipeInfo(r, &mut flags, null_mut(), null_mut(), &mut most);
        check_val(ok != 0 && flags == 1 && most == 1, b"GetNamedPipeInfo: the reading end is the server's", (flags as u64) << 32 | most as u64);

        let mut again = null_mut();
        let me = GetCurrentProcess();
        check(DuplicateHandle(me, w, me, &mut again, 0, 0, 2) != 0 && CloseHandle(w) != 0, b"the writing end duplicated, and the first closed");
        write(again, b"yz");
        CloseHandle(again);
        let ok = PeekNamedPipe(r, null_mut(), 0, null_mut(), &mut there, null_mut());
        check_val(ok != 0 && there == 2, b"with the writer gone, what it wrote is still there", there as u64);
        let a = read(r, &mut buf);
        check_val(a == (0, 2), b"and is read", both(a));
        let a = read(r, &mut buf);
        check_val(a == (109, 0), b"and then: ERROR_BROKEN_PIPE", both(a));
        let e = error_of(PeekNamedPipe(r, null_mut(), 0, null_mut(), &mut there, null_mut()));
        check_val(e == 109, b"from PeekNamedPipe too", e as u64);
        CloseHandle(r);

        CreatePipe(&mut r, &mut w, null_mut(), 0);
        CloseHandle(r);
        let e = write(w, b"x");
        check_val(e == (232, 0), b"a write nobody can read: ERROR_NO_DATA", both(e));
        CloseHandle(w);
        let e = write(w, b"x");
        check_val(e.0 == 6, b"a closed end: ERROR_INVALID_HANDLE", e.0 as u64);
    }
}

unsafe fn names() {
    section(b"named pipes: making and finding them");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.names");
    unsafe {
        set_last_error(0);
        let h = server(w!("muninn.names"), DUPLEX, 0, 1);
        check_val(h == BAD && last_error() == 123, b"a name that is not a pipe's: ERROR_INVALID_NAME", last_error() as u64);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 2, b"opening one that is not there: ERROR_FILE_NOT_FOUND", last_error() as u64);
        let e = error_of(WaitNamedPipeW(NAME.as_ptr(), 20));
        check_val(e == 2, b"nor waited for", e as u64);

        let a = server(NAME, DUPLEX | FIRST_INSTANCE, 0, 2);
        check_val(a != BAD && GetFileType(a) == 3, b"CreateNamedPipeW", last_error() as u64);
        set_last_error(0);
        let h = server(NAME, DUPLEX | FIRST_INSTANCE, 0, 2);
        check_val(h == BAD && last_error() == 5, b"the first instance again: ERROR_ACCESS_DENIED", last_error() as u64);
        set_last_error(0);
        let h = server(NAME, INBOUND, 0, 2);
        check_val(h == BAD && last_error() == 5, b"an instance the other way round: ERROR_ACCESS_DENIED", last_error() as u64);
        let b = CreateNamedPipeA(c"\\\\.\\PIPE\\Muninn.NAMES".as_ptr() as *const u8, DUPLEX, 0, 2, 4096, 4096, 0, null_mut());
        check_val(b != BAD, b"a second, its name in other letters", last_error() as u64);
        // FILE_NAME_INFO: Chromium's crash handler is handed a pipe and asks
        // its name, to make more of it.
        let named = |h: Handle, room: u32| {
            let mut info = [0xAAu8; 64];
            set_last_error(0);
            let ok = GetFileInformationByHandleEx(h, 2, info.as_mut_ptr(), room);
            (ok != 0, last_error(), info)
        };
        let want = w!("\\muninn.names");
        let want = core::slice::from_raw_parts(want.as_ptr() as *const u8, 26);
        let (ok, _, info) = named(a, 64);
        check_val(ok && info[..4] == [26, 0, 0, 0] && info[4..30] == *want && info[30] == 0xAA,
                  b"a pipe's name by its handle: what follows \\\\.\\pipe, and nothing to end it", info[0] as u64);
        let (ok, _, info) = named(b, 64);
        check_val(ok && info[4..30] == *want, b"  the first one's spelling for the second too", info[5] as u64);
        let (ok, e, info) = named(a, 10);
        check_val(!ok && e == 234 && info[..4] == [26, 0, 0, 0] && info[4..10] == want[..6] && info[10] == 0xAA,
                  b"  too little room: ERROR_MORE_DATA, the length and what fits", e as u64);
        let (ok, e, info) = named(a, 7);
        check_val(!ok && e == 24 && info[0] == 0xAA, b"  no room for one letter: ERROR_BAD_LENGTH, nothing written", e as u64);
        set_last_error(0);
        let h = server(NAME, DUPLEX, 0, 2);
        check_val(h == BAD && last_error() == 231, b"one more than there may be: ERROR_PIPE_BUSY", last_error() as u64);
        check(WaitNamedPipeW(NAME.as_ptr(), 20) != 0, b"WaitNamedPipeW finds one free");

        let c = client(NAME, 0);
        let d = CreateFileA(c"\\\\.\\pipe\\muninn.names".as_ptr() as *const u8, READ, 0, null_mut(), OPEN_EXISTING, 0, null_mut());
        check_val(c != BAD && d != BAD, b"two clients, before either server waits for one", last_error() as u64);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 231, b"a third: ERROR_PIPE_BUSY", last_error() as u64);
        let from = GetTickCount64();
        let e = error_of(WaitNamedPipeW(NAME.as_ptr(), 60));
        let took = GetTickCount64() - from;
        check_val(e == 121 && took >= 45, b"and waiting for one runs out: ERROR_SEM_TIMEOUT", (e as u64) << 32 | took);

        let (mut flags, mut out, mut inn, mut most) = (9, 9, 9, 9);
        let ok = GetNamedPipeInfo(a, &mut flags, &mut out, &mut inn, &mut most);
        check_val(ok != 0 && flags == 1 && out == 4096 && inn == 4096 && most == 2, b"GetNamedPipeInfo of a server's end", (flags as u64) << 32 | most as u64);
        GetNamedPipeInfo(c, &mut flags, null_mut(), null_mut(), null_mut());
        check_val(flags == 0, b"and of a client's", flags as u64);
        let (mut one, mut two, mut three) = (0, 0, 0);
        GetNamedPipeClientProcessId(a, &mut one);
        GetNamedPipeServerProcessId(c, &mut two);
        GetNamedPipeServerProcessId(a, &mut three);
        let me = GetCurrentProcessId();
        check_val(one == me && two == me && three == me, b"both sides are this process", (one as u64) << 32 | two as u64);
        let (mut mode, mut instances) = (9, 9);
        let ok = GetNamedPipeHandleStateW(a, &mut mode, &mut instances, null_mut(), null_mut(), null_mut(), 0);
        check_val(ok != 0 && mode == 0 && instances == 2, b"GetNamedPipeHandleStateW: two instances", (mode as u64) << 32 | instances as u64);

        // The server's side of one closed, with its client still there.
        write(a, b"left");
        CloseHandle(a);
        let mut buf = [0u8; 8];
        let r = read(c, &mut buf);
        check_val(r == (0, 4), b"what a server wrote outlives it", both(r));
        let r = read(c, &mut buf);
        check_val(r == (109, 0), b"and then: ERROR_BROKEN_PIPE", both(r));
        let r = write(c, b"x");
        check_val(r == (232, 0), b"and writing: ERROR_NO_DATA", both(r));
        set_last_error(0);
        let a = server(NAME, DUPLEX, 0, 2);
        check_val(a != BAD && last_error() == 183, b"it is no instance now, though its client is still there: ERROR_ALREADY_EXISTS, and made", last_error() as u64);
        CloseHandle(a);
        CloseHandle(c);
        CloseHandle(b);
        CloseHandle(d);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 2, b"with every end closed the name is gone", last_error() as u64);

        // One direction only.
        let a = server(NAME, OUTBOUND, 0, 1);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 5, b"one that only sends, opened for writing: ERROR_ACCESS_DENIED", last_error() as u64);
        let c = CreateFileW(NAME.as_ptr(), READ, 0, null_mut(), OPEN_EXISTING, 0, null_mut());
        write(a, b"out");
        let r = read(c, &mut buf);
        check_val(c != BAD && r == (0, 3), b"and for reading", both(r));
        CloseHandle(a);
        CloseHandle(c);
    }
}

unsafe fn connecting() {
    section(b"named pipes: a client arriving");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.connect");
    unsafe {
        let event = CreateEventW(null_mut(), 1, 0, null());
        let s = server(NAME, DUPLEX | FILE_FLAG_OVERLAPPED, 0, 1);
        let mut ov = Overlapped::new(event);
        set_last_error(0);
        let e = error_of(ConnectNamedPipe(s, &mut ov));
        check_val(e == 997 && ov.status == 0x103, b"ConnectNamedPipe with nobody there: ERROR_IO_PENDING", (e as u64) << 32 | ov.status as u64);
        check(WaitForSingleObject(event, 10) == 258, b"and its event waits");
        let mut n = 9;
        let e = error_of(GetOverlappedResult(s, &mut ov, &mut n, 0));
        check_val(e == 996, b"GetOverlappedResult: ERROR_IO_INCOMPLETE", e as u64);
        let c = client(NAME, 0);
        check(c != BAD && WaitForSingleObject(event, 1000) == 0, b"a client sets it");
        let ok = GetOverlappedResult(s, &mut ov, &mut n, 0);
        check_val(ok != 0 && n == 0 && ov.status == 0, b"and it is done", n as u64);
        set_last_error(0);
        let e = error_of(ConnectNamedPipe(s, &mut ov));
        check_val(e == 535, b"with one there already: ERROR_PIPE_CONNECTED", e as u64);
        CloseHandle(c);
        let e = error_of(ConnectNamedPipe(s, &mut ov));
        check_val(e == 232, b"with one that has gone: ERROR_NO_DATA", e as u64);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 231, b"which another cannot take the place of yet", last_error() as u64);
        check(DisconnectNamedPipe(s) != 0, b"DisconnectNamedPipe");
        let e = error_of(DisconnectNamedPipe(s));
        check_val(e == 233, b"twice: ERROR_PIPE_NOT_CONNECTED", e as u64);
        set_last_error(0);
        let h = client(NAME, 0);
        check_val(h == BAD && last_error() == 231, b"nor then: only when the server waits again", last_error() as u64);
        let e = error_of(ConnectNamedPipe(s, &mut ov));
        let c = client(NAME, 0);
        check_val(e == 997 && c != BAD && WaitForSingleObject(event, 1000) == 0, b"and it can", e as u64);

        let mut buf = [0u8; 8];
        write(c, b"never read");
        let mut r = Overlapped::new(null_mut());
        DisconnectNamedPipe(s);
        let e = write(c, b"x");
        check_val(e == (233, 0), b"a client whose server let go: ERROR_PIPE_NOT_CONNECTED", both(e));
        let e = read(c, &mut buf);
        check_val(e == (233, 0), b"reading too", both(e));
        let e = error_of(ReadFile(s, buf.as_mut_ptr(), 8, null_mut(), &mut r));
        check_val(e == 233, b"and the server", e as u64);
        CloseHandle(c);
        ConnectNamedPipe(s, &mut ov);
        let e = error_of(ReadFile(s, buf.as_mut_ptr(), 8, null_mut(), &mut r));
        check_val(e == 536, b"a server with no client yet: ERROR_PIPE_LISTENING", e as u64);
        let mut there = 0;
        let e = error_of(PeekNamedPipe(s, null_mut(), 0, null_mut(), &mut there, null_mut()));
        check_val(e == 230, b"PeekNamedPipe of it: ERROR_BAD_PIPE", e as u64);
        CancelIo(s);
        let ok = GetOverlappedResult(s, &mut ov, &mut n, 1);
        check_val(ok == 0 && last_error() == 995, b"CancelIo ends the wait: ERROR_OPERATION_ABORTED", last_error() as u64);
        CloseHandle(s);

        let s = server(NAME, DUPLEX, NOWAIT, 1);
        let e = error_of(ConnectNamedPipe(s, null_mut()));
        check_val(e == 536, b"a server that does not wait: ERROR_PIPE_LISTENING", e as u64);
        let c = client(NAME, 0);
        let e = error_of(ConnectNamedPipe(s, null_mut()));
        check_val(e == 535, b"and then ERROR_PIPE_CONNECTED", e as u64);
        let e = read(s, &mut buf);
        check_val(e == (232, 0), b"nothing to read: ERROR_NO_DATA", both(e));
        let much = &raw const MUCH as *const u8;
        let e = write(s, core::slice::from_raw_parts(much, 5000));
        check_val(e == (0, 0), b"more than fits is not written, and that is no error", both(e));
        let e = write(s, core::slice::from_raw_parts(much, 4096));
        check_val(e == (0, 4096), b"as much as fits is", both(e));
        CloseHandle(c);
        CloseHandle(s);
        CloseHandle(event);
    }
}

unsafe fn overlapped() {
    section(b"named pipes: reads and writes left to finish");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.overlap");
    unsafe {
        let event = CreateEventW(null_mut(), 1, 0, null());
        let s = server(NAME, DUPLEX | FILE_FLAG_OVERLAPPED, 0, 1);
        let c = client(NAME, FILE_FLAG_OVERLAPPED);
        let mut buf = [0u8; 16];
        let mut n = 9;
        let mut ov = Overlapped::new(event);
        set_last_error(0);
        let ok = ReadFile(s, buf.as_mut_ptr(), 16, &mut n, &mut ov);
        check_val(ok == 0 && last_error() == 997 && ov.status == 0x103, b"a read of nothing: ERROR_IO_PENDING", last_error() as u64);
        check_val(n == 0, b"and none read yet", n as u64);
        let mut wv = Overlapped::new(null_mut());
        let ok = WriteFile(c, b"early".as_ptr(), 5, &mut n, &mut wv);
        check_val(ok != 0 && n == 5 && wv.status == 0 && wv.count == 5, b"a write that fits is done at once", n as u64);
        check(WaitForSingleObject(event, 1000) == 0, b"and finishes the read");
        let ok = GetOverlappedResult(s, &mut ov, &mut n, 0);
        check_val(ok != 0 && n == 5 && &buf[..5] == b"early", b"with its bytes", n as u64);
        WriteFile(c, b"ahead".as_ptr(), 5, &mut n, &mut wv);
        let ok = ReadFile(s, buf.as_mut_ptr(), 16, &mut n, &mut ov);
        check_val(ok != 0 && n == 5 && WaitForSingleObject(event, 0) == 0, b"a read of what is there is done at once", n as u64);

        // Three waiting reads are answered in the order they were asked.
        let mut each = [Overlapped::new(null_mut()), Overlapped::new(null_mut()), Overlapped::new(null_mut())];
        let mut into = [[0u8; 2]; 3];
        for i in 0..3 {
            ReadFile(s, into[i].as_mut_ptr(), 2, null_mut(), &mut each[i]);
        }
        WriteFile(c, b"aabb".as_ptr(), 4, &mut n, &mut wv);
        Sleep(20);
        let done = [each[0].status, each[1].status, each[2].status];
        check_val(done == [0, 0, 0x103] && &into[0] == b"aa" && &into[1] == b"bb", b"reads finish in the order they were asked", done[2] as u64);
        set_last_error(0);
        let ok = CancelIoEx(s, &mut each[2]);
        check(ok != 0, b"CancelIoEx of the one left");
        let ok = GetOverlappedResult(s, &mut each[2], &mut n, 1);
        check_val(ok == 0 && last_error() == 995 && each[2].status == 0xC000_0120, b"ERROR_OPERATION_ABORTED", last_error() as u64);
        let e = error_of(CancelIoEx(s, &mut each[2]));
        check_val(e == 1168, b"and again: ERROR_NOT_FOUND", e as u64);
        check(CancelIo(s) != 0, b"CancelIo with nothing going is not an error");

        // Waited for, with the answer coming from another thread.
        AFTER.store(c as usize, Ordering::SeqCst);
        let mut late = Overlapped::new(null_mut());
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut late);
        let t = CreateThread(null_mut(), 0, writes_after as *const () as usize, null_mut(), 0, null_mut());
        let from = GetTickCount64();
        let ok = GetOverlappedResult(s, &mut late, &mut n, 1);
        let took = GetTickCount64() - from;
        check_val(ok != 0 && n == 4 && took >= 25, b"GetOverlappedResult waits when told to", took);
        WaitForSingleObject(t, 1000);
        CloseHandle(t);

        // And by a routine.
        ROUTINE.store(0, Ordering::SeqCst);
        let mut rv = Overlapped::new(null_mut());
        let ok = ReadFileEx(s, buf.as_mut_ptr(), 16, &mut rv, routine as *const () as usize);
        check_val(ok != 0 && SleepEx(10, 1) == 0, b"ReadFileEx of nothing waits", last_error() as u64);
        WriteFile(c, b"routine".as_ptr(), 7, &mut n, &mut wv);
        let woke = SleepEx(1000, 1);
        check_val(woke == 0xC0 && ROUTINE.load(Ordering::SeqCst) == 7, b"and its routine runs when it is done", ROUTINE.load(Ordering::SeqCst) as u64);

        // A read of no bytes waits for there to be some.
        let mut zero = Overlapped::new(null_mut());
        let e = error_of(ReadFile(s, buf.as_mut_ptr(), 0, null_mut(), &mut zero));
        check_val(e == 997, b"a read of no bytes waits too", e as u64);
        WriteFile(c, b"z".as_ptr(), 1, &mut n, &mut wv);
        Sleep(20);
        let mut there = 0;
        PeekNamedPipe(s, null_mut(), 0, null_mut(), &mut there, null_mut());
        check_val(zero.status == 0 && there == 1, b"and takes none of them", (zero.status as u64) << 32 | there as u64);
        CloseHandle(s);
        CloseHandle(c);
        CloseHandle(event);
    }
}

static AFTER: AtomicUsize = AtomicUsize::new(0);
static ROUTINE: AtomicU32 = AtomicU32::new(0);

extern "system" fn writes_after(_: *mut c_void) -> u32 {
    unsafe {
        Sleep(40);
        let mut n = 0;
        let mut ov = Overlapped::new(null_mut());
        WriteFile(AFTER.load(Ordering::SeqCst) as Handle, b"late".as_ptr(), 4, &mut n, &mut ov);
        // The OVERLAPPED is this thread's until the write is done.
        GetOverlappedResult(AFTER.load(Ordering::SeqCst) as Handle, &mut ov, &mut n, 1);
    }
    0
}

extern "system" fn routine(error: u32, bytes: u32, _: *mut Overlapped) {
    ROUTINE.store(error << 16 | bytes, Ordering::SeqCst);
}

unsafe fn ports() {
    section(b"named pipes: finished through a completion port");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.port");
    unsafe {
        let s = server(NAME, DUPLEX | FILE_FLAG_OVERLAPPED, 0, 1);
        let port = CreateIoCompletionPort(s, null_mut(), 77, 1);
        check(!port.is_null(), b"a pipe on a port");
        let (mut n, mut key, mut which) = (9, 0, null_mut());
        let mut take = |ms: u32| -> (i32, u32, usize, *mut Overlapped, u32) {
            (n, key, which) = (9, 0, null_mut());
            set_last_error(0);
            let ok = GetQueuedCompletionStatus(port, &mut n, &mut key, &mut which, ms);
            (ok, n, key, which, last_error())
        };
        let mut cv = Overlapped::new(null_mut());
        ConnectNamedPipe(s, &mut cv);
        let c = client(NAME, FILE_FLAG_OVERLAPPED);
        let got = take(1000);
        check_val(got.0 != 0 && got.1 == 0 && got.2 == 77 && got.3 == &mut cv as *mut _, b"a client's arrival is a packet", got.1 as u64);

        let mut buf = [0u8; 16];
        let mut ov = Overlapped::new(null_mut());
        let mut wv = Overlapped::new(null_mut());
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        let got = take(10);
        check_val(got.0 == 0 && got.4 == 258, b"a waiting read is not one yet", got.4 as u64);
        let mut m = 0;
        WriteFile(c, b"packet".as_ptr(), 6, &mut m, &mut wv);
        let got = take(1000);
        check_val(got.0 != 0 && got.1 == 6 && got.3 == &mut ov as *mut _ && &buf[..6] == b"packet", b"and then is", got.1 as u64);
        WriteFile(c, b"now".as_ptr(), 3, &mut m, &mut wv);
        let ok = ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        let got = take(1000);
        check_val(ok != 0 && got.0 != 0 && got.1 == 3, b"a read done at once is one too", got.1 as u64);
        check(SetFileCompletionNotificationModes(s, 1) != 0, b"told to skip those");
        WriteFile(c, b"now".as_ptr(), 3, &mut m, &mut wv);
        let ok = ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        let got = take(20);
        check_val(ok != 0 && got.0 == 0 && got.4 == 258, b"it is not", got.4 as u64);
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        WriteFile(c, b"later".as_ptr(), 5, &mut m, &mut wv);
        let got = take(1000);
        check_val(got.0 != 0 && got.1 == 5, b"but one that waited still is", got.1 as u64);

        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        CancelIoEx(s, null_mut());
        let got = take(1000);
        check_val(got.0 == 0 && got.4 == 995 && got.3 == &mut ov as *mut _, b"a cancelled read is a packet that failed", got.4 as u64);
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        CloseHandle(c);
        let got = take(1000);
        check_val(got.0 == 0 && got.4 == 109 && got.3 == &mut ov as *mut _, b"and one whose client went: ERROR_BROKEN_PIPE", got.4 as u64);
        DisconnectNamedPipe(s);
        ConnectNamedPipe(s, &mut cv);
        let c = client(NAME, FILE_FLAG_OVERLAPPED);
        take(1000);
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        DisconnectNamedPipe(s);
        let got = take(1000);
        check_val(got.0 == 0 && got.4 == 233, b"one whose server let go: ERROR_PIPE_NOT_CONNECTED", got.4 as u64);
        CloseHandle(c);
        ConnectNamedPipe(s, &mut cv);
        let c = client(NAME, FILE_FLAG_OVERLAPPED);
        take(1000);
        ReadFile(s, buf.as_mut_ptr(), 16, null_mut(), &mut ov);
        CloseHandle(s);
        let got = take(1000);
        check_val(got.0 == 0 && got.3 == &mut ov as *mut _ && got.4 == 109, b"and one whose own handle was closed", (got.4 as u64) << 32 | ov.status as u64);
        CloseHandle(c);
        CloseHandle(port);
    }
}

unsafe fn ends() {
    section(b"named pipes: a wait to connect, and a closed handle");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.ends");
    unsafe {
        let s = server(NAME, DUPLEX | FILE_FLAG_OVERLAPPED, 0, 1);
        let port = CreateIoCompletionPort(s, null_mut(), 5, 1);
        let mut cv = Overlapped::new(null_mut());
        ConnectNamedPipe(s, &mut cv);
        CloseHandle(s);
        let (mut n, mut key, mut which) = (9, 0, null_mut());
        set_last_error(0);
        let ok = GetQueuedCompletionStatus(port, &mut n, &mut key, &mut which, 1000);
        check_val(ok == 0 && which == &mut cv as *mut _ && last_error() == 109, b"a server closed while it waits for a client", (last_error() as u64) << 32 | cv.status as u64);
        CloseHandle(port);

        // The client's writes outlive it, for a server.
        let s = server(NAME, DUPLEX, 0, 1);
        let c = client(NAME, 0);
        write(c, b"bye");
        CloseHandle(c);
        let mut buf = [0u8; 8];
        let r = read(s, &mut buf);
        check_val(r == (0, 3), b"what a client wrote outlives it", both(r));
        let r = read(s, &mut buf);
        check_val(r == (109, 0), b"and then: ERROR_BROKEN_PIPE", both(r));
        CloseHandle(s);
    }
}

unsafe fn messages() {
    section(b"named pipes: in messages");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.messages");
    unsafe {
        let s = server(NAME, DUPLEX, TYPE_MESSAGE | READ_MESSAGE, 1);
        let c = client(NAME, 0);
        write(c, b"first");
        write(c, b"second one");
        let mut buf = [0u8; 32];
        let (mut got, mut there, mut left) = (0, 0, 0);
        PeekNamedPipe(s, buf.as_mut_ptr(), 3, &mut got, &mut there, &mut left);
        check_val(got == 3 && there == 15 && left == 2, b"PeekNamedPipe: some of the first message, and what is left of it", (there as u64) << 32 | left as u64);
        let r = read(s, &mut buf);
        check_val(r == (0, 5) && &buf[..5] == b"first", b"a read is one message", both(r));
        let r = read(s, &mut buf[..6]);
        check_val(r == (234, 6) && &buf[..6] == b"second", b"or part of one: ERROR_MORE_DATA", both(r));
        let r = read(s, &mut buf);
        check_val(r == (0, 4) && &buf[..4] == b" one", b"and then the rest", both(r));
        let r = write(c, b"");
        check_val(r == (0, 0), b"a message of nothing", both(r));
        let r = read(s, &mut buf);
        check_val(r == (0, 0), b"is read as one", both(r));
        write(s, b"ab");
        write(s, b"cd");
        let r = read(c, &mut buf);
        check_val(r == (0, 4), b"a client reads bytes until it says otherwise", both(r));
        let mode = READ_MESSAGE;
        check(SetNamedPipeHandleState(c, &mode, null(), null()) != 0, b"SetNamedPipeHandleState");
        write(s, b"ab");
        write(s, b"cd");
        let r = read(c, &mut buf);
        check_val(r == (0, 2), b"and then messages", both(r));
        read(c, &mut buf);
        let t = CreateThread(null_mut(), 0, answers as *const () as usize, s, 0, null_mut());
        let ok = TransactNamedPipe(c, b"ask".as_ptr(), 3, buf.as_mut_ptr(), 32, &mut got, null_mut());
        check_val(ok != 0 && got == 6 && &buf[..6] == b"answer", b"TransactNamedPipe: one out and one back", got as u64);
        WaitForSingleObject(t, 1000);
        CloseHandle(t);
        // Chromium's crash handler answers and lets its client go at once.
        let t = CreateThread(null_mut(), 0, answers_and_lets_go as *const () as usize, s, 0, null_mut());
        let ok = TransactNamedPipe(c, b"ask".as_ptr(), 3, buf.as_mut_ptr(), 32, &mut got, null_mut());
        check_val(ok != 0 && got == 6 && &buf[..6] == b"answer",
                  b"  the answer of a server that disconnects straight after it still arrives", last_error() as u64);
        WaitForSingleObject(t, 1000);
        CloseHandle(t);
        let r = read(c, &mut buf);
        check_val(r == (233, 0), b"  and after it: ERROR_PIPE_NOT_CONNECTED", both(r));
        CloseHandle(c);
        CloseHandle(s);

        let s = server(NAME, DUPLEX, 0, 1);
        let c = client(NAME, 0);
        let e = error_of(SetNamedPipeHandleState(c, &mode, null(), null()));
        check_val(e == 87, b"one of bytes has no messages to read: ERROR_INVALID_PARAMETER", e as u64);
        CloseHandle(c);
        CloseHandle(s);
        set_last_error(0);
        let h = server(NAME, DUPLEX, READ_MESSAGE, 1);
        check_val(h == BAD && last_error() == 87, b"nor made to", last_error() as u64);
    }
}

extern "system" fn answers(s: Handle) -> u32 {
    unsafe {
        let mut buf = [0u8; 8];
        read(s, &mut buf);
        write(s, b"answer");
    }
    0
}

extern "system" fn answers_and_lets_go(s: Handle) -> u32 {
    unsafe {
        let mut buf = [0u8; 8];
        read(s, &mut buf);
        write(s, b"answer");
        DisconnectNamedPipe(s);
    }
    0
}

static mut MUCH: [u8; 200_000] = [0; 200_000];
static mut INTO: [u8; 200_000] = [0; 200_000];

unsafe fn large() {
    section(b"named pipes: more than one holds");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.large");
    unsafe {
        let much = &raw mut MUCH as *mut u8;
        let into = &raw mut INTO as *mut u8;
        for i in 0..200_000 {
            much.add(i).write((i * 7 + (i >> 8)) as u8);
        }
        let s = server(NAME, DUPLEX | FILE_FLAG_OVERLAPPED, 0, 1);
        let c = client(NAME, 0);
        let mut ov = Overlapped::new(null_mut());
        let mut n = 0;
        set_last_error(0);
        let ok = WriteFile(s, much, 200_000, &mut n, &mut ov);
        check_val(ok == 0 && last_error() == 997, b"a write that does not fit waits", last_error() as u64);
        let mut at = 0;
        while at < 200_000 {
            let mut got = 0;
            if ReadFile(c, into.add(at), 200_000 - at as u32, &mut got, null_mut()) == 0 {
                break;
            }
            at += got as usize;
        }
        check_val(at == 200_000 && (0..200_000).all(|i| *much.add(i) == *into.add(i)), b"and is all read, in order", at as u64);
        let ok = GetOverlappedResult(s, &mut ov, &mut n, 1);
        check_val(ok != 0 && n == 200_000, b"and then is done", n as u64);
        CloseHandle(c);
        CloseHandle(s);
    }
}

unsafe fn waiting() {
    section(b"named pipes: waiting for a free one");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.waiting");
    unsafe {
        let s = server(NAME, DUPLEX, 0, 1);
        let c = client(NAME, 0);
        let t = CreateThread(null_mut(), 0, frees as *const () as usize, s, 0, null_mut());
        CloseHandle(c);
        let from = GetTickCount64();
        let ok = WaitNamedPipeW(NAME.as_ptr(), 2000);
        let took = GetTickCount64() - from;
        check_val(ok != 0 && took >= 25 && took < 1500, b"WaitNamedPipeW ends when the server waits for a client", took);
        let c = client(NAME, 0);
        check_val(c != BAD && WaitForSingleObject(t, 1000) == 0, b"which is then there", last_error() as u64);
        CloseHandle(t);
        CloseHandle(c);
        CloseHandle(s);
    }
}

extern "system" fn frees(s: Handle) -> u32 {
    unsafe {
        Sleep(40);
        DisconnectNamedPipe(s);
        ConnectNamedPipe(s, null_mut());
    }
    0
}

unsafe fn blocking() {
    section(b"named pipes: calls that wait");
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.blocking");
    unsafe {
        let s = server(NAME, DUPLEX, 0, 1);
        let t = CreateThread(null_mut(), 0, calls as *const () as usize, null_mut(), 0, null_mut());
        let from = GetTickCount64();
        let e = error_of(ConnectNamedPipe(s, null_mut()));
        let took = GetTickCount64() - from;
        check_val(e == 0 && took >= 25 || e == 535, b"ConnectNamedPipe waits for its client", (e as u64) << 32 | took);
        let mut buf = [0u8; 8];
        let r = read(s, &mut buf);
        let took = GetTickCount64() - from;
        check_val(r == (0, 4) && took >= 60, b"a read waits for its bytes", took);
        write(s, b"taken");
        check(FlushFileBuffers(s) != 0, b"FlushFileBuffers");
        let took = GetTickCount64() - from;
        check_val(took >= 100, b"which waits until the client has read them", took);
        WaitForSingleObject(t, 1000);
        CloseHandle(t);
        CloseHandle(s);
    }
}

extern "system" fn calls(_: *mut c_void) -> u32 {
    const NAME: &[u16] = w!("\\\\.\\pipe\\muninn.blocking");
    unsafe {
        Sleep(40);
        let c = client(NAME, 0);
        Sleep(40);
        write(c, b"four");
        Sleep(40);
        let mut buf = [0u8; 8];
        read(c, &mut buf);
        CloseHandle(c);
    }
    0
}
