//! The Windows drive, through the real Win32 calls.
//!
//!     WINREAD.EXE <file on C:> <size> <offset> <length> <fnv64 hex>
//!
//! The kernel's check starts this from a directory of its own with a
//! library beside it, and gives it a large file on the read-only Windows
//! drive, the file's size, and a stretch of it with the FNV-1a hash of
//! those bytes (worked out by the kernel through its own reads). This
//! opens the file with `CreateFileA`, asks its size with `GetFileSizeEx`,
//! moves with `SetFilePointerEx` and reads the stretch in one `ReadFile`,
//! however large; then asks for every kind of change - write access,
//! create, delete, make a directory - and expects each refused with
//! ERROR_WRITE_PROTECT, as Windows refuses them on a write-protected
//! volume. Then the library search: `BESIDE.DLL` exists only beside this
//! program, and a library loaded by full path, and `SetDllDirectoryW`
//! read back.
//!
//! Every check prints one line. It ends with 0 when every one passed, or
//! 100 plus the number of the first that did not.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
    fn GetCommandLineA() -> *const u8;
    fn CreateFileA(name: *const u8, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn ReadFile(handle: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetFileSizeEx(handle: Handle, size: *mut i64) -> i32;
    fn SetFilePointerEx(handle: Handle, distance: i64, new: *mut i64, method: u32) -> i32;
    fn DeleteFileA(name: *const u8) -> i32;
    fn CreateDirectoryA(name: *const u8, security: *mut c_void) -> i32;
    fn GetFileAttributesA(name: *const u8) -> u32;
    fn GetFileAttributesExA(name: *const u8, level: u32, into: *mut u32) -> i32;
    fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn SetDllDirectoryW(dir: *const u16) -> i32;
    fn GetDllDirectoryW(room: u32, into: *mut u16) -> u32;
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const ERROR_WRITE_PROTECT: u32 = 19;
const FILE_ATTRIBUTE_READONLY: u32 = 1;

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
    say(b"winread: panicked\n");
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

struct Checks {
    count: u32,
    first_bad: u32,
}

impl Checks {
    fn check(&mut self, what: &str, ok: bool, got: u64, expected: u64) {
        self.count += 1;
        if ok {
            say(b"winread: ok ");
            say(what.as_bytes());
            say(b"\n");
        } else {
            if self.first_bad == 0 {
                self.first_bad = self.count;
            }
            say(b"winread: MISMATCH #");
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
}

fn invalid(h: Handle) -> bool {
    h as isize == -1 || h.is_null()
}

/// The command line's words, split at spaces - nothing here has a space.
fn words(line: *const u8, into: &mut [&'static [u8]; 8]) -> usize {
    let mut n = 0;
    let mut i = 0usize;
    unsafe {
        loop {
            while line.add(i).read() == b' ' {
                i += 1;
            }
            if line.add(i).read() == 0 || n == into.len() {
                break;
            }
            let start = i;
            while !matches!(line.add(i).read(), 0 | b' ') {
                i += 1;
            }
            into[n] = core::slice::from_raw_parts(line.add(start), i - start);
            n += 1;
        }
    }
    n
}

fn parse(w: &[u8], base: u64) -> u64 {
    let mut v = 0u64;
    for &c in w {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => 0,
        } as u64;
        v = v.wrapping_mul(base).wrapping_add(d);
    }
    v
}

/// A NUL-terminated copy of a word, with `tail` after it.
fn z(word: &[u8], tail: &[u8], into: &mut [u8; 512]) -> *const u8 {
    let n = word.len().min(400);
    into[..n].copy_from_slice(&word[..n]);
    let m = tail.len().min(100);
    into[n..n + m].copy_from_slice(&tail[..m]);
    into[n + m] = 0;
    into.as_ptr()
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A section of a loaded image, from its headers in memory: RVA and size.
unsafe fn section(base: *const u8, name: &[u8]) -> (u32, u32) {
    unsafe {
        let pe = (base.add(0x3C) as *const u32).read_unaligned() as usize;
        let count = (base.add(pe + 6) as *const u16).read_unaligned() as usize;
        let optional = (base.add(pe + 20) as *const u16).read_unaligned() as usize;
        let table = base.add(pe + 24 + optional);
        for i in 0..count {
            let e = table.add(i * 40);
            let mut n = [0u8; 8];
            for k in 0..8 {
                n[k] = e.add(k).read();
            }
            if &n[..name.len()] == name && (name.len() == 8 || n[name.len()] == 0) {
                let size = (e.add(8) as *const u32).read_unaligned();
                let rva = (e.add(12) as *const u32).read_unaligned();
                return (rva, size);
            }
        }
        (0, 0)
    }
}

fn wide(s: &str, into: &mut [u16; 256]) -> *const u16 {
    let mut n = 0;
    for u in s.encode_utf16() {
        into[n] = u;
        n += 1;
    }
    into[n] = 0;
    into.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn start() -> ! {
    let mut c = Checks { count: 0, first_bad: 0 };
    let mut w: [&'static [u8]; 8] = [&[]; 8];
    let n = words(unsafe { GetCommandLineA() }, &mut w);
    if n < 6 {
        say(b"winread: usage: WINREAD.EXE FILE SIZE OFFSET LENGTH FNV64\n");
        unsafe { ExitProcess(2) }
    }
    let (file, size, offset, length, want) =
        (w[1], parse(w[2], 10), parse(w[3], 10), parse(w[4], 10) as usize, parse(w[5], 16));
    // The file's directory, for asking for things in it.
    let dir = &file[..file.iter().rposition(|&b| b == b'\\').unwrap_or(0)];
    let mut b1 = [0u8; 512];
    let mut b2 = [0u8; 512];

    unsafe {
        let h = CreateFileA(z(file, b"", &mut b1), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0, core::ptr::null_mut());
        c.check("CreateFileA opens a file on the Windows drive", !invalid(h), GetLastError() as u64, 0);

        let mut got = 0i64;
        let ok = GetFileSizeEx(h, &mut got) != 0;
        c.check("GetFileSizeEx gives the whole size", ok && got as u64 == size, got as u64, size);

        let mut at = 0i64;
        let ok = SetFilePointerEx(h, offset as i64, &mut at, 0) != 0;
        c.check("SetFilePointerEx moves to an offset", ok && at as u64 == offset, at as u64, offset);

        let buf = VirtualAlloc(core::ptr::null_mut(), length.max(4096), 0x3000, 0x04) as *mut u8;
        let mut read = 0u32;
        let ok = !buf.is_null() && ReadFile(h, buf, length as u32, &mut read, core::ptr::null_mut()) != 0;
        c.check("one ReadFile reads the whole stretch", ok && read as usize == length, read as u64, length as u64);
        let h2 = if ok { fnv(core::slice::from_raw_parts(buf, read as usize)) } else { 0 };
        c.check("and the bytes are the ones the kernel read", h2 == want, h2, want);

        let ok = SetFilePointerEx(h, size as i64 - 10, &mut at, 0) != 0
            && ReadFile(h, buf, 100, &mut read, core::ptr::null_mut()) != 0;
        c.check("a read across the end stops at the end", ok && read == 10, read as u64, 10);
        let ok = ReadFile(h, buf, 100, &mut read, core::ptr::null_mut()) != 0;
        c.check("and a read at the end reads nothing, successfully", ok && read == 0, read as u64, 0);
        CloseHandle(h);

        SetLastError(0);
        let h = CreateFileA(z(file, b"", &mut b1), GENERIC_WRITE, 0, core::ptr::null_mut(), OPEN_EXISTING, 0, core::ptr::null_mut());
        c.refused("opening it for writing is refused write-protected", invalid(h), ERROR_WRITE_PROTECT);
        SetLastError(0);
        let h = CreateFileA(z(dir, b"\\MUNINN-NEW.TXT", &mut b2), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0, core::ptr::null_mut());
        c.refused("creating a file beside it is refused write-protected", invalid(h), ERROR_WRITE_PROTECT);
        SetLastError(0);
        let ok = DeleteFileA(z(file, b"", &mut b1)) != 0;
        c.refused("deleting it is refused write-protected", !ok, ERROR_WRITE_PROTECT);
        SetLastError(0);
        let ok = CreateDirectoryA(z(dir, b"\\MUNINN-DIR", &mut b2), core::ptr::null_mut()) != 0;
        c.refused("making a directory there is refused write-protected", !ok, ERROR_WRITE_PROTECT);

        let a = GetFileAttributesA(z(file, b"", &mut b1));
        c.check("its attributes say read-only", a != u32::MAX && a & FILE_ATTRIBUTE_READONLY != 0, a as u64, 1);
        let mut data = [0u32; 9];
        let ok = GetFileAttributesExA(z(file, b"", &mut b1), 0, data.as_mut_ptr()) != 0;
        let big = (data[7] as u64) << 32 | data[8] as u64;
        let written = (data[6] as u64) << 32 | data[5] as u64;
        c.check("GetFileAttributesExA: the size, and a time it was written", ok && big == size && written != 0, big, size);

        // Only beside this program: found there, or not at all.
        let lib = LoadLibraryA(b"BESIDE.DLL\0".as_ptr());
        c.check("a library beside the program is found", !lib.is_null(), GetLastError() as u64, 0);
        let mut wbuf = [0u16; 256];
        let lib = LoadLibraryW(wide("C:\\MUNINN.DLL", &mut wbuf));
        c.check("LoadLibraryW by full path", !lib.is_null(), GetLastError() as u64, 0);

        let ok = SetDllDirectoryW(wide("C:\\big", &mut wbuf)) != 0;
        let mut back = [0u16; 64];
        let n = GetDllDirectoryW(64, back.as_mut_ptr());
        let want: [u16; 6] = [b'C' as u16, b':' as u16, b'\\' as u16, b'b' as u16, b'i' as u16, b'g' as u16];
        c.check("SetDllDirectoryW, read back", ok && n == 6 && back[..6] == want, n as u64, 6);
        let ok = SetDllDirectoryW(core::ptr::null()) != 0 && GetDllDirectoryW(64, back.as_mut_ptr()) == 0;
        c.check("and cleared", ok, 0, 0);

        // A library larger than the kernel's whole heap, from the Windows
        // drive (tools/mkbigdll.py made it): it can only load if it is
        // read where it lies. Its `.big` section holds word i =
        // i * 2654435761, checked here at every millionth word and at the
        // ends, in the program's own memory.
        if GetFileAttributesA(b"C:\\big\\huge.dll\0".as_ptr()) != u32::MAX {
            let lib = LoadLibraryW(wide("C:\\big\\huge.dll", &mut wbuf)) as *const u8;
            c.check("a library larger than the kernel heap loads", !lib.is_null(), GetLastError() as u64, 0);
            if !lib.is_null() {
                let (rva, size) = section(lib, b".big");
                c.check("its large section is there, 300 MiB or more", size >= 300 << 20, size as u64, 300 << 20);
                let words = size as usize / 4;
                let at = lib.add(rva as usize) as *const u32;
                let mut bad = 0u64;
                let mut i = 0usize;
                while i < words {
                    if at.add(i).read_unaligned() != (i as u32).wrapping_mul(2654435761) {
                        bad += 1;
                    }
                    i += if i + 1_000_003 < words { 1_000_003 } else { (words - i).max(2) - 1 };
                }
                let last = words.saturating_sub(1);
                if words > 0 && at.add(last).read_unaligned() != (last as u32).wrapping_mul(2654435761) {
                    bad += 1;
                }
                c.check("and every word checked is the one the file holds", words > 0 && bad == 0, bad, 0);
            }
        }
    }

    if c.first_bad == 0 {
        say(b"winread: all ");
        number(c.count as u64);
        say(b" checks passed\n");
        unsafe { ExitProcess(0) }
    }
    say(b"winread: ");
    number(c.count as u64);
    say(b" checks, the first not to pass was #");
    number(c.first_bad as u64);
    say(b"\n");
    unsafe { ExitProcess(100 + c.first_bad.min(150)) }
}
