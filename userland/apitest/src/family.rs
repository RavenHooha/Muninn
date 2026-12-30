//! Programs that start programs and share handles with them: which a child
//! is given, by the flag on the handle or by a list, and what its standard
//! handles are. The child is this program again, and the two leave each
//! other words in a section they both know by name.
//!
//! Every expectation holds on Windows, where this was run to check it.

use crate::{check, check_val, last_error, section, set_last_error, w};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

pub type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCommandLineW() -> *const u16;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetStdHandle(which: u32) -> Handle;
    fn SetStdHandle(which: u32, h: Handle) -> i32;
    fn GetFileType(h: Handle) -> u32;
    fn GetHandleInformation(h: Handle, flags: *mut u32) -> i32;
    fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
    fn CreateFileMappingW(file: Handle, security: *const Security, protect: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *const Security, size: u32) -> i32;
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, most: u32, out: u32, inn: u32, ms: u32,
                        security: *const Security) -> Handle;
    fn GetFileInformationByHandleEx(h: Handle, class: u32, info: *mut u8, room: u32) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const Security, how: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(h: Handle, into: *mut u8, n: u32, got: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(h: Handle, from: *const u8, n: u32, put: *mut u32, overlapped: *mut c_void) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(security: *const Security, manual: i32, set: i32, name: *const u16) -> Handle;
    fn CreateProcessW(
        application: *const u16, line: *mut u16, process: *const Security, thread: *const Security, inherit: i32,
        flags: u32, environment: *const c_void, directory: *const u16, startup: *const Startup, info: *mut Made,
    ) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn ResumeThread(h: Handle) -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn InitializeProcThreadAttributeList(list: *mut u64, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut u64, flags: u32, attribute: usize, value: *const c_void, size: usize, before: *mut c_void, returned: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: *mut u64);
}

#[repr(C)]
pub struct Security {
    size: u32,
    descriptor: *const c_void,
    inherit: i32,
}
unsafe impl Sync for Security {}

/// For a handle a child is to have.
pub static GOES: Security = Security { size: 24, descriptor: null(), inherit: 1 };

/// STARTUPINFOEX.
#[repr(C)]
struct Startup {
    size: u32,
    texts: [usize; 3],
    numbers: [u32; 7],
    flags: u32,
    show: u32,
    runtime: usize,
    standard: [Handle; 3],
    list: *mut u64,
}

#[repr(C)]
pub struct Made {
    pub process: Handle,
    pub thread: Handle,
    pub process_id: u32,
    pub thread_id: u32,
}

const PARENT_PROCESS: usize = 0x2_0000;
const HANDLE_LIST: usize = 0x2_0002;
const JOB_LIST: usize = 0x2_000D;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 8;
const EXTENDED: u32 = 0x8_0000;
const INPUT: u32 = 0xFFFF_FFF6;
const OUTPUT: u32 = 0xFFFF_FFF5;
const CHAR: u64 = 2;
const PIPE: u64 = 3;

// ---- the words ----------------------------------------------------------------

const ASKED: usize = 0;
/// A handle for the child to write a byte to.
const WRITE: usize = 8;
/// A named pipe's server end to make another instance of, and how that went.
const SERVES: usize = 9;
const SERVED: usize = 10;
const ANSWERED: usize = 16;
/// Its standard handles' numbers, then their types.
const STANDARD: usize = 32;
const TYPES: usize = 35;
const WORDS: usize = 64;

/// Page of words both programs can see.
pub struct Words(*mut u64, Handle);

impl Words {
    /// Makes it, or in the child finds it.
    pub fn new(name: &[u16], child: bool) -> Option<Words> {
        let at = unsafe {
            let h = if child {
                OpenFileMappingW(6, 0, name.as_ptr())
            } else {
                CreateFileMappingW(-1isize as Handle, null(), 4, 0, 4096, name.as_ptr())
            };
            (MapViewOfFile(h, 6, 0, 0, 0), h)
        };
        // The name is there for as long as a handle is.
        (!at.0.is_null()).then_some(Words(at.0 as *mut u64, at.1))
    }
    pub fn done(self) {
        unsafe {
            UnmapViewOfFile(self.0 as *const c_void);
            CloseHandle(self.1);
        }
    }
    pub fn get(&self, i: usize) -> u64 {
        unsafe { self.0.add(i).read_volatile() }
    }
    pub fn set(&self, i: usize, v: u64) {
        unsafe { self.0.add(i).write_volatile(v) };
    }
    pub fn clear(&self) {
        (0..WORDS).for_each(|i| self.set(i, 0));
    }
}

/// What a handle is found to be: 0x100 and its flags, or the error.
fn flags(h: u64) -> u64 {
    let mut flags = 0u32;
    set_last_error(777);
    if unsafe { GetHandleInformation(h as usize as Handle, &mut flags) } != 0 { 0x100 | flags as u64 } else { last_error() as u64 }
}

/// Whether this program was started as that.
pub fn is(word: &[u8]) -> bool {
    let line = unsafe { GetCommandLineW() };
    let mut n = 0;
    while unsafe { line.add(n).read_volatile() } != 0 {
        n += 1;
    }
    (0..n).any(|i| word.iter().enumerate().all(|(k, &b)| unsafe { line.add(i + k).read() } == b as u16))
}

/// What Chromium's crash handler does with the pipe it is handed: asks its
/// name and makes one more of it. 1, or the error.
unsafe fn another_instance(server: Handle) -> u64 {
    unsafe {
        let mut info = [0u16; 66];
        set_last_error(0);
        if GetFileInformationByHandleEx(server, 2, info.as_mut_ptr() as *mut u8, 128) == 0 {
            return 0x1000 | last_error() as u64;
        }
        let mut name = [0u16; 80];
        let start = w!("\\\\.\\pipe");
        name[..8].copy_from_slice(&start[..8]);
        let units = (info[0] as usize / 2).min(60);
        name[8..8 + units].copy_from_slice(&info[2..2 + units]);
        let made = CreateNamedPipeW(name.as_ptr(), 3, 0, 255, 512, 512, 0, null());
        if made as isize == -1 { 0x2000 | last_error() as u64 } else { 1 }
    }
}

/// If this is a program one of these tests started.
pub fn child() {
    if !is(b" family-child ") {
        return;
    }
    unsafe {
        let Some(words) = Words::new(w!("apitestFamily"), true) else { ExitProcess(99) };
        for i in 0..8 {
            words.set(ANSWERED + i, flags(words.get(ASKED + i)));
        }
        for i in 0..3 {
            let h = GetStdHandle(INPUT - i);
            words.set(STANDARD + i as usize, h as u64);
            words.set(TYPES + i as usize, if h.is_null() { 0 } else { GetFileType(h) as u64 });
        }
        let serves = words.get(SERVES);
        if serves != 0 {
            words.set(SERVED, another_instance(serves as usize as Handle));
        }
        let to = words.get(WRITE);
        if to != 0 {
            let mut put = 0;
            WriteFile(to as usize as Handle, b"c".as_ptr(), 1, &mut put, null_mut());
        }
        ExitProcess(7);
    }
}

// ---- starting one --------------------------------------------------------------------

pub struct How<'a> {
    /// What the child finds in its line, with a space on both sides.
    pub what: &'a [u8],
    pub inherit: bool,
    pub flags: u32,
    pub list: Option<&'a [Handle]>,
    /// STARTF_USESTDHANDLES, and these.
    pub standard: Option<[Handle; 3]>,
    /// Another process for it to be a child of.
    pub parent: Option<Handle>,
    /// Jobs for it to begin in.
    pub jobs: Option<&'a [Handle]>,
}

impl How<'_> {
    pub const USUAL: How<'static> =
        How { what: b" family-child ", inherit: false, flags: 0, list: None, standard: None, parent: None, jobs: None };
}

/// Starts this program as a child. Error 0 and what was made, or the error.
pub unsafe fn start(how: &How) -> (u32, Made) {
    unsafe {
        let mut line = [0u16; 400];
        line[0] = b'"' as u16;
        let n = GetModuleFileNameW(null_mut(), line.as_mut_ptr().add(1), 300) as usize;
        for (i, &b) in b"\"".iter().chain(how.what).chain(b"x").enumerate() {
            line[1 + n + i] = b as u16;
        }
        let mut startup = Startup {
            size: 112, texts: [0; 3], numbers: [0; 7], flags: 0, show: 0, runtime: 0, standard: [null_mut(); 3], list: null_mut(),
        };
        if let Some(standard) = how.standard {
            startup.flags = 0x100;
            startup.standard = standard;
        }
        let mut place = [0u64; 32];
        let mut flags = how.flags;
        let more = how.list.is_some() || how.parent.is_some() || how.jobs.is_some();
        if more {
            let mut size = 256usize;
            InitializeProcThreadAttributeList(place.as_mut_ptr(), 3, 0, &mut size);
            startup.list = place.as_mut_ptr();
            flags |= EXTENDED;
        }
        let mut say = |attribute: usize, value: *const c_void, size: usize| {
            UpdateProcThreadAttribute(place.as_mut_ptr(), 0, attribute, value, size, null_mut(), null_mut());
        };
        if let Some(list) = how.list {
            say(HANDLE_LIST, list.as_ptr() as *const c_void, list.len() * 8);
        }
        if let Some(jobs) = how.jobs {
            say(JOB_LIST, jobs.as_ptr() as *const c_void, jobs.len() * 8);
        }
        if let Some(parent) = &how.parent {
            say(PARENT_PROCESS, &raw const *parent as *const c_void, 8);
        }
        let mut made = Made { process: null_mut(), thread: null_mut(), process_id: 0, thread_id: 0 };
        set_last_error(777);
        let ok = CreateProcessW(null(), line.as_mut_ptr(), null(), null(), how.inherit as i32, flags, null(), null(), &startup,
                                &mut made);
        let error = if ok == 0 { last_error() } else { 0 };
        if more {
            DeleteProcThreadAttributeList(place.as_mut_ptr());
        }
        (error, made)
    }
}

pub unsafe fn resume(thread: Handle) {
    unsafe { ResumeThread(thread) };
}

pub fn own_id() -> u32 {
    unsafe { GetCurrentProcessId() }
}

/// This program's file, open to be read.
pub fn own_file() -> Handle {
    let mut own = [0u16; 300];
    unsafe {
        GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300);
        CreateFileW(own.as_ptr(), 0x8000_0000, 7, null(), 3, 0, null_mut())
    }
}

pub unsafe fn exit_code(process: Handle, code: &mut u32) {
    unsafe { GetExitCodeProcess(process, code) };
}

/// Runs one to its end: its exit code, which is 7, or the error above 1000.
unsafe fn run_one(how: &How) -> u32 {
    unsafe {
        let (error, made) = start(how);
        if error != 0 {
            return 1000 + error;
        }
        let mut code = 0;
        if WaitForSingleObject(made.process, 60_000) != 0 {
            return 999;
        }
        GetExitCodeProcess(made.process, &mut code);
        CloseHandle(made.thread);
        CloseHandle(made.process);
        code
    }
}

unsafe fn byte(from: Handle) -> u8 {
    let (mut b, mut got) = (0u8, 0);
    unsafe { ReadFile(from, &mut b, 1, &mut got, null_mut()) };
    if got == 1 { b } else { 0 }
}

unsafe fn inheriting(words: &Words) {
    unsafe {
        // Numbers higher than any the child will have come to by itself, so
        // that what is found at them is what went over.
        let mut below = [null_mut(); 200];
        below.iter_mut().for_each(|h| *h = CreateEventW(null(), 0, 0, null()));
        let mut read = null_mut();
        let mut write = null_mut();
        check(CreatePipe(&mut read, &mut write, &GOES, 0) == 1 && flags(read as u64) == 0x101 && flags(write as u64) == 0x101,
              b"SECURITY_ATTRIBUTES says that a child is to have a pipe");
        SetHandleInformation(read, 1, 0);
        check(flags(read as u64) == 0x100, b"and SetHandleInformation that it is not");
        let mut own = [0u16; 300];
        GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300);
        let file = CreateFileW(own.as_ptr(), 0x8000_0000, 7, &GOES, 3, 0, null_mut());
        let kept = CreateFileW(own.as_ptr(), 0x8000_0000, 7, null(), 3, 0, null_mut());
        let memory = CreateFileMappingW(-1isize as Handle, &GOES, 4, 0, 4096, null());
        let kept_memory = CreateFileMappingW(-1isize as Handle, null(), 4, 0, 4096, null());
        check(flags(file as u64) == 0x101 && flags(kept as u64) == 0x100 && flags(memory as u64) == 0x101
              && flags(kept_memory as u64) == 0x100, b"the same of files and sections");

        let all = [write, read, file, kept, memory, kept_memory];
        let ask = |to: Handle| {
            words.clear();
            all.iter().enumerate().for_each(|(i, &h)| words.set(ASKED + i, h as u64));
            words.set(WRITE, to as u64);
        };
        let answers = |want: [u64; 6]| (0..6).all(|i| words.get(ANSWERED + i) == want[i]);
        let quiet = CREATE_NO_WINDOW;

        ask(write);
        let code = run_one(&How { inherit: true, flags: quiet, ..How::USUAL });
        check_val(code == 7 && answers([0x101, 6, 0x101, 6, 0x101, 6]),
                  b"a child has what is marked, at the same number and marked, and nothing else", code as u64);
        check(byte(read) == b'c', b"and what it writes to an inherited pipe arrives");

        ask(null_mut());
        let code = run_one(&How { flags: quiet, ..How::USUAL });
        check_val(code == 7 && answers([6; 6]), b"without bInheritHandles it has none of them", code as u64);

        ask(write);
        let code = run_one(&How { inherit: true, flags: quiet, list: Some(&[write, memory]), ..How::USUAL });
        check_val(code == 7 && answers([0x101, 6, 6, 6, 0x101, 6]), b"with a list it has what is in it and no more", code as u64);
        check(byte(read) == b'c', b"and can use it");

        let refused = |inherit: bool, list: &[Handle]| run_one(&How { inherit, flags: quiet, list: Some(list), ..How::USUAL });
        check(refused(true, &[write, kept]) == 1087, b"a list with one that is not marked: ERROR_INVALID_PARAMETER");
        check(refused(true, &[write, write]) == 1087, b"with one twice");
        check(refused(true, &[write, 0x0FF0_0000 as Handle]) == 1087, b"with one that is no handle");
        check(refused(false, &[write]) == 1087, b"or without bInheritHandles");

        // A named pipe's server end, given to a child, makes the child one of
        // the name's servers: Chromium's crash handler serves a pipe its
        // browser began.
        let serving = CreateNamedPipeW(w!("\\\\.\\pipe\\muninn.Family").as_ptr(), 3 | 0x8_0000, 0, 255, 512, 512, 0, &GOES);
        check_val(serving as isize != -1 && flags(serving as u64) == 0x101, b"a named pipe's first instance, for a child",
                  last_error() as u64);
        words.clear();
        words.set(SERVES, serving as u64);
        let code = run_one(&How { inherit: true, flags: quiet, ..How::USUAL });
        check_val(code == 7 && words.get(SERVED) == 1, b"the child learns its name and makes another instance of it",
                  words.get(SERVED));
        CloseHandle(serving);

        // The pipe is broken once every program that had its end has gone.
        CloseHandle(write);
        let (mut b, mut got) = (0u8, 0);
        set_last_error(777);
        check(ReadFile(read, &mut b, 1, &mut got, null_mut()) == 0 && last_error() == 109,
              b"a child that has ended holds nothing: the pipe is broken");
        below.iter().chain(&[read, file, kept, memory, kept_memory]).for_each(|&h| { CloseHandle(h); });
    }
}

unsafe fn standard(words: &Words) {
    unsafe {
        let (mut read, mut write) = (null_mut(), null_mut());
        CreatePipe(&mut read, &mut write, null(), 0);
        let it = write as u64;
        let was = GetStdHandle(OUTPUT);
        let types = || (words.get(TYPES), words.get(TYPES + 1), words.get(TYPES + 2));
        let run = |inherit: bool, flags: u32, given: bool| {
            words.clear();
            run_one(&How { inherit, flags, standard: given.then_some([null_mut(), write, write]), ..How::USUAL })
        };

        run(true, CREATE_NO_WINDOW, true);
        check_val(words.get(STANDARD + 1) == it && words.get(STANDARD + 2) == it && types() == (CHAR, 0, 0),
                  b"standard handles given and not marked: their numbers, and nothing there", types().1);
        SetHandleInformation(write, 1, 1);
        run(true, CREATE_NO_WINDOW, true);
        check_val(words.get(STANDARD + 1) == it && types() == (CHAR, PIPE, PIPE),
                  b"and marked: the handles. For one that is null, the console", types().1);
        run(true, 0, true);
        let shared = words.get(STANDARD) == 0 && types() == (0, PIPE, PIPE);
        run(true, DETACHED_PROCESS, true);
        check(shared && words.get(STANDARD) == 0 && types() == (0, PIPE, PIPE), b"but null on the parent's console, or on none");
        run(false, CREATE_NO_WINDOW, true);
        check_val(words.get(STANDARD + 1) != it && types() == (CHAR, CHAR, CHAR),
                  b"given without bInheritHandles: the console", types().1);
        run(false, DETACHED_PROCESS, false);
        check((0..3).all(|i| words.get(STANDARD + i) == 0), b"DETACHED_PROCESS: none");

        SetStdHandle(OUTPUT, write);
        SetHandleInformation(write, 1, 0);
        run(false, 0, false);
        check_val(types().1 == PIPE, b"none given: the parent's own, marked or not", types().1);
        run(true, 0, false);
        check_val(words.get(STANDARD + 1) == it && types().1 == 0,
                  b"or with bInheritHandles their numbers, good where they are marked", types().1);
        SetHandleInformation(write, 1, 1);
        run(true, 0, false);
        check_val(words.get(STANDARD + 1) == it && types().1 == PIPE, b"which this is now", types().1);
        run(false, CREATE_NO_WINDOW, false);
        check_val(types() == (CHAR, CHAR, CHAR), b"CREATE_NO_WINDOW: a console's", types().1);
        SetStdHandle(OUTPUT, was);
        CloseHandle(read);
        CloseHandle(write);
    }
}

pub fn run() {
    let words = Words::new(w!("apitestFamily"), false);
    check(words.is_some(), b"a section both programs know by name");
    let Some(words) = words else { return };
    unsafe {
        section(b"what a child is given");
        inheriting(&words);
        section(b"a child's standard handles");
        standard(&words);
    }
    words.done();
}
