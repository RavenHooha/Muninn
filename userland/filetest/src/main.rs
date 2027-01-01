//! Writable files, through the real Win32 calls, checked byte for byte.
//!
//! Every way a Windows program changes a file, against the answers
//! Windows gives: one handle that reads and writes, writes at the
//! position and past the end, overlapped writes and reads at offsets,
//! `SetEndOfFile` cutting and growing, `FlushFileBuffers`, the share
//! modes - a second open refused with ERROR_SHARING_VIOLATION when the
//! first did not share what it asks for, a delete or a rename refused
//! while a handle does not share delete, a delete while it does that
//! waits for the last close - every disposition, delete-on-close both
//! ways, append-only handles, a settings file saved by writing a new copy
//! and renaming it over the old one (`MoveFileExW` and `ReplaceFileW`), a
//! file mapping whose view writes back to the file, a fifty-megabyte file
//! written in 64 KiB pieces at shuffled offsets and then hashed, and a
//! Unity player's log: opened the way its C runtime opens it, a few
//! hundred lines appended through two handles with flushes between,
//! closed, opened again and appended to - under each spelling of
//! `-logFile` a player is given, and down a new `AppData` tree.
//!
//! With `stick` on its command line - the laptop, where the volume is
//! the stick the machine booted from - the large file is four megabytes
//! rather than fifty and nothing else changes.
//!
//! Every check prints one line. The program ends with 0 when every one
//! passed, or 100 plus the number of the first that did not.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

type Progress = unsafe extern "system" fn(total: i64, transferred: i64, stream_size: i64, stream_done: i64,
                                          stream: u32, reason: u32, source: Handle, dest: Handle,
                                          data: *mut c_void) -> u32;
type Copy2Routine = unsafe extern "system" fn(message: *const u8, context: *mut c_void) -> u32;

/// COPYFILE2_EXTENDED_PARAMETERS.
#[repr(C)]
struct Copy2Params {
    size: u32,
    flags: u32,
    cancel: *const i32,
    routine: Option<Copy2Routine>,
    context: *mut c_void,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn GetCommandLineA() -> *const u8;
    fn GetTickCount64() -> u64;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(handle: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut Overlapped) -> i32;
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32,
                 overlapped: *mut Overlapped) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn SetFilePointerEx(handle: Handle, distance: i64, new: *mut i64, method: u32) -> i32;
    fn SetEndOfFile(handle: Handle) -> i32;
    fn GetFileSizeEx(handle: Handle, size: *mut i64) -> i32;
    fn GetFileType(handle: Handle) -> u32;
    fn FlushFileBuffers(handle: Handle) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn ReplaceFileW(replaced: *const u16, replacement: *const u16, backup: *const u16, flags: u32,
                    exclude: *mut c_void, reserved: *mut c_void) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32;
    fn CopyFileExW(from: *const u16, to: *const u16, progress: Option<Progress>, data: *mut c_void,
                   cancel: *const i32, flags: u32) -> i32;
    fn CopyFile2(from: *const u16, to: *const u16, params: *const Copy2Params) -> i32;
    fn GetLongPathNameW(short: *const u16, long: *mut u16, room: u32) -> u32;
    fn DeleteVolumeMountPointW(point: *const u16) -> i32;
    fn OutputDebugStringA(text: *const u8);
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn Sleep(ms: u32);
    fn CreateProcessA(name: *const u8, line: *mut u8, process_security: *mut c_void, thread_security: *mut c_void,
                      inherit: i32, flags: u32, environment: *mut c_void, directory: *const u8,
                      startup: *mut u8, info: *mut Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CreateThread(security: *mut c_void, stack: usize, start: extern "win64" fn(*mut c_void) -> u32,
                    argument: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFileAttributesExW(name: *const u16, level: u32, into: *mut u32) -> i32;
    fn DuplicateHandle(source_process: Handle, source: Handle, target_process: Handle, target: *mut Handle,
                       access: u32, inherit: i32, options: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn SetFileInformationByHandle(file: Handle, class: u32, info: *const c_void, length: u32) -> i32;
    fn CreateFileMappingW(file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32,
                          name: *const u16) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut u8;
    fn FlushViewOfFile(at: *const c_void, bytes: usize) -> i32;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_APPEND_DATA: u32 = 0x4;
const DELETE: u32 = 0x1_0000;
const SYNCHRONIZE: u32 = 0x10_0000;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const SHARE_DELETE: u32 = 4;
const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;
const NORMAL: u32 = 0x80;
const FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
const BEGIN: u32 = 0;
const CURRENT: u32 = 1;
const END: u32 = 2;
const MOVEFILE_REPLACE_EXISTING: u32 = 1;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_WRITE: u32 = 0x02;
const INVALID_ATTRIBUTES: u32 = u32::MAX;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_WRITE_PROTECT: u32 = 19;
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_HANDLE_EOF: u32 = 38;
const ERROR_FILE_EXISTS: u32 = 80;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NEGATIVE_SEEK: u32 = 131;
const ERROR_ALREADY_EXISTS: u32 = 183;

// ---- what a program with no runtime has to bring --------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    let mut i = 0;
    while i < n {
        unsafe { d.add(i).write_volatile(value as u8) };
        i += 1;
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    let mut i = 0;
    while i < n {
        unsafe { d.add(i).write_volatile(s.add(i).read_volatile()) };
        i += 1;
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    if (d as usize) < (s as usize) {
        let mut i = 0;
        while i < n {
            unsafe { d.add(i).write_volatile(s.add(i).read_volatile()) };
            i += 1;
        }
    } else {
        let mut i = n;
        while i > 0 {
            i -= 1;
            unsafe { d.add(i).write_volatile(s.add(i).read_volatile()) };
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    let mut i = 0;
    while i < n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    unsafe { memcmp(a, b, n) }
}

/// The stack probe, as in pathtest: each page of a new frame touched in
/// turn, top down.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __chkstk() {
    core::arch::naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]",
        "2:",
        "cmp rax, 0x1000",
        "jb 3f",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "jmp 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    );
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"filetest: panicked\n");
    unsafe { ExitProcess(99) }
}

/// Who is speaking: the main run, or one of the processes the isolation
/// check starts, so the boot log says which.
static mut WHO: &[u8] = b"filetest";
/// Whether to speak through the debug log rather than standard output -
/// for the child whose standard output is the file it was handed.
static mut TO_LOG: bool = false;
static mut LINE: [u8; 600] = [0; 600];
static mut LINE_AT: usize = 0;

fn say(text: &[u8]) {
    unsafe {
        if TO_LOG {
            let line = &mut *(&raw mut LINE);
            for &b in text {
                if b == b'\n' || LINE_AT == line.len() - 1 {
                    line[LINE_AT] = 0;
                    OutputDebugStringA(line.as_ptr());
                    LINE_AT = 0;
                } else {
                    line[LINE_AT] = b;
                    LINE_AT += 1;
                }
            }
            return;
        }
        let mut written = 0u32;
        WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
    }
}

fn who() -> &'static [u8] {
    unsafe { WHO }
}

fn number(mut v: u64) {
    let mut d = [0u8; 20];
    let mut k = d.len();
    loop {
        k -= 1;
        d[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(&d[k..]);
}

/// A wide string, NUL-terminated.
struct W {
    buf: [u16; 300],
}

impl W {
    fn of(s: &str) -> W {
        let mut w = W { buf: [0; 300] };
        for (i, u) in s.encode_utf16().enumerate() {
            w.buf[i] = u;
        }
        w
    }
    fn z(&self) -> *const u16 {
        self.buf.as_ptr()
    }
}

// ---- checks ---------------------------------------------------------

struct Checks {
    count: u32,
    first_bad: u32,
}

impl Checks {
    fn check(&mut self, what: &str, ok: bool, got: u64, expected: u64) {
        self.count += 1;
        if ok {
            say(who());
            say(b": ok ");
            say(what.as_bytes());
            say(b"\n");
        } else {
            if self.first_bad == 0 {
                self.first_bad = self.count;
            }
            say(who());
            say(b": MISMATCH #");
            number(self.count as u64);
            say(b" ");
            say(what.as_bytes());
            say(b": got ");
            number(got);
            say(b", expected ");
            number(expected);
            say(b"\n");
        }
    }
    /// A call that must fail, with this error.
    fn refused(&mut self, what: &str, failed: bool, error: u32) {
        let got = unsafe { GetLastError() };
        self.check(what, failed && got == error, if failed { got as u64 } else { 0 }, error as u64);
    }
    /// A call that must succeed.
    fn worked(&mut self, what: &str, ok: bool) {
        let got = unsafe { GetLastError() };
        self.check(what, ok, got as u64, 0);
    }
    /// Two numbers that must be equal.
    fn equal(&mut self, what: &str, got: u64, expected: u64) {
        self.check(what, got == expected, got, expected);
    }
}

fn invalid(h: Handle) -> bool {
    h as isize == -1 || h.is_null()
}

fn open(name: &str, access: u32, share: u32, disposition: u32, flags: u32) -> Handle {
    let w = W::of(name);
    unsafe { CreateFileW(w.z(), access, share, core::ptr::null_mut(), disposition, flags, core::ptr::null_mut()) }
}

fn write(h: Handle, bytes: &[u8]) -> bool {
    let mut n = 0u32;
    unsafe { WriteFile(h, bytes.as_ptr(), bytes.len() as u32, &mut n, core::ptr::null_mut()) != 0 && n as usize == bytes.len() }
}

fn read(h: Handle, into: &mut [u8]) -> Option<usize> {
    let mut n = 0u32;
    if unsafe { ReadFile(h, into.as_mut_ptr(), into.len() as u32, &mut n, core::ptr::null_mut()) } == 0 {
        return None;
    }
    Some(n as usize)
}

fn seek(h: Handle, to: i64, from: u32) -> Option<i64> {
    let mut at = 0i64;
    (unsafe { SetFilePointerEx(h, to, &mut at, from) } != 0).then_some(at)
}

fn size(h: Handle) -> u64 {
    let mut n = 0i64;
    if unsafe { GetFileSizeEx(h, &mut n) } == 0 {
        return u64::MAX;
    }
    n as u64
}

fn close(h: Handle) {
    unsafe { CloseHandle(h) };
}

fn exists(name: &str) -> bool {
    let w = W::of(name);
    unsafe { GetFileAttributesW(w.z()) != INVALID_ATTRIBUTES }
}

fn delete(name: &str) -> bool {
    let w = W::of(name);
    unsafe { DeleteFileW(w.z()) != 0 }
}

fn mkdir(name: &str) -> bool {
    let w = W::of(name);
    unsafe { CreateDirectoryW(w.z(), core::ptr::null_mut()) != 0 }
}

fn rmdir(name: &str) -> bool {
    let w = W::of(name);
    unsafe { RemoveDirectoryW(w.z()) != 0 }
}

fn rename(from: &str, to: &str, flags: u32) -> bool {
    let (a, b) = (W::of(from), W::of(to));
    unsafe { MoveFileExW(a.z(), b.z(), flags) != 0 }
}

/// A whole file's bytes into `into`; how many, or None.
fn slurp(name: &str, into: &mut [u8]) -> Option<usize> {
    let h = open(name, GENERIC_READ, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    if invalid(h) {
        return None;
    }
    let mut total = 0;
    loop {
        match read(h, &mut into[total..]) {
            Some(0) => break,
            Some(n) => total += n,
            None => {
                close(h);
                return None;
            }
        }
        if total == into.len() {
            break;
        }
    }
    close(h);
    Some(total)
}

/// A file made with exactly these bytes.
fn make(name: &str, bytes: &[u8]) -> bool {
    let h = open(name, GENERIC_WRITE, 0, CREATE_ALWAYS, NORMAL);
    if invalid(h) {
        return false;
    }
    let ok = write(h, bytes);
    close(h);
    ok
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

/// FNV-1a, 64 bits.
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}
const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;

/// Xorshift: the same bytes every run.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const DIR: &str = "\\FILETEST";

// Big buffers, out of the stack's way.
const PIECE: usize = 64 * 1024;
static mut PIECE_BUF: [u8; PIECE] = [0; PIECE];
static mut BIG: [u8; 256 * 1024] = [0; 256 * 1024];
static mut WANT: [u8; 64 * 1024] = [0; 64 * 1024];
static mut ORDER: [u16; 1024] = [0; 1024];

fn piece_buf() -> &'static mut [u8; PIECE] {
    unsafe { &mut *(&raw mut PIECE_BUF) }
}
fn big() -> &'static mut [u8; 256 * 1024] {
    unsafe { &mut *(&raw mut BIG) }
}
fn want() -> &'static mut [u8; 64 * 1024] {
    unsafe { &mut *(&raw mut WANT) }
}

/// Takes away anything a run that died part way left behind.
fn tidy() {
    for f in ["a.bin", "share.bin", "disp.bin", "doc.bin", "doc2.bin", "append.bin", "settings.json",
              "settings.json.tmp", "settings.json.new", "settings.json.bak", "renamed.bin", "moving.bin",
              "map.bin", "large.bin", "Player.log", "copy.bin", "ov.bin", "through.bin",
              "source.bin", "copied.bin", "Long file name for the alias test.txt"] {
        let mut path = [0u8; 64];
        let n = join(&mut path, DIR, f);
        delete(core::str::from_utf8(&path[..n]).unwrap_or(""));
    }
    for f in ["\\FTLOG1.TXT", "\\FTLOG2.TXT", "\\FTLOG3.TXT", "\\FTLOG4.TXT",
              "\\AppData\\LocalLow\\Muninn FileTest\\Player Logs\\Player.log"] {
        delete(f);
    }
    rmdir("\\AppData\\LocalLow\\Muninn FileTest\\Player Logs");
    rmdir("\\AppData\\LocalLow\\Muninn FileTest");
    rmdir(DIR);
}

fn join(into: &mut [u8], dir: &str, name: &str) -> usize {
    let mut n = 0;
    for &b in dir.as_bytes().iter().chain(b"\\").chain(name.as_bytes()) {
        into[n] = b;
        n += 1;
    }
    n
}

/// `DIR\name`, as a `&str` living in `buf`.
fn at<'a>(buf: &'a mut [u8; 96], name: &str) -> &'a str {
    let n = join(buf, DIR, name);
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let mut c = Checks { count: 0, first_bad: 0 };
    // The isolation check's three processes, by what they were told.
    if command_line_has(b" probe ") {
        unsafe { WHO = b"filetest-probe" };
        probe(&mut c);
        finish(&c);
    }
    if command_line_has(b" inherited") {
        unsafe {
            WHO = b"filetest-inherited";
            TO_LOG = true;
        }
        inherited(&mut c);
        finish(&c);
    }
    if command_line_has(b" isolation") {
        unsafe { WHO = b"filetest-isolation" };
        isolation(&mut c);
        finish(&c);
    }
    // A program stopped while one of its threads is in the middle of a
    // long write, and what is found afterwards (`late`, below).
    if command_line_has(b" latecheck") {
        late_check();
    }
    if command_line_has(b" late") {
        late();
    }
    let stick = command_line_has(b"stick");

    tidy();
    c.worked("the test directory is made", mkdir(DIR));

    one_handle_reads_and_writes(&mut c);
    overlapped(&mut c);
    access(&mut c);
    sharing(&mut c);
    dispositions(&mut c);
    deleting(&mut c);
    appending(&mut c);
    saving_settings(&mut c);
    copying(&mut c);
    long_names(&mut c);
    mapping(&mut c);
    unity_log(&mut c);
    log_paths(&mut c);
    read_only_volume(&mut c);
    large_file(&mut c, if stick { 64 } else { 800 });

    tidy();
    c.check("the test directory is gone", !exists(DIR), 1, 0);
    finish(&c)
}

/// The file `late`'s thread writes, held by it and shared with nobody.
const LATE: &str = "\\LATE.BIN";

/// A thread that writes six megabytes and asks for them to be on the
/// medium, which on a slow stick is some seconds inside the kernel.
extern "win64" fn late_writer(_: *mut c_void) -> u32 {
    let h = open(LATE, GENERIC_WRITE, 0, CREATE_ALWAYS, 0);
    if invalid(h) {
        say(b"filetest: late: the file could not be made\n");
        return 1;
    }
    let piece = [0x5Au8; 65536];
    for _ in 0..96 {
        if !write(h, &piece) {
            say(b"filetest: late: a write was refused\n");
            return 1;
        }
    }
    say(b"filetest: late: six megabytes written, now asked to be on the medium\n");
    unsafe { FlushFileBuffers(h) };
    say(b"filetest: late: they are on the medium\n");
    loop {
        unsafe { Sleep(1000) };
    }
}

/// Meant to be stopped from outside (`limit`) while its second thread is
/// inside that flush: the first thread leaves at once, the second not
/// until the stick has taken the write, and what the program held - the
/// file, open and shared with nobody - has to be let go of all the same,
/// when it has. It used to be kept for good.
fn late() -> ! {
    let t = unsafe { CreateThread(core::ptr::null_mut(), 0, late_writer, core::ptr::null_mut(), 0, core::ptr::null_mut()) };
    if t.is_null() {
        say(b"filetest: late: no thread\n");
        unsafe { ExitProcess(1) };
    }
    say(b"filetest: late: a thread writes and flushes; waiting to be stopped\n");
    loop {
        unsafe { Sleep(1000) };
    }
}

/// After `late` was stopped: the file opens again, shared with nobody,
/// which it does not while the stopped program still holds it - and it
/// holds it until its thread is out of the write. Asked once a second
/// for half a minute, and how long it took is said.
fn late_check() -> ! {
    let mut why = 0;
    for second in 0..30u64 {
        let h = open(LATE, GENERIC_WRITE, 0, OPEN_EXISTING, 0);
        if !invalid(h) {
            close(h);
            delete(LATE);
            say(b"filetest: latecheck: the file the stopped program held opens again, shared with nobody, after ");
            number(second);
            say(b" s\n");
            unsafe { ExitProcess(0) };
        }
        why = unsafe { GetLastError() };
        unsafe { Sleep(1000) };
    }
    say(b"filetest: latecheck: WRONG - the file the stopped program held does not open in half a minute: error ");
    number(why as u64);
    say(b"\n");
    unsafe { ExitProcess(1) }
}

fn finish(c: &Checks) -> ! {
    if c.first_bad == 0 {
        say(who());
        say(b": all ");
        number(c.count as u64);
        say(b" checks passed\n");
        unsafe { ExitProcess(0) }
    }
    say(who());
    say(b": ");
    number(c.count as u64);
    say(b" checks, the first not to pass was #");
    number(c.first_bad as u64);
    say(b"\n");
    unsafe { ExitProcess(100 + c.first_bad.min(150)) }
}

// ---- one process's handles are its own ----------------------------------------
//
// Started by the boot check as `FILETEST.EXE isolation`. It opens a file
// and starts `FILETEST.EXE probe N` with N the number of its handle: the
// probe tries every file call on that number and must be refused each
// time with ERROR_INVALID_HANDLE, because the number names nothing in
// the probe's own table - and the file must be as it was afterwards.
// Then it opens another file, hands it to `FILETEST.EXE inherited` as
// standard output, and exits at once; the child waits until it has
// gone, writes through the handle it was given, and checks the file.

const ISO_DIR: &str = "\\FTISO";

fn number_in_line() -> u64 {
    let line = unsafe { GetCommandLineA() };
    let mut n = 0;
    while unsafe { *line.add(n) } != 0 && n < 1024 {
        n += 1;
    }
    let all = unsafe { core::slice::from_raw_parts(line, n) };
    let mut v = 0u64;
    let mut end = all.len();
    while end > 0 && all[end - 1] == b' ' {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && all[start - 1].is_ascii_digit() {
        start -= 1;
    }
    for &d in &all[start..end] {
        v = v * 10 + (d - b'0') as u64;
    }
    v
}

/// Starts this program again with `tail` on its command line, with `out`
/// as its standard output and error if it is given. The process handle,
/// or null.
fn start_again(tail: &[u8], out: Handle) -> Handle {
    let mut line = [0u8; 96];
    let head = b"FILETEST.EXE ";
    line[..head.len()].copy_from_slice(head);
    line[head.len()..head.len() + tail.len()].copy_from_slice(tail);
    let mut startup = [0u8; 104];
    startup[0..4].copy_from_slice(&104u32.to_le_bytes());
    if !out.is_null() {
        startup[60..64].copy_from_slice(&0x100u32.to_le_bytes()); // STARTF_USESTDHANDLES
        // A handle goes over because it is marked for it.
        unsafe { SetHandleInformation(out, 1, 1) };
        startup[88..96].copy_from_slice(&(out as u64).to_le_bytes());
        startup[96..104].copy_from_slice(&(out as u64).to_le_bytes());
    }
    let mut info: [Handle; 3] = [core::ptr::null_mut(); 3];
    let ok = unsafe {
        CreateProcessA(b"FILETEST.EXE\0".as_ptr(), line.as_mut_ptr(), core::ptr::null_mut(), core::ptr::null_mut(),
                       1, 0, core::ptr::null_mut(), core::ptr::null(), startup.as_mut_ptr(), info.as_mut_ptr())
    } != 0;
    if ok { info[0] } else { core::ptr::null_mut() }
}

fn isolation(c: &mut Checks) {
    mkdir(ISO_DIR);
    let secret = "\\FTISO\\secret.bin";
    c.worked("a file only this process has open", make(secret, b"secret data\n"));
    let h = open(secret, GENERIC_READ | GENERIC_WRITE, SHARE_READ | SHARE_WRITE, OPEN_EXISTING, 0);
    c.worked("opened to read and write", !invalid(h));
    // The number, on the probe's command line.
    let mut tail = [0u8; 32];
    let p = b"probe ";
    tail[..p.len()].copy_from_slice(p);
    let mut k = p.len();
    let mut digits = [0u8; 20];
    let mut d = digits.len();
    let mut v = h as u64;
    loop {
        d -= 1;
        digits[d] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &b in &digits[d..] {
        tail[k] = b;
        k += 1;
    }
    let child = start_again(&tail[..k], core::ptr::null_mut());
    c.worked("the probe started", !child.is_null());
    let waited = unsafe { WaitForSingleObject(child, 60_000) } == 0;
    let mut code = u32::MAX;
    unsafe { GetExitCodeProcess(child, &mut code) };
    c.check("every call on this process's number was refused in the probe", waited && code == 0, code as u64, 0);
    close(child);
    c.equal("the file is the size it was", size(h), 12);
    c.equal("this handle's position did not move", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 0);
    let mut b = [0u8; 32];
    let n = read(h, &mut b).unwrap_or(0);
    c.check("and it holds what it held", same(&b[..n], b"secret data\n"), n as u64, 12);
    c.worked("the handle still works here", write(h, b"x"));
    close(h);
    delete(secret);
    // Handed to a child, which outlives this process.
    let given = "\\FTISO\\inherit.bin";
    let g = open(given, GENERIC_READ | GENERIC_WRITE, SHARE_READ | SHARE_WRITE, CREATE_ALWAYS, NORMAL);
    c.worked("a file to hand to a child", !invalid(g) && write(g, b"parent\r\n"));
    let child = start_again(b"inherited", g);
    c.worked("the child started with it as standard output", !child.is_null());
    say(b"filetest-isolation: leaving before the child writes\n");
}

fn probe(c: &mut Checks) {
    let h = number_in_line() as usize as Handle;
    let mut b = [0u8; 16];
    c.refused("ReadFile on another process's handle number", read(h, &mut b).is_none(), 6);
    c.refused("WriteFile on it", !write(h, b"overwritten"), 6);
    c.refused("SetFilePointerEx on it", seek(h, 0, END).is_none(), 6);
    c.refused("SetEndOfFile on it", unsafe { SetEndOfFile(h) } == 0, 6);
    c.refused("FlushFileBuffers on it", unsafe { FlushFileBuffers(h) } == 0, 6);
    let mut n = 0i64;
    c.refused("GetFileSizeEx on it", unsafe { GetFileSizeEx(h, &mut n) } == 0, 6);
    let yes: u8 = 1;
    c.refused("delete-on-close set on it",
              unsafe { SetFileInformationByHandle(h, 4, &yes as *const u8 as *const c_void, 1) } == 0, 6);
    let mut dup: Handle = core::ptr::null_mut();
    c.refused("DuplicateHandle of it",
              unsafe { DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &mut dup, 0, 0, 2) } == 0, 6);
    c.refused("CloseHandle of it", unsafe { CloseHandle(h) } == 0, 6);
}

fn inherited(c: &mut Checks) {
    // Long enough for the parent to have exited and closed everything
    // it held.
    unsafe { Sleep(2000) };
    let out = unsafe { GetStdHandle(-11i32 as u32) };
    c.worked("written through the handle the parent handed over, after it exited",
             write(out, b"child, after the parent exited\r\n"));
    close(out);
    let mut b = [0u8; 64];
    let n = slurp("\\FTISO\\inherit.bin", &mut b).unwrap_or(0);
    c.check("the file holds both", same(&b[..n], b"parent\r\nchild, after the parent exited\r\n"), n as u64, 40);
    delete("\\FTISO\\inherit.bin");
    c.worked("cleaned up", rmdir(ISO_DIR));
}

fn command_line_has(word: &[u8]) -> bool {
    let line = unsafe { GetCommandLineA() };
    let mut n = 0;
    while unsafe { *line.add(n) } != 0 && n < 1024 {
        n += 1;
    }
    let all = unsafe { core::slice::from_raw_parts(line, n) };
    all.windows(word.len()).any(|w| w.eq_ignore_ascii_case(word))
}

// ---- one handle ------------------------------------------------------

fn one_handle_reads_and_writes(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "a.bin");
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, CREATE_NEW, NORMAL);
    c.worked("CREATE_NEW, read and write, one handle", !invalid(h));
    c.equal("a new file's last error is 0", unsafe { GetLastError() } as u64, 0);
    c.worked("written at the start", write(h, b"hello world"));
    c.equal("the position is past what was written", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 11);
    c.equal("back to the start", seek(h, 0, BEGIN).unwrap_or(-1) as u64, 0);
    let mut b = [0u8; 64];
    let n = read(h, &mut b).unwrap_or(0);
    c.check("read back through the same handle", same(&b[..n], b"hello world"), n as u64, 11);
    seek(h, 6, BEGIN);
    c.worked("written in the middle", write(h, b"WORLD"));
    seek(h, 0, BEGIN);
    let n = read(h, &mut b).unwrap_or(0);
    c.check("the middle replaced, the rest kept", same(&b[..n], b"hello WORLD"), n as u64, 11);
    c.equal("the size has not changed", size(h), 11);
    // Past the end: the gap reads as zeroes.
    c.equal("a seek past the end is allowed", seek(h, 20, BEGIN).unwrap_or(-1) as u64, 20);
    c.equal("and the size is still what it was", size(h), 11);
    c.worked("written past the end", write(h, b"X"));
    c.equal("the file grew to the end of the write", size(h), 21);
    seek(h, 0, BEGIN);
    let n = read(h, &mut b).unwrap_or(0);
    let mut expect = [0u8; 21];
    expect[..11].copy_from_slice(b"hello WORLD");
    expect[20] = b'X';
    c.check("the gap is zeroes", same(&b[..n], &expect), n as u64, 21);
    // A read at the end is a successful read of nothing.
    let at_end = read(h, &mut b);
    c.check("a read at the end reads nothing and succeeds", at_end == Some(0), at_end.unwrap_or(99) as u64, 0);
    // Cut.
    seek(h, 5, BEGIN);
    c.worked("SetEndOfFile at 5", unsafe { SetEndOfFile(h) } != 0);
    c.equal("the file is 5 bytes", size(h), 5);
    c.equal("the position stays where it was", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 5);
    c.worked("written at the new end", write(h, b"!"));
    seek(h, 0, BEGIN);
    let n = read(h, &mut b).unwrap_or(0);
    c.check("cut and written: hello!", same(&b[..n], b"hello!"), n as u64, 6);
    // Grown.
    seek(h, 10_000, BEGIN);
    c.worked("SetEndOfFile at 10000", unsafe { SetEndOfFile(h) } != 0);
    c.equal("the file is 10000 bytes", size(h), 10_000);
    seek(h, 0, BEGIN);
    let all = big();
    let n = read(h, &mut all[..]).unwrap_or(0);
    let zeroes = all[6..10_000].iter().all(|&x| x == 0);
    c.check("grown with zeroes after the old end", n == 10_000 && same(&all[..6], b"hello!") && zeroes,
            n as u64, 10_000);
    // Before the start is ERROR_NEGATIVE_SEEK, and the position stays.
    seek(h, 3, BEGIN);
    let r = seek(h, -4, CURRENT);
    c.refused("a seek before the start", r.is_none(), ERROR_NEGATIVE_SEEK);
    c.equal("and the position did not move", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 3);
    c.worked("flushed", unsafe { FlushFileBuffers(h) } != 0);
    close(h);
    // What the directory says agrees.
    let mut data = [0u32; 9];
    let w = W::of(name);
    let ok = unsafe { GetFileAttributesExW(w.z(), 0, data.as_mut_ptr()) } != 0;
    c.check("GetFileAttributesExW says 10000 bytes", ok && data[8] == 10_000, data[8] as u64, 10_000);
    // A handle opened with FILE_FLAG_WRITE_THROUGH writes as any other.
    let mut p2 = [0u8; 96];
    let through = at(&mut p2, "through.bin");
    let h = open(through, GENERIC_READ | GENERIC_WRITE, 0, CREATE_ALWAYS, FLAG_WRITE_THROUGH);
    c.worked("written through to the medium", !invalid(h) && write(h, b"durable"));
    close(h);
    let n = slurp(through, &mut b).unwrap_or(0);
    c.check("and it reads back", same(&b[..n], b"durable"), n as u64, 7);
    delete(through);
}

// ---- overlapped --------------------------------------------------------

fn overlapped(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "ov.bin");
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, CREATE_ALWAYS, NORMAL);
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 4096, offset_high: 0, event: core::ptr::null_mut() };
    let mut n = 0u32;
    let ok = unsafe { WriteFile(h, b"OV".as_ptr(), 2, &mut n, &mut ov) } != 0;
    c.check("an overlapped write at 4096", ok && n == 2, n as u64, 2);
    c.equal("the OVERLAPPED says done, 2 bytes", (ov.internal as u64) << 32 | ov.internal_high as u64, 2);
    c.equal("the file is 4098 bytes", size(h), 4098);
    // A handle not opened for overlapped I/O moves its position past an
    // overlapped write, as Windows' documentation says.
    c.equal("the position moved past the write", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 4098);
    let mut b = [0u8; 8];
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 4096, offset_high: 0, event: core::ptr::null_mut() };
    let ok = unsafe { ReadFile(h, b.as_mut_ptr(), 8, &mut n, &mut ov) } != 0;
    c.check("an overlapped read at 4096", ok && n == 2 && same(&b[..2], b"OV"), n as u64, 2);
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 9000, offset_high: 0, event: core::ptr::null_mut() };
    let ok = unsafe { ReadFile(h, b.as_mut_ptr(), 8, &mut n, &mut ov) } != 0;
    c.refused("an overlapped read past the end", !ok, ERROR_HANDLE_EOF);
    // All ones is the end of the file.
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: u32::MAX, offset_high: u32::MAX, event: core::ptr::null_mut() };
    let ok = unsafe { WriteFile(h, b"END".as_ptr(), 3, &mut n, &mut ov) } != 0;
    c.check("an overlapped write at all ones appends", ok && size(h) == 4101, size(h), 4101);
    close(h);
    // Opened FILE_FLAG_OVERLAPPED: writes at offsets leave the position alone.
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, OPEN_EXISTING, FLAG_OVERLAPPED);
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 10, offset_high: 0, event: core::ptr::null_mut() };
    let ok = unsafe { WriteFile(h, b"ten".as_ptr(), 3, &mut n, &mut ov) } != 0;
    c.check("an overlapped handle writes at 10", ok && n == 3, n as u64, 3);
    c.equal("and its position stays at 0", seek(h, 0, CURRENT).unwrap_or(-1) as u64, 0);
    close(h);
    let all = big();
    let n = slurp(name, &mut all[..]).unwrap_or(0);
    let good = n == 4101 && same(&all[10..13], b"ten") && same(&all[4096..4098], b"OV") && same(&all[4098..4101], b"END")
        && all[..10].iter().all(|&x| x == 0) && all[13..4096].iter().all(|&x| x == 0);
    c.check("every overlapped write where it was aimed", good, n as u64, 4101);
    delete(name);
}

// ---- access --------------------------------------------------------------

fn access(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "a.bin");
    let h = open(name, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    c.worked("opened for reading only", !invalid(h));
    unsafe { SetLastError(0) };
    c.refused("WriteFile on a handle opened for reading", !write(h, b"no"), ERROR_ACCESS_DENIED);
    seek(h, 2, BEGIN);
    c.refused("SetEndOfFile on a handle opened for reading", unsafe { SetEndOfFile(h) } == 0, ERROR_ACCESS_DENIED);
    c.refused("FlushFileBuffers on a handle opened for reading", unsafe { FlushFileBuffers(h) } == 0, ERROR_ACCESS_DENIED);
    c.equal("and nothing changed", size(h), 10_000);
    close(h);
    let h = open(name, GENERIC_WRITE, SHARE_READ, OPEN_EXISTING, 0);
    let mut b = [0u8; 4];
    c.refused("ReadFile on a handle opened for writing", read(h, &mut b).is_none(), ERROR_ACCESS_DENIED);
    close(h);
    // A mapping that can write needs a handle that can.
    let h = open(name, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    let m = unsafe { CreateFileMappingW(h, core::ptr::null_mut(), PAGE_READWRITE, 0, 0, core::ptr::null()) };
    c.refused("a writable mapping of a file opened for reading", m.is_null(), ERROR_ACCESS_DENIED);
    close(h);
}

// ---- sharing ---------------------------------------------------------------

fn sharing(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "share.bin");
    let mut q = [0u8; 96];
    let other = at(&mut q, "renamed.bin");
    c.worked("a file to share", make(name, b"0123456789"));
    // A writer that shares reading only.
    let h1 = open(name, GENERIC_READ | GENERIC_WRITE, SHARE_READ, OPEN_EXISTING, 0);
    c.worked("opened to write, sharing reading", !invalid(h1));
    let h2 = open(name, GENERIC_READ, SHARE_READ | SHARE_WRITE, OPEN_EXISTING, 0);
    c.worked("a reader that shares writing opens beside it", !invalid(h2));
    let h3 = open(name, GENERIC_WRITE, SHARE_READ | SHARE_WRITE, OPEN_EXISTING, 0);
    c.refused("a second writer is refused", invalid(h3), ERROR_SHARING_VIOLATION);
    let h4 = open(name, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    c.refused("a reader that will not share writing is refused", invalid(h4), ERROR_SHARING_VIOLATION);
    // What one handle writes the other reads at once.
    seek(h1, 2, BEGIN);
    write(h1, b"AB");
    let mut b = [0u8; 16];
    let n = read(h2, &mut b).unwrap_or(0);
    c.check("a write through one handle is read through the other", same(&b[..n], b"01AB456789"), n as u64, 10);
    c.refused("deleting while open without FILE_SHARE_DELETE", !delete(name), ERROR_SHARING_VIOLATION);
    c.refused("renaming while open without FILE_SHARE_DELETE", !rename(name, other, 0), ERROR_SHARING_VIOLATION);
    close(h1);
    close(h2);
    // An exclusive open refuses everything, and is refused while anything
    // is open.
    let h = open(name, GENERIC_READ, 0, OPEN_EXISTING, 0);
    let h5 = open(name, GENERIC_READ, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    c.refused("an exclusive open refuses a reader", invalid(h5), ERROR_SHARING_VIOLATION);
    close(h);
    // Sharing delete: a rename while open, and the handle follows.
    let h = open(name, GENERIC_READ | GENERIC_WRITE, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    c.worked("renamed while open with FILE_SHARE_DELETE", rename(name, other, 0));
    seek(h, 0, END);
    c.worked("written through the handle after the rename", write(h, b"+"));
    close(h);
    let n = slurp(other, &mut b).unwrap_or(0);
    c.check("the write is in the renamed file", same(&b[..n], b"01AB456789+"), n as u64, 11);
    c.check("and the old name is gone", !exists(name), 1, 0);
    // Deleted while open with FILE_SHARE_DELETE: it waits for the close.
    let h = open(other, GENERIC_READ, SHARE_READ | SHARE_DELETE, OPEN_EXISTING, 0);
    c.worked("deleted while open with FILE_SHARE_DELETE", delete(other));
    let again = open(other, GENERIC_READ, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    c.refused("a file waiting to be deleted cannot be opened", invalid(again), ERROR_ACCESS_DENIED);
    let n = read(h, &mut b).unwrap_or(0);
    c.check("the open handle still reads it", same(&b[..n], b"01AB456789+"), n as u64, 11);
    close(h);
    c.check("gone once the last handle closed", !exists(other), 1, 0);
}

// ---- dispositions -----------------------------------------------------------

fn dispositions(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "disp.bin");
    make(name, b"twelve bytes");
    let h = open(name, GENERIC_READ, 0, CREATE_NEW, 0);
    c.refused("CREATE_NEW on a file that is there", invalid(h), ERROR_FILE_EXISTS);
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, OPEN_ALWAYS, 0);
    c.check("OPEN_ALWAYS on a file that is there", !invalid(h) && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS,
            unsafe { GetLastError() } as u64, ERROR_ALREADY_EXISTS as u64);
    c.equal("and keeps what is in it", size(h), 12);
    close(h);
    let h = open(name, GENERIC_WRITE, 0, CREATE_ALWAYS, 0);
    c.check("CREATE_ALWAYS on a file that is there", !invalid(h) && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS,
            unsafe { GetLastError() } as u64, ERROR_ALREADY_EXISTS as u64);
    c.equal("and empties it", size(h), 0);
    write(h, b"again");
    close(h);
    let h = open(name, GENERIC_READ, 0, TRUNCATE_EXISTING, 0);
    c.refused("TRUNCATE_EXISTING without GENERIC_WRITE", invalid(h), ERROR_INVALID_PARAMETER);
    let h = open(name, GENERIC_WRITE, 0, TRUNCATE_EXISTING, 0);
    c.check("TRUNCATE_EXISTING", !invalid(h) && unsafe { GetLastError() } == 0, unsafe { GetLastError() } as u64, 0);
    c.equal("empties it", size(h), 0);
    close(h);
    delete(name);
    let h = open(name, GENERIC_READ, 0, OPEN_EXISTING, 0);
    c.refused("OPEN_EXISTING on nothing", invalid(h), ERROR_FILE_NOT_FOUND);
    let h = open(name, GENERIC_WRITE, 0, TRUNCATE_EXISTING, 0);
    c.refused("TRUNCATE_EXISTING on nothing", invalid(h), ERROR_FILE_NOT_FOUND);
    let h = open("\\FILETEST\\no such directory\\x.bin", GENERIC_WRITE, 0, CREATE_ALWAYS, 0);
    c.refused("CREATE_ALWAYS in a directory that is not there", invalid(h), ERROR_PATH_NOT_FOUND);
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, OPEN_ALWAYS, 0);
    c.check("OPEN_ALWAYS on nothing makes it", !invalid(h) && unsafe { GetLastError() } == 0,
            unsafe { GetLastError() } as u64, 0);
    close(h);
    c.check("and it is there, empty", exists(name), 0, 1);
    delete(name);
    let h = open(DIR, GENERIC_WRITE, SHARE_READ, OPEN_EXISTING, 0);
    c.refused("a directory opened to write", invalid(h), ERROR_ACCESS_DENIED);
}

// ---- deleting -------------------------------------------------------------

fn deleting(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "doc.bin");
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, CREATE_ALWAYS, FLAG_DELETE_ON_CLOSE);
    c.worked("made with FILE_FLAG_DELETE_ON_CLOSE", !invalid(h) && write(h, b"temporary"));
    c.check("there while open", exists(name), 0, 1);
    close(h);
    c.check("gone at the close", !exists(name), 1, 0);
    let mut q = [0u8; 96];
    let name = at(&mut q, "doc2.bin");
    let h = open(name, GENERIC_READ | GENERIC_WRITE | DELETE, 0, CREATE_ALWAYS, 0);
    let yes: u8 = 1;
    c.worked("FileDispositionInfo set on a handle with DELETE",
             unsafe { SetFileInformationByHandle(h, 4, &yes as *const u8 as *const c_void, 1) } != 0);
    close(h);
    c.check("gone at the close", !exists(name), 1, 0);
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, CREATE_ALWAYS, 0);
    c.refused("FileDispositionInfo on a handle without DELETE",
              unsafe { SetFileInformationByHandle(h, 4, &yes as *const u8 as *const c_void, 1) } == 0,
              ERROR_ACCESS_DENIED);
    close(h);
    c.check("and so it stays", exists(name), 0, 1);
    delete(name);
}

// ---- appending --------------------------------------------------------------

fn appending(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "append.bin");
    make(name, b"head");
    let h = open(name, FILE_APPEND_DATA | SYNCHRONIZE, SHARE_READ, OPEN_EXISTING, 0);
    c.worked("opened with FILE_APPEND_DATA alone", !invalid(h));
    seek(h, 0, BEGIN);
    c.worked("written with the position at 0", write(h, b"-tail"));
    close(h);
    let mut b = [0u8; 32];
    let n = slurp(name, &mut b).unwrap_or(0);
    c.check("an append-only handle writes at the end", same(&b[..n], b"head-tail"), n as u64, 9);
    delete(name);
}

// ---- saving a settings file ----------------------------------------------------

fn saving_settings(c: &mut Checks) {
    let mut p = [0u8; 96];
    let settings = at(&mut p, "settings.json");
    let mut q = [0u8; 96];
    let tmp = at(&mut q, "settings.json.tmp");
    let mut r = [0u8; 96];
    let new = at(&mut r, "settings.json.new");
    let mut s = [0u8; 96];
    let backup = at(&mut s, "settings.json.bak");
    make(settings, b"{\"v\":1}");
    make(tmp, b"{\"v\":2,\"longer\":true}");
    c.refused("renamed onto a file without MOVEFILE_REPLACE_EXISTING", !rename(tmp, settings, 0), ERROR_ALREADY_EXISTS);
    // Refused while anything has the old one open, as NTFS refuses it.
    let h = open(settings, GENERIC_READ, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    c.refused("replacing a file that is open", !rename(tmp, settings, MOVEFILE_REPLACE_EXISTING), ERROR_ACCESS_DENIED);
    close(h);
    c.worked("written beside and renamed over it", rename(tmp, settings, MOVEFILE_REPLACE_EXISTING));
    let mut b = [0u8; 64];
    let n = slurp(settings, &mut b).unwrap_or(0);
    c.check("the new contents under the old name", same(&b[..n], b"{\"v\":2,\"longer\":true}"), n as u64, 21);
    c.check("and the temporary name gone", !exists(tmp), 1, 0);
    make(new, b"{\"v\":3}");
    let (a, w, k) = (W::of(settings), W::of(new), W::of(backup));
    let ok = unsafe { ReplaceFileW(a.z(), w.z(), k.z(), 0, core::ptr::null_mut(), core::ptr::null_mut()) } != 0;
    c.worked("ReplaceFileW with a backup", ok);
    let n = slurp(settings, &mut b).unwrap_or(0);
    c.check("the replacement in place", same(&b[..n], b"{\"v\":3}"), n as u64, 7);
    let n = slurp(backup, &mut b).unwrap_or(0);
    c.check("the old one kept as the backup", same(&b[..n], b"{\"v\":2,\"longer\":true}"), n as u64, 21);
    c.check("and the replacement's own name gone", !exists(new), 1, 0);
    // A copy through CopyFileW.
    let mut t = [0u8; 96];
    let copy = at(&mut t, "copy.bin");
    let (a, d) = (W::of(settings), W::of(copy));
    c.worked("CopyFileW", unsafe { CopyFileW(a.z(), d.z(), 1) } != 0);
    let n = slurp(copy, &mut b).unwrap_or(0);
    c.check("the copy holds the same bytes", same(&b[..n], b"{\"v\":3}"), n as u64, 7);
    c.refused("CopyFileW onto a file that is there, asked not to", unsafe { CopyFileW(a.z(), d.z(), 1) } == 0,
              ERROR_FILE_EXISTS);
    delete(settings);
    delete(backup);
    delete(copy);
}

// ---- copying with progress -----------------------------------------------------

/// What a progress routine saw, and what it is to answer.
struct Seen {
    calls: u32,
    switches: u32,
    last_done: i64,
    total: i64,
    /// Answer this on the first chunk.
    first_chunk: u32,
    /// Or set this flag on the first chunk.
    cancel: i32,
    set_flag: bool,
    kinds: [u32; 16],
}

fn seen(first_chunk: u32, set_flag: bool) -> Seen {
    Seen { calls: 0, switches: 0, last_done: 0, total: 0, first_chunk, cancel: 0, set_flag, kinds: [0; 16] }
}

unsafe extern "system" fn progress(total: i64, done: i64, _ss: i64, _sd: i64, _stream: u32, reason: u32,
                                   _source: Handle, _dest: Handle, data: *mut c_void) -> u32 {
    let s = unsafe { &mut *(data as *mut Seen) };
    s.calls += 1;
    s.total = total;
    if reason == 1 {
        s.switches += 1;
        return 0;
    }
    s.last_done = done;
    if s.calls == 2 {
        if s.set_flag {
            s.cancel = 1;
        }
        return s.first_chunk;
    }
    0
}

unsafe extern "system" fn copy2_progress(message: *const u8, context: *mut c_void) -> u32 {
    let s = unsafe { &mut *(context as *mut Seen) };
    let kind = unsafe { (message as *const u32).read_unaligned() };
    if (s.calls as usize) < s.kinds.len() {
        s.kinds[s.calls as usize] = kind;
    }
    s.calls += 1;
    if kind == 2 {
        // CHUNK_FINISHED: the total bytes moved so far, at 8 + 64.
        s.last_done = unsafe { (message.add(72) as *const i64).read_unaligned() };
        s.total = unsafe { (message.add(64) as *const i64).read_unaligned() };
    }
    0
}

fn copying(c: &mut Checks) {
    let mut p = [0u8; 96];
    let source = at(&mut p, "source.bin");
    let mut q = [0u8; 96];
    let dest = at(&mut q, "copied.bin");
    // Two and a half megabytes: three chunks of the copy's megabyte.
    let data = big();
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i * 7 % 253) as u8;
    }
    let h = open(source, GENERIC_WRITE, 0, CREATE_ALWAYS, NORMAL);
    let mut ok = !invalid(h);
    for _ in 0..10 {
        ok &= write(h, &data[..]);
    }
    ok &= write(h, &data[..1000]);
    close(h);
    let total = 10 * data.len() as i64 + 1000;
    c.worked("a 2.5 MB file to copy", ok);
    let (a, d) = (W::of(source), W::of(dest));
    let mut s = seen(0, false);
    let done = unsafe { CopyFileExW(a.z(), d.z(), Some(progress), &mut s as *mut Seen as *mut c_void, &s.cancel, 0) } != 0;
    c.worked("CopyFileExW with a progress routine", done);
    c.equal("told of the stream once and of each of three chunks", s.calls as u64, 4);
    c.equal("the stream switch came first", s.switches as u64, 1);
    c.check("the last chunk says every byte moved", s.last_done == total && s.total == total, s.last_done as u64, total as u64);
    let h = open(dest, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    let mut sum_ok = size(h) == total as u64;
    seek(h, (5 * data.len()) as i64 + 1234, BEGIN);
    let mut b = [0u8; 16];
    sum_ok &= read(h, &mut b) == Some(16) && same(&b, &data[1234..1250]);
    close(h);
    c.check("the copy holds the same bytes", sum_ok, 0, 1);
    let mut s = seen(0, false);
    let again = unsafe { CopyFileExW(a.z(), d.z(), Some(progress), &mut s as *mut Seen as *mut c_void, &s.cancel, 1) } != 0;
    c.refused("copying onto the copy, asked to fail if it exists", !again, ERROR_FILE_EXISTS);
    delete(dest);
    let mut s = seen(1, false);
    let r = unsafe { CopyFileExW(a.z(), d.z(), Some(progress), &mut s as *mut Seen as *mut c_void, &s.cancel, 0) } != 0;
    c.refused("PROGRESS_CANCEL after the first chunk", !r, 1235);
    c.check("and the destination is removed", !exists(dest), 1, 0);
    let mut s = seen(2, false);
    let r = unsafe { CopyFileExW(a.z(), d.z(), Some(progress), &mut s as *mut Seen as *mut c_void, &s.cancel, 0) } != 0;
    c.refused("PROGRESS_STOP after the first chunk", !r, 1235);
    let h = open(dest, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    c.check("and what was copied is kept", !invalid(h) && size(h) == 1024 * 1024, size(h), 1024 * 1024);
    close(h);
    delete(dest);
    let mut s = seen(0, true);
    let r = unsafe { CopyFileExW(a.z(), d.z(), Some(progress), &mut s as *mut Seen as *mut c_void, &s.cancel, 0) } != 0;
    c.refused("the cancel flag set while it copies", !r, 1235);
    c.check("and the destination is removed", !exists(dest), 1, 0);
    // CopyFile2: its messages, and its HRESULT.
    let mut s = seen(0, false);
    let params = Copy2Params { size: 32, flags: 0, cancel: core::ptr::null(), routine: Some(copy2_progress),
                               context: &mut s as *mut Seen as *mut c_void };
    let hr = unsafe { CopyFile2(a.z(), d.z(), &params) };
    c.equal("CopyFile2 says S_OK", hr as u32 as u64, 0);
    c.check("stream started, three chunks, stream finished",
            s.calls == 5 && s.kinds[0] == 3 && s.kinds[1] == 2 && s.kinds[3] == 2 && s.kinds[4] == 4,
            s.calls as u64, 5);
    c.check("its last chunk says every byte moved", s.last_done == total && s.total == total, s.last_done as u64,
            total as u64);
    let params = Copy2Params { size: 32, flags: 1, cancel: core::ptr::null(), routine: None, context: core::ptr::null_mut() };
    let hr = unsafe { CopyFile2(a.z(), d.z(), &params) };
    c.equal("CopyFile2 onto the copy, asked to fail if it exists", hr as u32 as u64, 0x8007_0050);
    // Onto the read-only Windows volume, where there is one.
    let w = W::of("\\data\\small.txt");
    if unsafe { GetFileAttributesW(w.z()) } != INVALID_ATTRIBUTES {
        let t = W::of("\\data\\copied here.bin");
        let r = unsafe { CopyFileExW(a.z(), t.z(), None, core::ptr::null_mut(), core::ptr::null(), 0) } != 0;
        c.refused("copied onto the Windows volume", !r, ERROR_WRITE_PROTECT);
    }
    delete(dest);
    delete(source);
}

// ---- long names ---------------------------------------------------------------

fn long_names(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "Long file name for the alias test.txt");
    make(name, b"x");
    let mut out = [0u16; 300];
    let want = W::of("\\FILETEST\\Long file name for the alias test.txt");
    let want_len = want.buf.iter().position(|&u| u == 0).unwrap_or(0);
    let short = W::of("\\FILETEST\\LONGFI~1.TXT");
    let n = unsafe { GetLongPathNameW(short.z(), out.as_mut_ptr(), 300) };
    c.check("GetLongPathNameW turns an alias into its long name",
            n as usize == want_len && out[..=want_len] == want.buf[..=want_len], n as u64, want_len as u64);
    let short = W::of("C:\\filetest\\longfi~1.txt");
    let want = W::of("C:\\FILETEST\\Long file name for the alias test.txt");
    let n = unsafe { GetLongPathNameW(short.z(), out.as_mut_ptr(), 300) };
    c.check("and with a drive, in any case: the directory's own spelling",
            n as usize == want_len + 2 && out[..=want_len + 2] == want.buf[..=want_len + 2], n as u64, want_len as u64 + 2);
    let n = unsafe { GetLongPathNameW(short.z(), out.as_mut_ptr(), 10) };
    c.equal("too small a buffer: the room it needs, the NUL counted", n as u64, want_len as u64 + 3);
    let missing = W::of("\\FILETEST\\NOSUCH~1.TXT");
    let n = unsafe { GetLongPathNameW(missing.z(), out.as_mut_ptr(), 300) };
    c.refused("GetLongPathNameW on nothing", n == 0, ERROR_FILE_NOT_FOUND);
    delete(name);
    let dir = W::of("\\FILETEST\\");
    c.refused("DeleteVolumeMountPointW on a directory that is not one",
              unsafe { DeleteVolumeMountPointW(dir.z()) } == 0, 4390);
}

// ---- a mapping that writes back -------------------------------------------------

fn mapping(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "map.bin");
    let data = big();
    for (i, b) in data[..128 * 1024].iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    c.worked("a 128 KiB file to map", make(name, &data[..128 * 1024]));
    let h = open(name, GENERIC_READ | GENERIC_WRITE, SHARE_READ | SHARE_WRITE, OPEN_EXISTING, 0);
    let m = unsafe { CreateFileMappingW(h, core::ptr::null_mut(), PAGE_READWRITE, 0, 192 * 1024, core::ptr::null()) };
    c.worked("a writable mapping, larger than the file", !m.is_null());
    c.equal("the file grew to the mapping's size", size(h), 192 * 1024);
    let v = unsafe { MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0) };
    c.worked("a writable view", !v.is_null());
    if v.is_null() {
        close(m);
        close(h);
        return;
    }
    let ok = unsafe { *v.add(1000) == (1000 % 251) as u8 };
    c.check("the view shows the file", ok, 0, 1);
    unsafe { core::ptr::copy_nonoverlapping(b"MAPPED".as_ptr(), v.add(100), 6) };
    c.worked("FlushViewOfFile", unsafe { FlushViewOfFile(v.add(100) as *const c_void, 6) } != 0);
    let mut b = [0u8; 8];
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 100, offset_high: 0, event: core::ptr::null_mut() };
    let mut n = 0u32;
    unsafe { ReadFile(h, b.as_mut_ptr(), 6, &mut n, &mut ov) };
    c.check("the flushed bytes are in the file", same(&b[..6], b"MAPPED"), n as u64, 6);
    unsafe { core::ptr::copy_nonoverlapping(b"TWO".as_ptr(), v.add(150_000), 3) };
    // Closed first, which Windows allows: the view still writes back.
    close(m);
    c.worked("UnmapViewOfFile", unsafe { UnmapViewOfFile(v as *const c_void) } != 0);
    close(h);
    let all = big();
    let n = slurp(name, &mut all[..]).unwrap_or(0);
    let good = n == 192 * 1024 && same(&all[100..106], b"MAPPED") && same(&all[150_000..150_003], b"TWO")
        && all[99] == 99 && all[106] == 106 && all[140_000] == 0;
    c.check("unmapped: every change in the file, the rest as it was", good, n as u64, 192 * 1024);
    delete(name);
}

// ---- a Unity player's log ------------------------------------------------------

/// The open a Unity player's C runtime makes for its log, `_wfsopen` with
/// "w+" (or "a+") and _SH_DENYNO: read and write, sharing reading and
/// writing, then a seek to one byte before the end to look for a Ctrl+Z
/// - which on an empty file must fail with ERROR_NEGATIVE_SEEK, or the
/// runtime gives up and the player exits 127 - and back to the start.
fn unity_open(name: &str, append: bool) -> (Handle, u32, bool) {
    let h = open(name, GENERIC_READ | GENERIC_WRITE, SHARE_READ | SHARE_WRITE,
                 if append { OPEN_ALWAYS } else { CREATE_ALWAYS }, NORMAL);
    let error = unsafe { GetLastError() };
    if invalid(h) {
        return (h, error, false);
    }
    let disk = unsafe { GetFileType(h) } == 1;
    let back = seek(h, -1, END);
    let empty = size(h) == 0;
    let ctrl_z_check = match back {
        None => empty && unsafe { GetLastError() } == ERROR_NEGATIVE_SEEK,
        Some(at) => {
            let mut b = [0u8; 1];
            !empty && at as u64 == size(h) - 1 && read(h, &mut b) == Some(1)
        }
    };
    let rewound = seek(h, 0, BEGIN) == Some(0);
    (h, error, disk && ctrl_z_check && rewound)
}

fn unity_log(c: &mut Checks) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "Player.log");
    let (h, _, ok) = unity_open(name, false);
    c.worked("the log opened as a Unity player's runtime opens it", !invalid(h) && ok);
    if invalid(h) {
        return;
    }
    // Its runtime points standard output at the log with `_dup2`, which
    // is a DuplicateHandle: the same open, the same position.
    let mut dup: Handle = core::ptr::null_mut();
    let duped = unsafe { DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &mut dup, 0, 1, 2) } != 0;
    c.worked("duplicated for standard output", duped && !invalid(dup) && dup != h);
    // A reader beside it, as somebody tailing the log would be.
    let tail = open(name, GENERIC_READ, SHARE_READ | SHARE_WRITE | SHARE_DELETE, OPEN_EXISTING, 0);
    c.worked("read beside the player while it writes", !invalid(tail));
    let expect = want();
    let mut e = 0;
    let mut all_written = true;
    let mut flushes = true;
    for i in 0..400u32 {
        let mut line = [0u8; 64];
        let mut n = 0;
        for &b in b"Line " {
            line[n] = b;
            n += 1;
        }
        let mut d = [0u8; 10];
        let mut k = d.len();
        let mut v = i;
        loop {
            k -= 1;
            d[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for &b in d[k..].iter().chain(b": the player has something to say.\r\n") {
            line[n] = b;
            n += 1;
        }
        let through = if i % 3 == 2 { dup } else { h };
        all_written &= write(through, &line[..n]);
        expect[e..e + n].copy_from_slice(&line[..n]);
        e += n;
        if i % 10 == 9 {
            flushes &= unsafe { FlushFileBuffers(h) } != 0;
        }
    }
    c.worked("four hundred lines appended through both handles", all_written);
    c.worked("flushed every ten lines", flushes);
    c.equal("the shared position is the end", seek(dup, 0, CURRENT).unwrap_or(-1) as u64, e as u64);
    let mut b = [0u8; 64];
    let got = read(tail, &mut b).unwrap_or(0);
    c.check("the reader beside it reads what was written", got == 64 && same(&b, &expect[..64]), got as u64, 64);
    close(tail);
    close(dup);
    close(h);
    // Opened again, as "a+", and appended to.
    let (h, error, ok) = unity_open(name, true);
    c.check("opened again to append, the file already there", !invalid(h) && ok && error == ERROR_ALREADY_EXISTS,
            error as u64, ERROR_ALREADY_EXISTS as u64);
    seek(h, 0, END);
    let more = b"Reopened and appended.\r\n";
    c.worked("appended after reopening", write(h, more));
    unsafe { FlushFileBuffers(h) };
    close(h);
    expect[e..e + more.len()].copy_from_slice(more);
    e += more.len();
    let all = big();
    let n = slurp(name, &mut all[..]).unwrap_or(0);
    c.check("the log holds exactly every line, in order", n == e && same(&all[..n], &expect[..e]), n as u64, e as u64);
    // CREATE_ALWAYS on the next run empties it.
    let (h, error, ok) = unity_open(name, false);
    c.check("the next run's open empties it", !invalid(h) && ok && size(h) == 0 && error == ERROR_ALREADY_EXISTS,
            size(h), 0);
    close(h);
    delete(name);
}

/// `-logFile` as a player is given it, under each spelling: a path from
/// the root with either separator, and with the drive letter, with
/// either. Unity turns `\` into `/` itself before it opens the file.
fn log_paths(c: &mut Checks) {
    let spellings = [("\\FTLOG1.TXT", "\\FTLOG1.TXT"), ("/FTLOG2.TXT", "\\FTLOG2.TXT"),
                     ("C:\\FTLOG3.TXT", "\\FTLOG3.TXT"), ("C:/FTLOG4.TXT", "\\FTLOG4.TXT")];
    for (i, (given, plain)) in spellings.iter().enumerate() {
        let (h, _, ok) = unity_open(given, false);
        let line = [b'l', b'o', b'g', b'1' + i as u8, b'\r', b'\n'];
        let written = !invalid(h) && ok && write(h, &line);
        close(h);
        let mut b = [0u8; 16];
        let n = slurp(plain, &mut b).unwrap_or(0);
        c.check(match i {
            0 => "-logFile \\FTLOG1.TXT",
            1 => "-logFile /FTLOG2.TXT",
            2 => "-logFile C:\\FTLOG3.TXT",
            _ => "-logFile C:/FTLOG4.TXT",
        }, written && same(&b[..n], &line), n as u64, 6);
        delete(plain);
    }
    // Down an AppData tree that is not there yet, made a level at a time
    // the way a player makes it, in mixed spellings.
    let made_appdata = mkdir("C:\\AppData");
    let e = unsafe { GetLastError() };
    c.check("C:\\AppData made or already there", made_appdata || e == ERROR_ALREADY_EXISTS, e as u64, 0);
    let made_locallow = mkdir("C:/AppData/LocalLow");
    let e = unsafe { GetLastError() };
    c.check("C:/AppData/LocalLow made or already there", made_locallow || e == ERROR_ALREADY_EXISTS, e as u64, 0);
    c.worked("\\AppData\\LocalLow\\Muninn FileTest made", mkdir("\\AppData\\LocalLow\\Muninn FileTest"));
    c.worked("\\\\?\\C:\\AppData\\LocalLow\\Muninn FileTest\\Player Logs made",
             mkdir("\\\\?\\C:\\AppData\\LocalLow\\Muninn FileTest\\Player Logs"));
    let again = mkdir("/AppData/LocalLow/Muninn FileTest/Player Logs");
    c.refused("made again", !again, ERROR_ALREADY_EXISTS);
    let (h, _, ok) = unity_open("/AppData/LocalLow/Muninn FileTest/Player Logs/Player.log", false);
    let written = !invalid(h) && ok && write(h, b"deep log\r\n");
    close(h);
    let mut b = [0u8; 16];
    let n = slurp("C:\\AppData\\LocalLow\\Muninn FileTest\\Player Logs\\Player.log", &mut b).unwrap_or(0);
    c.check("-logFile down the new AppData tree", written && same(&b[..n], b"deep log\r\n"), n as u64, 10);
    delete("\\AppData\\LocalLow\\Muninn FileTest\\Player Logs\\Player.log");
    c.worked("the tree taken down", rmdir("\\AppData\\LocalLow\\Muninn FileTest\\Player Logs")
             && rmdir("\\AppData\\LocalLow\\Muninn FileTest"));
    if made_locallow {
        rmdir("\\AppData\\LocalLow");
    }
    if made_appdata {
        rmdir("\\AppData");
    }
}

// ---- the Windows volume stays read-only --------------------------------------

fn read_only_volume(c: &mut Checks) {
    // The emulator's Windows volume has this file; the laptop's does not,
    // and there the checks are left out.
    let name = "\\data\\small.txt";
    let w = W::of(name);
    let attributes = unsafe { GetFileAttributesW(w.z()) };
    if attributes == INVALID_ATTRIBUTES || attributes & 1 == 0 {
        say(b"filetest: no read-only Windows volume here - its checks left out\n");
        return;
    }
    let h = open(name, GENERIC_READ | GENERIC_WRITE, SHARE_READ, OPEN_EXISTING, 0);
    c.refused("the Windows volume opened to write", invalid(h), ERROR_WRITE_PROTECT);
    let h = open(name, GENERIC_WRITE, SHARE_READ, CREATE_ALWAYS, 0);
    c.refused("the Windows volume's file emptied", invalid(h), ERROR_WRITE_PROTECT);
    c.refused("the Windows volume's file deleted", !delete(name), ERROR_WRITE_PROTECT);
    let h = open(name, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    c.worked("the Windows volume's file read", !invalid(h));
    c.refused("written through a handle opened to read it", !write(h, b"x"), ERROR_ACCESS_DENIED);
    c.equal("and still 300 bytes", size(h), 300);
    close(h);
}

// ---- a large file at random offsets ------------------------------------------

/// The bytes of piece `k`, the same every run.
fn fill_piece(k: usize, into: &mut [u8; PIECE]) {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ ((k as u64 + 1) * 0x0100_0000_01B3));
    for chunk in into.chunks_mut(8) {
        let v = r.next().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
}

fn large_file(c: &mut Checks, pieces: usize) {
    let mut p = [0u8; 96];
    let name = at(&mut p, "large.bin");
    let total = (pieces * PIECE) as i64;
    let began = unsafe { GetTickCount64() };
    let h = open(name, GENERIC_READ | GENERIC_WRITE, 0, CREATE_ALWAYS, NORMAL);
    c.worked("a large file made", !invalid(h));
    c.worked("grown to its whole size with SetEndOfFile",
             seek(h, total, BEGIN) == Some(total) && unsafe { SetEndOfFile(h) } != 0);
    c.equal("its size", size(h), total as u64);
    // The pieces in shuffled order.
    let order = unsafe { &mut *(&raw mut ORDER) };
    for (i, o) in order[..pieces].iter_mut().enumerate() {
        *o = i as u16;
    }
    let mut r = Rng(12345);
    for i in (1..pieces).rev() {
        let j = (r.next() % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    let buf = piece_buf();
    let mut ok = true;
    for &k in &order[..pieces] {
        fill_piece(k as usize, buf);
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: (k as usize * PIECE) as u32,
                                  offset_high: ((k as usize * PIECE) as u64 >> 32) as u32, event: core::ptr::null_mut() };
        let mut n = 0u32;
        ok &= unsafe { WriteFile(h, buf.as_ptr(), PIECE as u32, &mut n, &mut ov) } != 0 && n as usize == PIECE;
        if !ok {
            break;
        }
    }
    c.worked("every 64 KiB piece written at its offset, in shuffled order", ok);
    c.equal("the size is still the whole", size(h), total as u64);
    c.worked("flushed", unsafe { FlushFileBuffers(h) } != 0);
    close(h);
    let wrote = unsafe { GetTickCount64() } - began;
    // The hash it should have, and the hash it has, read in order.
    let mut expected = FNV_START;
    for k in 0..pieces {
        fill_piece(k, buf);
        expected = fnv(expected, &buf[..]);
    }
    let h = open(name, GENERIC_READ, SHARE_READ, OPEN_EXISTING, 0);
    let all = big();
    let mut got = FNV_START;
    let mut seen = 0u64;
    loop {
        match read(h, &mut all[..]) {
            Some(0) | None => break,
            Some(n) => {
                got = fnv(got, &all[..n]);
                seen += n as u64;
            }
        }
    }
    close(h);
    c.equal("read back whole", seen, total as u64);
    c.check("its hash is the hash of the pieces in order", got == expected, got, expected);
    say(b"filetest: the large file was ");
    number(total as u64 >> 20);
    say(b" MiB, written in ");
    number(wrote);
    say(b" ms, read back in ");
    number(unsafe { GetTickCount64() } - began - wrote);
    say(b" ms\n");
    c.worked("deleted", delete(name));
}
