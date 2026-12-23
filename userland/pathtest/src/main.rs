//! Long, deep and non-ASCII paths, through the real Win32 calls.
//!
//! A Unity game's install tree is the shape this tests: four
//! directories down, names sixty characters long, a full path well past
//! MAX_PATH. kernel32 used to take 64 bytes of ASCII and the kernel 64
//! bytes of anything, so none of it could be named.
//!
//! In a `\\?\` path over 400 characters long, through four directories
//! whose names hold `é`, `ß` and `Ł`, this makes a file with a 200-
//! character name, writes it, finds it by listing and by a pattern in
//! another case, opens and reads it under another case, renames it to a
//! different 200-character name, and deletes it and every directory -
//! checking along the way the errors Windows gives for a name that is
//! too long, a path that is too long without the prefix, a directory
//! that is not there, and a name that is taken. Then the narrow calls,
//! with a name in code page 437, and the conversions they rest on.
//!
//! Every check prints one line. The program ends with 0 when every one
//! passed, or 100 plus the number of the first that did not.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn GetACP() -> u32;
    fn SetLastError(code: u32);
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn CreateFileA(name: *const u8, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(handle: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn DeleteFileA(name: *const u8) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFileAttributesA(name: *const u8) -> u32;
    fn GetFileAttributesExW(name: *const u16, level: u32, into: *mut u32) -> i32;
    fn FindFirstFileW(pattern: *const u16, into: *mut FindDataW) -> Handle;
    fn FindNextFileW(handle: Handle, into: *mut FindDataW) -> i32;
    fn FindFirstFileA(pattern: *const u8, into: *mut FindData) -> Handle;
    fn FindClose(handle: Handle) -> i32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, part: *mut *mut u16) -> u32;
    fn MultiByteToWideChar(cp: u32, flags: u32, narrow: *const u8, n: i32, wide: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(cp: u32, flags: u32, wide: *const u16, n: i32, narrow: *mut u8, room: i32,
                           default: *const u8, used: *mut i32) -> i32;
}

#[repr(C)]
struct FindDataW {
    attributes: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u16; 260],
    alternate: [u16; 14],
}

#[repr(C)]
struct FindData {
    attributes: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u8; 260],
    alternate: [u8; 14],
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const INVALID: u32 = u32::MAX;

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

/// The stack probe the compiler calls before a frame over a page, which
/// this program's paths make: it touches each page of the new frame in
/// turn, top down, so a stack that grows on touch grows in order. `rax`
/// is the frame's size, and every register but the flags comes back as
/// it went in.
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
    say(b"pathtest: panicked\n");
    unsafe { ExitProcess(99) }
}

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written, core::ptr::null_mut());
    }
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

/// A wide path being built, NUL-terminated whenever it is handed over.
struct Wide {
    buf: [u16; 2048],
    n: usize,
}

impl Wide {
    fn new() -> Self {
        Wide { buf: [0; 2048], n: 0 }
    }
    fn of(s: &str) -> Self {
        let mut w = Wide::new();
        w.push(s);
        w
    }
    fn push(&mut self, s: &str) -> &mut Self {
        for u in s.encode_utf16() {
            self.buf[self.n] = u;
            self.n += 1;
        }
        self.buf[self.n] = 0;
        self
    }
    fn push_units(&mut self, units: &[u16]) -> &mut Self {
        for &u in units {
            self.buf[self.n] = u;
            self.n += 1;
        }
        self.buf[self.n] = 0;
        self
    }
    fn join(&self, part: &[u16]) -> Wide {
        let mut w = Wide::new();
        w.push_units(self.units()).push("\\").push_units(part);
        w
    }
    fn units(&self) -> &[u16] {
        &self.buf[..self.n]
    }
    fn z(&self) -> *const u16 {
        self.buf.as_ptr()
    }
}

/// The checks, numbered as they run.
struct Checks {
    count: u32,
    first_bad: u32,
}

impl Checks {
    fn check(&mut self, what: &str, ok: bool, got: u64, expected: u64) {
        self.count += 1;
        if ok {
            say(b"pathtest: ok ");
            say(what.as_bytes());
            say(b"\n");
        } else {
            if self.first_bad == 0 {
                self.first_bad = self.count;
            }
            say(b"pathtest: MISMATCH #");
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
}

fn invalid(h: Handle) -> bool {
    h as isize == -1 || h.is_null()
}

/// A name of exactly `units` UTF-16 units: `head`, then digits, then
/// `tail`.
fn long_name(head: &str, tail: &str, units: usize) -> Wide {
    let mut w = Wide::of(head);
    let tail_units = tail.encode_utf16().count();
    let mut d = 0u8;
    while w.n + tail_units < units {
        w.push_units(&[(b'0' + d) as u16]);
        d = (d + 1) % 10;
    }
    w.push(tail);
    w
}

/// Upper case the way Windows compares FAT names: everything that has a
/// single upper-case letter, and `ß` left alone, which has none.
fn upper(w: &Wide) -> Wide {
    let mut out = Wide::new();
    for c in char::decode_utf16(w.units().iter().copied()) {
        let c = c.unwrap_or('?');
        let up = if c == 'ß' { c } else { c.to_uppercase().next().unwrap_or(c) };
        let mut pair = [0u16; 2];
        out.push_units(up.encode_utf16(&mut pair));
    }
    out
}

const TOP: &str = "Pathtest \u{e9} \u{df} \u{141} - Muninn";
const DIRS: [&str; 4] = [
    "Monsters and Memories_Data, a directory with a long name \u{e9}",
    "StreamingAssets and a second directory, also long - Stra\u{df}e",
    "aa StandaloneWindows64 and a third one - \u{141}\u{f3}d\u{17a} and more",
    "il2cpp_data Metadata, the fourth directory down the long path",
];
const CONTENT: &[u8] = b"read back through a path over four hundred characters long\n";

/// Takes away anything a run that died part way left behind.
fn tidy(top: &Wide, file: &Wide, renamed: &Wide) {
    let mut levels: [Wide; 5] = [Wide::new(), Wide::new(), Wide::new(), Wide::new(), Wide::new()];
    levels[0].push_units(top.units());
    for i in 0..4 {
        let part = Wide::of(DIRS[i]);
        levels[i + 1] = levels[i].join(part.units());
    }
    unsafe {
        DeleteFileW(levels[4].join(file.units()).z());
        DeleteFileW(levels[4].join(renamed.units()).z());
        for i in (0..5).rev() {
            RemoveDirectoryW(levels[i].z());
        }
        DeleteFileA(b"Pathtest \x82t\xe1 ansi.txt\0".as_ptr());
        DeleteFileA(b"Pathtest \xe9t\xdf ansi.txt\0".as_ptr());
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let mut c = Checks { count: 0, first_bad: 0 };

    let mut top = Wide::of("\\\\?\\C:\\");
    top.push(TOP);
    let file = long_name("Global-Metadata \u{e9} \u{df} \u{141} ", ".dat", 200);
    let renamed = long_name("Renamed \u{c9}\u{df}\u{141} ", ".bin", 200);
    tidy(&top, &file, &renamed);

    // ---- directories, four deep ----
    let mut dirs: [Wide; 5] = [Wide::new(), Wide::new(), Wide::new(), Wide::new(), Wide::new()];
    dirs[0].push_units(top.units());
    unsafe {
        c.worked("CreateDirectoryW of the top directory", CreateDirectoryW(dirs[0].z(), core::ptr::null_mut()) != 0);
        for i in 0..4 {
            let part = Wide::of(DIRS[i]);
            dirs[i + 1] = dirs[i].join(part.units());
            c.worked("CreateDirectoryW of a long-named directory inside it",
                     CreateDirectoryW(dirs[i + 1].z(), core::ptr::null_mut()) != 0);
        }
        SetLastError(0);
        c.refused("CreateDirectoryW of one that is there: ERROR_ALREADY_EXISTS",
                  CreateDirectoryW(dirs[2].z(), core::ptr::null_mut()) == 0, 183);
        c.check("GetFileAttributesW says the deepest is a directory",
                GetFileAttributesW(dirs[4].z()) == 0x10, GetFileAttributesW(dirs[4].z()) as u64, 0x10);
    }

    // ---- the file ----
    let path = dirs[4].join(file.units());
    c.check("the file's full path is past MAX_PATH", path.n > 400, path.n as u64, 401);
    unsafe {
        let h = CreateFileW(path.z(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_NEW, 0x80, core::ptr::null_mut());
        c.worked("CreateFileW makes a 200-character name four directories down", !invalid(h));
        let mut put = 0u32;
        let wrote = WriteFile(h, CONTENT.as_ptr(), CONTENT.len() as u32, &mut put, core::ptr::null_mut());
        c.check("WriteFile into it", wrote != 0 && put == CONTENT.len() as u32, put as u64, CONTENT.len() as u64);
        c.worked("CloseHandle on it", CloseHandle(h) != 0);

        let again = CreateFileW(path.z(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_NEW, 0x80, core::ptr::null_mut());
        c.refused("CreateFileW CREATE_NEW over it: ERROR_FILE_EXISTS", invalid(again), 80);

        // A file, which is any answer without the directory bit: Windows
        // says ARCHIVE for a new one, this system NORMAL.
        let a = GetFileAttributesW(path.z());
        c.check("GetFileAttributesW says it is a file", a != INVALID && a & 0x10 == 0, a as u64, 0x80);
        let mut data = [0u32; 9];
        let ok = GetFileAttributesExW(path.z(), 0, data.as_mut_ptr());
        c.check("GetFileAttributesExW gives its size", ok != 0 && data[8] == CONTENT.len() as u32,
                data[8] as u64, CONTENT.len() as u64);
    }

    // ---- the errors Windows gives ----
    unsafe {
        // The same file without the prefix: over MAX_PATH.
        let mut plain = Wide::of("C:\\");
        plain.push_units(&path.units()[7..]);
        SetLastError(0);
        c.refused("unprefixed, the same path is too long: ERROR_PATH_NOT_FOUND",
                  GetFileAttributesW(plain.z()) == INVALID, 3);
        // An unprefixed directory over 248, which CreateDirectory keeps
        // twelve characters below MAX_PATH for.
        let mut deep = Wide::of("C:\\");
        deep.push_units(&dirs[4].units()[7..]);
        c.refused("unprefixed CreateDirectoryW past MAX_PATH: ERROR_PATH_NOT_FOUND",
                  CreateDirectoryW(deep.z(), core::ptr::null_mut()) == 0, 3);
        // Between 248 and 260, which CreateDirectory keeps for an 8.3
        // name inside the directory it makes.
        let mut between = Wide::of("C:\\");
        between.push(TOP).push("\\");
        let fill = long_name("z", "", 250 - between.n);
        between.push_units(fill.units());
        let made = CreateDirectoryW(between.z(), core::ptr::null_mut()) != 0;
        c.refused("unprefixed CreateDirectoryW of 250: ERROR_FILENAME_EXCED_RANGE", !made, 206);
        if made {
            RemoveDirectoryW(between.z());
        }
        // A name of 256.
        let huge = long_name("x", "", 256);
        let h = CreateFileW(dirs[4].join(huge.units()).z(), GENERIC_WRITE, 0, core::ptr::null_mut(),
                            CREATE_NEW, 0x80, core::ptr::null_mut());
        c.refused("a 256-character name: ERROR_INVALID_NAME", invalid(h), 123);
        // And 255 is fine: made and gone again.
        let most = long_name("y", "", 255);
        let p255 = dirs[4].join(most.units());
        let h = CreateFileW(p255.z(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_NEW, 0x80, core::ptr::null_mut());
        c.worked("a 255-character name is made", !invalid(h));
        CloseHandle(h);
        c.worked("and deleted", DeleteFileW(p255.z()) != 0);
        // A directory that is not there, and a file that is not.
        let mut nowhere = dirs[4].join(Wide::of("no such directory").units());
        nowhere = nowhere.join(Wide::of("x.txt").units());
        c.refused("a file in a missing directory: ERROR_PATH_NOT_FOUND",
                  GetFileAttributesW(nowhere.z()) == INVALID, 3);
        let h = CreateFileW(nowhere.z(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0x80, core::ptr::null_mut());
        c.refused("creating one there: ERROR_PATH_NOT_FOUND", invalid(h), 3);
        let absent = dirs[4].join(Wide::of("absent.txt").units());
        c.refused("a missing file: ERROR_FILE_NOT_FOUND", GetFileAttributesW(absent.z()) == INVALID, 2);
        c.refused("a character no name may hold: ERROR_INVALID_NAME",
                  GetFileAttributesW(dirs[4].join(Wide::of("a|b").units()).z()) == INVALID, 123);
    }

    // ---- finding it ----
    unsafe {
        let mut found: FindDataW = core::mem::zeroed();
        let h = FindFirstFileW(dirs[4].join(Wide::of("*").units()).z(), &mut found);
        c.worked("FindFirstFileW over the deepest directory", !invalid(h));
        // Windows lists `.` and `..` first; this system leaves them out.
        // Either way they are not what is being looked for.
        let dots = |f: &FindDataW| f.name[0] == b'.' as u16
            && (f.name[1] == 0 || (f.name[1] == b'.' as u16 && f.name[2] == 0));
        while dots(&found) && FindNextFileW(h, &mut found) != 0 {}
        let n = found.name.iter().position(|&u| u == 0).unwrap_or(260);
        c.check("it lists the 200-character name exactly", &found.name[..n] == file.units(), n as u64, 200);
        c.check("with its size", found.size_low == CONTENT.len() as u32, found.size_low as u64, CONTENT.len() as u64);
        let alias = found.alternate.iter().position(|&u| u == 0).unwrap_or(14);
        c.check("and an 8.3 alias", alias > 0 && alias <= 12, alias as u64, 12);
        c.refused("and nothing else: ERROR_NO_MORE_FILES", FindNextFileW(h, &mut found) == 0, 18);
        FindClose(h);

        // By a pattern in another case.
        let mut pattern = upper(&Wide::of("global-metadata \u{e9} \u{df} \u{142}"));
        pattern.push("*.DAT");
        let mut found: FindDataW = core::mem::zeroed();
        let h = FindFirstFileW(dirs[4].join(pattern.units()).z(), &mut found);
        c.worked("FindFirstFileW finds it by a pattern in upper case", !invalid(h));
        let n = found.name.iter().position(|&u| u == 0).unwrap_or(260);
        c.check("under its own name", &found.name[..n] == file.units(), n as u64, 200);
        FindClose(h);
        let h = FindFirstFileW(dirs[4].join(Wide::of("*.txt").units()).z(), &mut found);
        c.refused("a pattern that matches nothing: ERROR_FILE_NOT_FOUND", invalid(h), 2);
    }

    // ---- reading it under another case ----
    unsafe {
        let mut shouting = dirs[0].clone_units();
        for i in 0..4 {
            shouting = shouting.join(upper(&Wide::of(DIRS[i])).units());
        }
        shouting = shouting.join(upper(&file).units());
        let h = CreateFileW(shouting.z(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0, core::ptr::null_mut());
        c.worked("CreateFileW opens it with every name upper-cased", !invalid(h));
        let mut buf = [0u8; 128];
        let mut got = 0u32;
        let ok = ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut got, core::ptr::null_mut());
        c.check("ReadFile gives back what was written",
                ok != 0 && &buf[..got as usize] == CONTENT, got as u64, CONTENT.len() as u64);
        CloseHandle(h);
    }

    // ---- renaming it ----
    let moved = dirs[4].join(renamed.units());
    unsafe {
        c.worked("MoveFileExW renames it to another 200-character name", MoveFileExW(path.z(), moved.z(), 0) != 0);
        c.refused("the old name is gone: ERROR_FILE_NOT_FOUND", GetFileAttributesW(path.z()) == INVALID, 2);
        let mut data = [0u32; 9];
        let ok = GetFileAttributesExW(moved.z(), 0, data.as_mut_ptr());
        c.check("the new name has the contents' size", ok != 0 && data[8] == CONTENT.len() as u32,
                data[8] as u64, CONTENT.len() as u64);
        // Onto a name that is taken, without leave to replace it.
        let h = CreateFileW(path.z(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_NEW, 0x80, core::ptr::null_mut());
        CloseHandle(h);
        c.refused("MoveFileExW onto a taken name: ERROR_ALREADY_EXISTS", MoveFileExW(moved.z(), path.z(), 0) == 0, 183);
        c.worked("MoveFileExW onto it with MOVEFILE_REPLACE_EXISTING", MoveFileExW(moved.z(), path.z(), 1) != 0);
        let mut data = [0u32; 9];
        GetFileAttributesExW(path.z(), 0, data.as_mut_ptr());
        c.check("and it is the renamed file that is there", data[8] == CONTENT.len() as u32,
                data[8] as u64, CONTENT.len() as u64);
    }

    // ---- deleting everything ----
    unsafe {
        c.refused("RemoveDirectoryW of one with a file in it: ERROR_DIR_NOT_EMPTY",
                  RemoveDirectoryW(dirs[4].z()) == 0, 145);
        c.worked("DeleteFileW of the file", DeleteFileW(path.z()) != 0);
        c.refused("DeleteFileW again: ERROR_FILE_NOT_FOUND", DeleteFileW(path.z()) == 0, 2);
        for i in (0..5).rev() {
            c.worked("RemoveDirectoryW, deepest first", RemoveDirectoryW(dirs[i].z()) != 0);
        }
        c.refused("the top is gone: ERROR_FILE_NOT_FOUND", GetFileAttributesW(dirs[0].z()) == INVALID, 2);
    }

    // ---- the narrow calls, in code page 437 ----
    unsafe {
        // 0x82 is é and 0xE1 is ß in code page 437, which is this
        // system's; on a Western Windows, 1252, they are 0xE9 and 0xDF.
        let cp437 = GetACP() == 437;
        let narrow: &[u8] = if cp437 { b"Pathtest \x82t\xe1 ansi.txt\0" } else { b"Pathtest \xe9t\xdf ansi.txt\0" };
        let h = CreateFileA(narrow.as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0x80, core::ptr::null_mut());
        c.worked("CreateFileA with a code page 437 name", !invalid(h));
        let mut put = 0u32;
        WriteFile(h, b"ansi\n".as_ptr(), 5, &mut put, core::ptr::null_mut());
        CloseHandle(h);
        let wide = Wide::of("Pathtest \u{e9}t\u{df} ansi.txt");
        let a = GetFileAttributesW(wide.z());
        c.check("GetFileAttributesW finds it by its UTF-16 name", a != INVALID && a & 0x10 == 0, a as u64, 0x80);
        let mut found: FindData = core::mem::zeroed();
        let h = FindFirstFileA(b"pathtest*ANSI.TXT\0".as_ptr(), &mut found);
        c.worked("FindFirstFileA finds it", !invalid(h));
        let n = found.name.iter().position(|&b| b == 0).unwrap_or(260);
        c.check("and gives the name back in code page 437", &found.name[..n] == &narrow[..narrow.len() - 1],
                n as u64, (narrow.len() - 1) as u64);
        FindClose(h);
        c.worked("DeleteFileA removes it", DeleteFileA(narrow.as_ptr()) != 0);
        // A narrow name is held to what a wide one is: past MAX_PATH it
        // is too long unprefixed, and with the prefix it is only a path
        // to a directory that is not there.
        let mut long = [b'a'; 300];
        long[..7].copy_from_slice(b"\\\\?\\C:\\");
        long[200] = b'\\';
        long[299] = 0;
        c.refused("a narrow \\\\?\\ name past MAX_PATH reaches the filesystem: ERROR_PATH_NOT_FOUND",
                  GetFileAttributesA(long.as_ptr()) == INVALID, 3);
        long[..7].copy_from_slice(b"C:\\aaaa");
        c.refused("unprefixed, past MAX_PATH: ERROR_PATH_NOT_FOUND",
                  GetFileAttributesA(long.as_ptr()) == INVALID, 3);
    }

    // ---- full paths and conversions ----
    unsafe {
        let name = Wide::of("C:\\a\\..\\b\\.\\c.txt");
        let mut out = [0u16; 64];
        let mut part: *mut u16 = core::ptr::null_mut();
        let n = GetFullPathNameW(name.z(), out.len() as u32, out.as_mut_ptr(), &mut part);
        let want = Wide::of("C:\\b\\c.txt");
        c.check("GetFullPathNameW rewrites . and ..", n as usize == want.n && &out[..want.n] == want.units(),
                n as u64, want.n as u64);
        c.check("and points at the last part", part == out.as_mut_ptr().add(5),
                (part as usize).wrapping_sub(out.as_ptr() as usize) as u64 / 2, 5);
        // At least the room it needs: Windows asks for a little more than
        // the rewritten path, measuring before it rewrites.
        let n = GetFullPathNameW(name.z(), 4, out.as_mut_ptr(), &mut part);
        c.check("and asks for the room it needs", n as usize > want.n, n as u64, (want.n + 1) as u64);

        let mut w = [0u16; 4];
        let n = MultiByteToWideChar(65001, 0, "\u{141}\u{e9}".as_ptr(), 4, w.as_mut_ptr(), 4);
        c.check("MultiByteToWideChar from UTF-8", n == 2 && w[0] == 0x141 && w[1] == 0xE9, w[0] as u64, 0x141);
        let mut b = [0u8; 4];
        let mut used = 0i32;
        let n = WideCharToMultiByte(0, 0, [0xE9u16, 0x141].as_ptr(), 2, b.as_mut_ptr(), 4, core::ptr::null(), &mut used);
        let e = if GetACP() == 437 { 0x82 } else { 0xE9 };
        // What stands in for `Ł`, which neither code page has, is left
        // alone: Windows picks a look-alike, this system a `?`.
        let _ = used;
        c.check("WideCharToMultiByte to the ANSI code page", n == 2 && b[0] == e, b[0] as u64, e as u64);
    }

    if c.first_bad == 0 {
        say(b"pathtest: all ");
        number(c.count as u64);
        say(b" checks passed\n");
        unsafe { ExitProcess(0) }
    }
    say(b"pathtest: ");
    number(c.count as u64);
    say(b" checks, the first not to pass was #");
    number(c.first_bad as u64);
    say(b"\n");
    unsafe { ExitProcess(100 + c.first_bad.min(150)) }
}

trait CloneUnits {
    fn clone_units(&self) -> Wide;
}

impl CloneUnits for Wide {
    fn clone_units(&self) -> Wide {
        let mut w = Wide::new();
        w.push_units(self.units());
        w
    }
}
