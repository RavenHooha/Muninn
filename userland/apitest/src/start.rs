//! What a program is started with: its environment, current directory and
//! startup record, and `CreateProcess`, which gives them to the next one
//! (kernel32's env.rs and process.rs). Every expectation holds on Windows,
//! where this was run to check it.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicUsize, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn GetEnvironmentVariableA(name: *const u8, into: *mut u8, room: u32) -> u32;
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(block: *mut u16) -> i32;
    fn ExpandEnvironmentStringsW(from: *const u16, into: *mut u16, room: u32) -> u32;
    fn ExpandEnvironmentStringsA(from: *const u8, into: *mut u8, room: u32) -> u32;
    fn GetCurrentDirectoryW(room: u32, into: *mut u16) -> u32;
    fn GetCurrentDirectoryA(room: u32, into: *mut u8) -> u32;
    fn SetCurrentDirectoryW(path: *const u16) -> i32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, part: *mut *mut u16) -> u32;
    fn CreateDirectoryW(path: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(path: *const u16) -> i32;
    fn GetFileAttributesW(path: *const u16) -> u32;
    fn DeleteFileW(path: *const u16) -> i32;
    fn FindFirstFileW(pattern: *const u16, data: *mut u8) -> Handle;
    fn FindNextFileW(find: Handle, data: *mut u8) -> i32;
    fn FindClose(find: Handle) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
    fn GetCommandLineW() -> *const u16;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetStartupInfoW(info: *mut Startup);
    fn GetStdHandle(which: u32) -> Handle;
    fn SetStdHandle(which: u32, h: Handle) -> i32;
    fn CreateProcessW(
        application: *const u16, line: *mut u16, process: *mut c_void, thread: *mut c_void, inherit: i32, flags: u32,
        environment: *const c_void, directory: *const u16, startup: *const Startup, info: *mut Made,
    ) -> i32;
    fn CreateProcessA(
        application: *const u8, line: *mut u8, process: *mut c_void, thread: *mut c_void, inherit: i32, flags: u32,
        environment: *const c_void, directory: *const u8, startup: *const Startup, info: *mut Made,
    ) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn CreateEventW(security: *mut c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn GetThreadId(thread: Handle) -> u32;
    fn GetCurrentThreadId() -> u32;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn VirtualProtect(at: *mut c_void, bytes: usize, protect: u32, was: *mut u32) -> i32;
    fn VirtualQuery(at: *const c_void, into: *mut c_void, size: usize) -> usize;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Startup {
    size: u32,
    reserved: *mut u16,
    desktop: *const u16,
    title: *const u16,
    numbers: [u32; 7],
    flags: u32,
    show: u16,
    runtime_bytes: u16,
    runtime: *const u8,
    standard: [Handle; 3],
}

const NOTHING: Startup = Startup {
    size: 104, reserved: null_mut(), desktop: null(), title: null(), numbers: [0; 7], flags: 0, show: 0,
    runtime_bytes: 0, runtime: null(), standard: [null_mut(); 3],
};

#[repr(C)]
struct Made {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

const NONE: Made = Made { process: null_mut(), thread: null_mut(), process_id: 0, thread_id: 0 };

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
/// What the numbers of a startup record are, in the test that gives some.
const NUMBERS: [u32; 7] = [11, 22, 333, 444, 80, 25, 7];
/// What a C runtime reads as no files, and more behind it: msvcrt starts in
/// the child, and does not where this makes no sense to it.
const RUNTIME: [u8; 6] = [0, 0, 0, 0, 9, 8];

fn length(s: *const u16) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

fn ends_with(s: *const u16, end: &str) -> bool {
    let n = length(s);
    n >= end.len() && wide_eq(unsafe { s.add(n - end.len()) }, end)
}

fn same(a: *const u16, b: *const u16) -> bool {
    let n = length(a);
    n == length(b) && (0..n).all(|i| unsafe { a.add(i).read() == b.add(i).read() })
}

/// Text built up a piece at a time, in one of a ring of buffers: there is
/// no C runtime here to grow a stack past a page.
struct Text {
    at: &'static mut [u16; 600],
    n: usize,
}

impl Text {
    fn new() -> Text {
        static mut RING: [[u16; 600]; 32] = [[0; 600]; 32];
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let i = NEXT.fetch_add(1, Ordering::Relaxed) % 32;
        Text { at: unsafe { &mut *(&raw mut RING[i]) }, n: 0 }
    }
    fn add(&mut self, s: &str) -> &mut Text {
        for &b in s.as_bytes() {
            self.at[self.n] = b as u16;
            self.n += 1;
        }
        self
    }
    fn wide(&mut self, s: *const u16) -> &mut Text {
        for i in 0..length(s) {
            self.at[self.n] = unsafe { s.add(i).read() };
            self.n += 1;
        }
        self
    }
    fn end(&mut self) -> *mut u16 {
        self.at[self.n] = 0;
        self.at.as_mut_ptr()
    }
}

/// A variable's value and what the call said: how many, the error (777 if
/// it was left alone), and the first few characters.
fn variable(name: *const u16, room: u32) -> (u32, u32, [u16; 8]) {
    let mut into = [0u16; 128];
    into[0] = b'~' as u16;
    set_last_error(777);
    let n = unsafe { GetEnvironmentVariableW(name, into.as_mut_ptr(), room) };
    let mut few = [0u16; 8];
    few[..7].copy_from_slice(&into[..7]);
    (n, last_error(), few)
}

fn put(name: *const u16, value: *const u16) -> (i32, u32) {
    set_last_error(777);
    (unsafe { SetEnvironmentVariableW(name, value) }, last_error())
}

fn is(got: (u32, u32, [u16; 8]), n: u32, code: u32, text: &str) -> bool {
    got.0 == n && got.1 == code && wide_eq(got.2.as_ptr(), text)
}

#[inline(never)]
fn environment() {
    section(b"the environment");
    let (a, upper) = (w!("startTestA").as_ptr(), w!("STARTTESTa").as_ptr());
    check(put(a, w!("one").as_ptr()) == (1, 777), b"SetEnvironmentVariableW: a new variable");
    check(is(variable(upper, 100), 3, 777, "one"), b"and it is found whatever its case");
    check(is(variable(a, 4), 3, 777, "one") && is(variable(a, 3), 4, 777, ""),
          b"room for it and its zero, or how much that is and nothing written");
    check(is(variable(a, 0), 4, 777, "~"), b"with no room at all, how much");
    let e = w!("startTestE").as_ptr();
    check(put(e, w!("").as_ptr()) == (1, 777) && is(variable(e, 100), 0, 777, "") && is(variable(e, 0), 1, 777, "~"),
          b"an empty value is one");
    let no = w!("startTestNo").as_ptr();
    check(is(variable(no, 100), 0, 203, "~") && put(no, null()) == (1, 777),
          b"one that is not there: ERROR_ENVVAR_NOT_FOUND; taking it away is no error");
    check(put(w!("").as_ptr(), a) == (0, 87) && put(w!("start=Test").as_ptr(), a) == (0, 87),
          b"no name, and one with an equals sign in it: ERROR_INVALID_PARAMETER");
    check(put(w!("=start").as_ptr(), w!("v").as_ptr()) == (1, 777) && is(variable(w!("=START").as_ptr(), 9), 1, 777, "v")
          && put(w!("=start").as_ptr(), null()) == (1, 777), b"but one may begin with it");
    let cyrillic = ([b's' as u16, 0x436, 0], [b'S' as u16, 0x416, 0]);
    check(put(cyrillic.0.as_ptr(), w!("w").as_ptr()) == (1, 777) && is(variable(cyrillic.1.as_ptr(), 9), 1, 777, "w")
          && put(cyrillic.0.as_ptr(), null()) == (1, 777), b"case is every alphabet's");
    unsafe {
        let mut narrow = [b'~'; 8];
        let set = SetEnvironmentVariableA(b"startTestN\0".as_ptr(), [0xE9, 0].as_ptr());
        let wide = variable(w!("startTestN").as_ptr(), 9);
        let n = GetEnvironmentVariableA(b"STARTTESTN\0".as_ptr(), narrow.as_mut_ptr(), 8);
        check(set == 1 && wide.0 == 1 && wide.2[0] == 0xE9 && n == 1 && narrow[..2] == [0xE9, 0],
              b"the ANSI calls: the same variable in the code page");
        narrow = [b'~'; 8];
        let n = GetEnvironmentVariableA(b"startTestA\0".as_ptr(), narrow.as_mut_ptr(), 3);
        check_val(n == 4, b"and too little room", n as u64);
        put(w!("startTestN").as_ptr(), null());
    }
    order();
    expanding();
    big();
    put(a, null());
    put(e, null());
    check(variable(a, 9).1 == 203, b"a null value takes it away");
}

/// The block's strings that begin `startTest`, in the order they are in.
fn order() {
    for name in [w!("startTest_").as_ptr(), w!("startTestb").as_ptr(), w!("startTest-").as_ptr(), w!("startTestA1").as_ptr()] {
        put(name, w!("1").as_ptr());
    }
    put(w!("STARTTESTB").as_ptr(), w!("2").as_ptr());
    let block = unsafe { GetEnvironmentStringsW() };
    let wanted = ["startTest-=1", "startTestA=one", "startTestA1=1", "startTestb=2", "startTestE=", "startTest_=1"];
    let (mut at, mut found, mut right) = (block as *const u16, 0, true);
    while length(at) != 0 {
        let ours = length(at) > 9 && b"startTest".iter().enumerate().all(|(i, &b)| unsafe { at.add(i).read() } == b as u16);
        if ours {
            right &= found < wanted.len() && wide_eq(at, wanted[found]);
            found += 1;
        }
        at = unsafe { at.add(length(at) + 1) };
    }
    check_val(right && found == wanted.len(), b"GetEnvironmentStringsW: by name in capitals, each spelled as it was first", found as u64);
    unsafe {
        let other = GetEnvironmentStringsW();
        check(other != block && FreeEnvironmentStringsW(other) == 1 && FreeEnvironmentStringsW(block) == 1,
              b"a copy each time");
    }
    for name in [w!("startTest_").as_ptr(), w!("startTestb").as_ptr(), w!("startTest-").as_ptr(), w!("startTestA1").as_ptr()] {
        put(name, null());
    }
}

fn expanding() {
    let expand = |from: *const u16, room: u32, says: u32, text: &str| {
        let mut into = [b'~' as u16; 64];
        into[63] = 0;
        let n = unsafe { ExpandEnvironmentStringsW(from, into.as_mut_ptr(), room) };
        n == says && wide_eq(into.as_ptr(), text)
    };
    check(expand(w!("<%STARTtestA%>").as_ptr(), 60, 6, "<one>"), b"ExpandEnvironmentStringsW, and it counts the zero");
    check(expand(w!("%startTestNo%|%startTestA%").as_ptr(), 60, 18, "%startTestNo%|one"), b"a name that is not there stays");
    check(expand(w!("%startTestA").as_ptr(), 60, 12, "%startTestA") && expand(w!("100%").as_ptr(), 60, 5, "100%"),
          b"and so does a sign with no other");
    check(expand(w!("%startTestE%|").as_ptr(), 60, 2, "|"), b"an empty one is nothing");
    put(w!("startTestR").as_ptr(), w!("%startTestA%").as_ptr());
    check(expand(w!("%startTestR%").as_ptr(), 60, 13, "%startTestA%"), b"what comes out is not expanded again");
    put(w!("startTestR").as_ptr(), null());
    let mut into = [b'~'; 16];
    let n = unsafe { ExpandEnvironmentStringsA(b"<%startTestA%>\0".as_ptr(), into.as_mut_ptr(), 16) };
    check_val((n == 6 || n == 7) && into[..6] == *b"<one>\0", b"ExpandEnvironmentStringsA", n as u64);
}

/// Larger than any page, and than the 32,767 the documentation says.
fn big() {
    static mut VALUE: [u16; 40_001] = [0; 40_001];
    let value = &raw mut VALUE as *mut u16;
    for i in 0..40_000 {
        unsafe { value.add(i).write_volatile(b'v' as u16) };
    }
    let name = w!("startTestBig").as_ptr();
    check(put(name, value) == (1, 777) && variable(name, 0).0 == 40_001, b"a value of 40,000 characters");
    put(name, null());
}

fn enter(path: *const u16) -> (i32, u32) {
    set_last_error(777);
    (unsafe { SetCurrentDirectoryW(path) }, last_error())
}

fn here() -> Text {
    let mut t = Text::new();
    t.n = unsafe { GetCurrentDirectoryW(600, t.at.as_mut_ptr()) } as usize;
    t
}

#[inline(never)]
fn directory() {
    section(b"the current directory");
    unsafe {
        let mut first = here();
        let first = first.end();
        CreateDirectoryW(w!("STARTTST").as_ptr(), null_mut());
        CreateDirectoryW(w!("STARTTST\\Sub").as_ptr(), null_mut());
        let h = CreateFileW(w!("STARTTST\\file.txt").as_ptr(), 0xC000_0000, 0, null_mut(), 2, 0, null_mut());
        CloseHandle(h);
        check(enter(w!("STARTTST").as_ptr()) == (1, 777) && ends_with(here().end(), "\\STARTTST"),
              b"SetCurrentDirectoryW, from where it is");
        let mut base = here();
        let n = base.n as u32;
        let base = base.end();
        let into = Text::new().at;
        check(GetCurrentDirectoryW(n, into.as_mut_ptr()) == n + 1 && GetCurrentDirectoryW(n + 1, into.as_mut_ptr()) == n
              && same(into.as_ptr(), base), b"with no room for the zero, how much; with it, how many");
        let narrow = Text::new().at.as_mut_ptr() as *mut u8;
        check(GetCurrentDirectoryA(600, narrow) == n && *(narrow.add(n as usize - 9) as *const [u8; 9]) == *b"\\STARTTST",
              b"GetCurrentDirectoryA");
        check(GetFileAttributesW(w!("file.txt").as_ptr()) != u32::MAX && GetFileAttributesW(w!("Sub\\..\\FILE.TXT").as_ptr()) != u32::MAX,
              b"a name without a directory is in it");
        check(enter(w!("sUB\\").as_ptr()) == (1, 777) && ends_with(here().end(), "\\STARTTST\\sUB"),
              b"it is spelled as it was given, without the last separator");
        check(enter(w!("..").as_ptr()) == (1, 777) && same(here().end(), base) && enter(w!(".").as_ptr()) == (1, 777)
              && same(here().end(), base), b"up again, and nowhere");
        check(enter(w!("nosuch").as_ptr()) == (0, 2) && enter(w!("nosuch\\more").as_ptr()) == (0, 3),
              b"not there: 2, or 3 where what it is in is not");
        check(enter(w!("file.txt").as_ptr()) == (0, 267), b"a file: ERROR_DIRECTORY");
        check(enter(w!("").as_ptr()) == (0, 123) && enter(w!("a*").as_ptr()) == (0, 123) && enter(null()) == (0, 87),
              b"no name, and one that cannot be: ERROR_INVALID_NAME; null: ERROR_INVALID_PARAMETER");
        check(same(here().end(), base), b"and none of those changed it");

        let full = |name: *const u16, end: &str| {
            let into = Text::new().at;
            let n = GetFullPathNameW(name, 600, into.as_mut_ptr(), null_mut()) as usize;
            let mut wanted = Text::new();
            n == length(into.as_ptr()) && same(into.as_ptr(), wanted.wide(base).add(end).end())
        };
        check(full(w!("x").as_ptr(), "\\x") && full(w!(".\\a\\..\\y").as_ptr(), "\\y") && full(w!("x\\").as_ptr(), "\\x\\")
              && full(w!(".").as_ptr(), ""), b"GetFullPathNameW begins there");
        check(full(w!("C:x").as_ptr(), "\\x") && full(w!("C:").as_ptr(), ""), b"as does a drive with no separator after it");
        let mut root = [0u16; 16];
        GetFullPathNameW(w!("\\x").as_ptr(), 16, root.as_mut_ptr(), null_mut());
        check(wide_eq(root.as_ptr(), "C:\\x"), b"but not a name that begins with one");

        enter(w!("Sub").as_ptr());
        let mut up = Text::new();
        let sub = up.wide(base).add("\\Sub").end();
        set_last_error(0);
        let gone = RemoveDirectoryW(sub);
        check_val(gone == 0 && last_error() == 32, b"the current directory cannot be removed: ERROR_SHARING_VIOLATION", last_error() as u64);
        enter(w!("C:\\").as_ptr());
        check(wide_eq(here().end(), "C:\\"), b"the root keeps its separator");
        enter(first);
    }
}

fn wait(made: &Made) -> u32 {
    let mut code = 0xBAD;
    unsafe {
        if WaitForSingleObject(made.process, 10_000) == 0 {
            GetExitCodeProcess(made.process, &mut code);
        }
        CloseHandle(made.process);
        CloseHandle(made.thread);
    }
    code
}

/// `"<this program>"` and what follows it.
fn own_line(rest: &str) -> Text {
    let mut own = [0u16; 300];
    unsafe { GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300) };
    let mut t = Text::new();
    t.add("\"").wide(own.as_ptr()).add("\"").add(rest);
    t
}

/// Where shell32.dll's code is, and what the start of it is while nobody has
/// written there.
unsafe fn a_library() -> (*mut u8, u8) {
    unsafe {
        let base = LoadLibraryW(w!("shell32.dll").as_ptr()) as *mut u8;
        if base.is_null() {
            return (base, 0);
        }
        // The first section is the code.
        let at = base.add(0x1000);
        (at, at.read_volatile())
    }
}

/// One copy of a library's pages is everybody's, until somebody asks to write
/// to one.
#[inline(never)]
fn a_library_is_everybodys() {
    section(b"a library's pages, and another program's");
    unsafe {
        let (at, was) = a_library();
        if at.is_null() {
            check(false, b"shell32.dll is there");
            return;
        }
        let mut old = 0u32;
        let mut about = [0u64; 6];
        VirtualQuery(at as *const c_void, about.as_mut_ptr() as *mut c_void, 48);
        check_val(about[4] as u32 == 0x1000 && about[4] >> 32 == 0x20 && about[5] as u32 == 0x100_0000,
            b"its code is MEM_IMAGE, and to be read and run", about[4]);
        let ok = VirtualProtect(at as *mut c_void, 1, 0x40, &mut old);
        check(ok == 1 && old == 0x20, b"VirtualProtect makes a page of it writable");
        at.write_volatile(was ^ 0xFF);
        check(at.read_volatile() == was ^ 0xFF, b"and it is written");
        let mut made = NONE;
        let mut line = own_line(" start-child library ");
        let text = [was as u16 / 100 + 48, was as u16 / 10 % 10 + 48, was as u16 % 10 + 48, 0];
        line.wide(text.as_ptr());
        let ok = CreateProcessW(null(), line.end(), null_mut(), null_mut(), 0, CREATE_NO_WINDOW, null(), null(), &NOTHING, &mut made);
        let got = if ok == 1 { wait(&made) } else { 0xBAD };
        check_val(got == 0, b"another program has what the file has, writes there too, and is not heard here", got as u64);
        check(at.read_volatile() == was ^ 0xFF, b"and here is what was written here");
        at.write_volatile(was);
        VirtualProtect(at as *mut c_void, 1, old, &mut old);
    }
}

static CAME: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn one_of_many(gate: *mut c_void) -> u32 {
    CAME.fetch_add(1, Ordering::SeqCst);
    unsafe {
        WaitForSingleObject(gate, 60_000);
        GetCurrentThreadId()
    }
}

/// More than a core here had room for, all alive at once. At boot one core
/// takes them all, and holds 512.
#[inline(never)]
fn many_threads() {
    section(b"four hundred and fifty threads at once");
    const MANY: usize = 450;
    static mut ALL: [(Handle, u32); MANY] = [(null_mut(), 0); MANY];
    unsafe {
        let all = &mut *(&raw mut ALL);
        let gate = CreateEventW(null_mut(), 1, 0, null());
        for one in all.iter_mut() {
            one.0 = CreateThread(null_mut(), 0x10000, one_of_many as usize, gate, 0x10000, &mut one.1);
        }
        let made = all.iter().filter(|one| !one.0.is_null()).count();
        check_val(made == MANY, b"CreateThread makes them all", made as u64);
        let mut waited = 0;
        while CAME.load(Ordering::SeqCst) < made && waited < 1000 {
            WaitForSingleObject(gate, 10);
            waited += 1;
        }
        let came = CAME.load(Ordering::SeqCst);
        check_val(came == made, b"and every one of them runs before any has ended", came as u64);
        let named = (0..made).filter(|&i| GetThreadId(all[i].0) == all[i].1 && all[..i].iter().all(|o| o.1 != all[i].1)).count();
        check_val(named == made, b"each with a number of its own", named as u64);
        SetEvent(gate);
        let right = all.iter().filter(|one| {
            let mut code = 0u32;
            !one.0.is_null() && WaitForSingleObject(one.0, 10_000) == 0
                && GetExitCodeThread(one.0, &mut code) == 1 && code == one.1
        }).count();
        check_val(right == made, b"and each ends with its own answer", right as u64);
        for one in all.iter().filter(|one| !one.0.is_null()) {
            CloseHandle(one.0);
        }
        CloseHandle(gate);
    }
}

#[inline(never)]
fn starting() {
    section(b"what a program is started with");
    unsafe {
        put(w!("startTestP").as_ptr(), w!("parent").as_ptr());
        let mut made = NONE;
        let mut line = own_line(" start-child plain");
        let ok = CreateProcessW(null(), line.end(), null_mut(), null_mut(), 0, CREATE_NO_WINDOW, null(), null(), &NOTHING, &mut made);
        check(ok == 1 && made.process_id != 0 && made.thread_id != 0, b"CreateProcessW with nothing but a line");
        let got = if ok == 1 { wait(&made) } else { 0xBAD };
        check_val(got == 0, b"it has this program's environment and directory, and its own path for a title", got as u64);

        // With the Windows directory in it, without which some of Windows'
        // own libraries do not start.
        let mut environment = Text::new();
        environment.add("a=x").at[2] = 0x436;
        environment.n += 1;
        environment.at[3] = 0;
        environment.add("St=y").at[8] = 0;
        environment.n += 1;
        environment.add("SystemRoot=");
        let room = 300;
        let n = GetEnvironmentVariableW(w!("SystemRoot").as_ptr(), environment.at.as_mut_ptr().add(environment.n), room);
        environment.n += n as usize + 1;
        environment.end();
        let startup = Startup {
            title: w!("a title").as_ptr(), numbers: NUMBERS, show: 3, runtime_bytes: 6, runtime: RUNTIME.as_ptr(), ..NOTHING
        };
        let mut place = here();
        let place = place.add(if place.n > 3 { "\\STARTTST\\Sub" } else { "STARTTST\\Sub" }).end();
        let mut line = own_line("  start-child   given \"x  y\" ");
        let ok = CreateProcessW(null(), line.end(), null_mut(), null_mut(), 0, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                                environment.at.as_ptr() as *const c_void, place, &startup, &mut made);
        let got = if ok == 1 { wait(&made) } else { 0xBAD };
        check_val(got == 0, b"or those it is given, its line as it was, and the rest of a STARTUPINFO", got as u64);

        let narrow = Text::new().at.as_mut_ptr() as *mut u8;
        let mut line = own_line(" start-child narrow");
        let wide = line.end();
        for i in 0..=line.n {
            narrow.add(i).write_volatile(wide.add(i).read() as u8);
        }
        let ok = CreateProcessA(null(), narrow, null_mut(), null_mut(), 0, CREATE_NO_WINDOW,
                                b"St=\xE9\0SystemRoot=C:\\Windows\0\0".as_ptr() as *const c_void, b"C:\\\0".as_ptr(), &NOTHING, &mut made);
        let got = if ok == 1 { wait(&made) } else { 0xBAD };
        check_val(got == 0, b"CreateProcessA: the environment from the code page", got as u64);

        let try_it = |application: *const u16, line: *const u16, directory: *const u16| {
            let mut made = NONE;
            // Windows writes into the line while it looks for the name.
            let mut own = Text::new();
            let line = if line.is_null() { null_mut() } else { own.wide(line).end() };
            set_last_error(777);
            let ok = CreateProcessW(application, line, null_mut(), null_mut(), 0, CREATE_NO_WINDOW, null(), directory, &NOTHING, &mut made);
            if ok == 1 {
                wait(&made);
                return 0;
            }
            last_error()
        };
        let mut line = own_line(" start-child plain");
        let line = line.end();
        check(try_it(null(), line, w!("nosuch").as_ptr()) == 267 && try_it(null(), line, w!("STARTTST\\file.txt").as_ptr()) == 267,
              b"a directory that is not there, or is a file: ERROR_DIRECTORY");
        check(try_it(null(), w!("nosuch.exe").as_ptr(), null()) == 2 && try_it(null(), w!("nosuch one two").as_ptr(), null()) == 2,
              b"a program that is not there: ERROR_FILE_NOT_FOUND");
        check(try_it(null(), w!("").as_ptr(), null()) == 87 && try_it(null(), w!(" x").as_ptr(), null()) == 87
              && try_it(null(), null(), null()) == 87, b"no program named: ERROR_INVALID_PARAMETER");
        let mut path = here();
        let sub = path.add(if path.n > 3 { "\\STARTTST\\Sub" } else { "STARTTST\\Sub" }).end();
        check(try_it(sub, null(), null()) == 5, b"a directory: ERROR_ACCESS_DENIED");
        check(try_it(w!("STARTTST\\nosuch.exe").as_ptr(), line, null()) == 2, b"an application's name is not looked for");
        put(w!("startTestP").as_ptr(), null());

        let was = GetStdHandle(0xFFFF_FFF5);
        check(SetStdHandle(0xFFFF_FFF5, 0x1234_5670 as Handle) == 1 && GetStdHandle(0xFFFF_FFF5) as usize == 0x1234_5670
              && SetStdHandle(0xFFFF_FFF5, was) == 1 && GetStdHandle(0xFFFF_FFF5) == was, b"SetStdHandle: whatever it is given");
        set_last_error(777);
        let odd = GetStdHandle(1);
        let odd = odd as isize == -1 && last_error() == 6;
        set_last_error(777);
        check(odd && SetStdHandle(1, was) == 0 && last_error() == 6, b"no such standard handle: ERROR_INVALID_HANDLE");

        // How a directory is emptied: each name deleted as it is found. A
        // search is the directory as it was when it began; found by number
        // in the directory as it is, every other one was passed over.
        let mut name = [0u16; 40];
        let stem: [u16; 14] = core::array::from_fn(|i| b"STARTTST\\Sub\\e"[i] as u16);
        name[..14].copy_from_slice(&stem);
        for n in 0..7u16 {
            name[14] = b'0' as u16 + n;
            name[15] = 0;
            CloseHandle(CreateFileW(name.as_ptr(), 0xC000_0000, 0, null_mut(), 2, 0, null_mut()));
        }
        let mut data = [0u8; 600];
        let find = FindFirstFileW(w!("STARTTST\\Sub\\e*").as_ptr(), data.as_mut_ptr());
        let (mut found, mut deleted) = (0, 0);
        while find as isize != -1 {
            found += 1;
            // The name is at 44 in WIN32_FIND_DATAW.
            for i in 0..20 {
                name[13 + i] = u16::from_le_bytes([data[44 + i * 2], data[45 + i * 2]]);
            }
            deleted += DeleteFileW(name.as_ptr());
            if FindNextFileW(find, data.as_mut_ptr()) == 0 {
                break;
            }
        }
        FindClose(find);
        check(found == 7 && deleted == 7, b"a search shows every name to a program that deletes each as it finds it");
        DeleteFileW(w!("STARTTST\\file.txt").as_ptr());
        RemoveDirectoryW(w!("STARTTST\\Sub").as_ptr());
        check(RemoveDirectoryW(w!("STARTTST").as_ptr()) == 1, b"the test's directory is taken away again");
    }
}

/// If this is a program `starting` started: look at what it was given, and
/// end with a bit for each thing that is wrong.
pub fn child() {
    let line = unsafe { GetCommandLineW() };
    let has = |word: &[u8]| {
        (0..length(line)).any(|i| word.iter().enumerate().all(|(k, &b)| unsafe { line.add(i + k).read() } == b as u16))
    };
    if !has(b" start-child ") {
        return;
    }
    let mut info = NOTHING;
    unsafe { GetStartupInfoW(&mut info) };
    let mut wrong = 0u32;
    let mut must = |bit: u32, ok: bool| if !ok { wrong |= 1 << bit };
    let mut own = [0u16; 300];
    unsafe { GetModuleFileNameW(null_mut(), own.as_mut_ptr(), 300) };
    must(0, info.size == 104 && wide_eq(info.reserved, "") && info.flags == 0 && info.standard.iter().all(|h| h.is_null()));
    must(1, wide_eq(info.desktop, "Winsta0\\Default"));
    if has(b" given ") {
        must(2, ends_with(line, "\"  start-child   given \"x  y\" "));
        must(3, wide_eq(info.title, "a title"));
        must(4, info.numbers == NUMBERS && info.show == 3);
        must(5, info.runtime_bytes == 6 && (0..6).all(|i| unsafe { info.runtime.add(i).read() } == RUNTIME[i]));
        must(6, variable(w!("A").as_ptr(), 9).2[0] == 0x436 && is(variable(w!("ST").as_ptr(), 9), 1, 777, "y"));
        must(7, variable(w!("startTestP").as_ptr(), 9).1 == 203 && variable(w!("PATH").as_ptr(), 0).1 == 203);
        must(8, ends_with(here().end(), "\\STARTTST\\Sub"));
    } else if has(b" narrow") {
        must(2, variable(w!("St").as_ptr(), 9).2[0] == 0xE9);
        must(3, wide_eq(here().end(), "C:\\"));
    } else if has(b" library ") {
        let n = length(line);
        let was = (n - 3..n).fold(0, |a, i| a * 10 + unsafe { line.add(i).read() } as u32 - 48);
        unsafe {
            let (at, is) = a_library();
            must(2, !at.is_null() && is as u32 == was);
            let mut old = 0;
            must(3, VirtualProtect(at as *mut c_void, 1, 0x40, &mut old) == 1 && old == 0x20);
            at.write_volatile(is ^ 0x0F);
            must(4, at.read_volatile() == is ^ 0x0F);
        }
    } else {
        must(2, same(info.title, own.as_ptr()));
        must(3, info.numbers == [0; 7] && info.show == 0 && info.runtime_bytes == 0 && info.runtime.is_null());
        must(4, is(variable(w!("startTestP").as_ptr(), 9), 6, 777, "parent"));
        must(5, GetFileAttributes(w!("STARTTST\\file.txt").as_ptr()));
    }
    unsafe { ExitProcess(wrong) }
}

#[allow(non_snake_case)]
fn GetFileAttributes(path: *const u16) -> bool {
    unsafe { GetFileAttributesW(path) != u32::MAX }
}

pub fn run() {
    environment();
    directory();
    starting();
    a_library_is_everybodys();
    many_threads();
}
