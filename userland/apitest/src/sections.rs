//! What a handle on shared memory allows: to whom it was given, for what,
//! and what it says of itself. Every answer expected here is the one
//! Windows 11 gave when this was run there.

use crate::{last_error, section, set_last_error, w, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileMappingW(file: Handle, security: *const Attributes, protect: u32, high: u32, low: u32,
                          name: *const u16) -> Handle;
    fn CreateFileMappingA(file: Handle, security: *const Attributes, protect: u32, high: u32, low: u32,
                          name: *const u8) -> Handle;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut u8;
    fn UnmapViewOfFile(at: *const u8) -> i32;
    fn DuplicateHandle(from: Handle, h: Handle, to: Handle, out: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetModuleHandleW(name: *const u16) -> *const u8;
    fn GetProcAddress(module: *const u8, name: *const u8) -> *const u8;
    fn VirtualQuery(at: *const u8, into: *mut Region, room: usize) -> usize;
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQuerySection(h: Handle, class: u32, into: *mut Basic, room: usize, needed: *mut usize) -> i32;
    fn NtMapViewOfSection(h: Handle, process: Handle, base: *mut *mut u8, zero_bits: usize, commit: usize,
                          offset: *mut i64, size: *mut usize, inherit: u32, kind: u32, protect: u32) -> i32;
    fn NtUnmapViewOfSection(process: Handle, at: *const u8) -> i32;
}

#[repr(C)]
struct Attributes { size: u32, descriptor: *const Descriptor, inherit: i32 }

/// A SECURITY_DESCRIPTOR with its parts elsewhere.
#[repr(C)]
struct Descriptor { revision: u8, zero: u8, control: u16, owner: usize, group: usize, sacl: usize, dacl: *const Acl }

/// An access list with nothing in it.
#[repr(C, align(4))]
struct Acl { revision: u8, zero: u8, size: u16, count: u16, zero2: u16 }

#[repr(C)]
#[derive(Clone, Copy)]
struct Basic { base: usize, attributes: u32, pad: u32, size: u64, past: [u64; 5] }

const PAGING: Handle = usize::MAX as Handle;
const COPY: u32 = 1;
const WRITE: u32 = 2;
const READ: u32 = 4;
const EXECUTE: u32 = 0x20;
const ALL: u32 = 0xF_001F;
const SAME_ACCESS: u32 = 2;

fn check(what: &[u8], ok: bool) { crate::check(ok, what); }
fn check_val(what: &[u8], ok: bool, got: u64) { crate::check_val(ok, what, got); }

fn make(protect: u32, bytes: u32) -> Handle {
    unsafe { CreateFileMappingW(PAGING, null(), protect, 0, bytes, null()) }
}

/// The error a view ends in, or 0.
fn view(h: Handle, access: u32) -> u32 {
    set_last_error(0);
    unsafe {
        let at = MapViewOfFile(h, access, 0, 0, 0);
        if at.is_null() { last_error() } else { UnmapViewOfFile(at); 0 }
    }
}

fn views(h: Handle, expected: [u32; 5]) -> (bool, u64) {
    let got = [COPY, WRITE, READ, EXECUTE, ALL].map(|a| view(h, a));
    (got == expected, got.iter().fold(0, |v, &e| v << 8 | e as u64))
}

/// A duplicate, or the error.
fn again(h: Handle, access: u32, options: u32) -> Result<Handle, u32> {
    let mut out = null_mut();
    set_last_error(0);
    unsafe {
        let me = GetCurrentProcess();
        if DuplicateHandle(me, h, me, &mut out, access, 0, options) != 0 { Ok(out) } else { Err(last_error()) }
    }
}

fn query(h: Handle, class: u32, room: usize) -> (u32, Basic, usize) {
    let mut b = Basic { base: 9, attributes: 9, pad: 9, size: 9, past: [0; 5] };
    let mut n = 77;
    let status = unsafe { NtQuerySection(h, class, &mut b, room, &mut n) };
    (status as u32, b, n)
}

pub fn run() {
    section(b"sections: what a handle on shared memory allows\n");
    views_by_protection();
    duplicates();
    descriptors();
    names();
    questions();
    mapped_by_ntdll();
    read_by_hand();
}

fn views_by_protection() {
    for (what, protect, expected) in [
        (&b"PAGE_READWRITE: every view, to run being only to read"[..], 4, [0, 0, 0, 0, 0]),
        (b"PAGE_READONLY: none that writes, ERROR_ACCESS_DENIED", 2, [0, 5, 0, 0, 5]),
        (b"PAGE_WRITECOPY: the same", 8, [0, 5, 0, 0, 5]),
        (b"PAGE_EXECUTE_READWRITE: every view", 0x40, [0, 0, 0, 0, 0]),
    ] {
        let h = make(protect, 100);
        let (ok, got) = views(h, expected);
        check_val(what, ok, got);
        unsafe { CloseHandle(h) };
    }
    let (plain, runs) = (make(4, 100), make(0x20, 100));
    check(b"to read and run: only of one made to run", view(plain, READ | EXECUTE) == 5 && view(runs, READ | EXECUTE) == 0);
    check(b"  and that one is not to be written", view(runs, WRITE | EXECUTE) == 5);
    unsafe { CloseHandle(plain); CloseHandle(runs) };
}

fn duplicates() {
    let h = make(4, 100);
    let of = |what: &[u8], access: u32, expected: [u32; 5]| {
        let d = again(h, access, 0).unwrap_or(null_mut());
        let (ok, got) = views(d, expected);
        check_val(what, ok, got);
        unsafe { CloseHandle(d) };
    };
    of(b"DuplicateHandle for FILE_MAP_READ: reads and copies only", READ, [0, 5, 0, 0, 5]);
    of(b"  for GENERIC_READ too", 0x8000_0000, [0, 5, 0, 0, 5]);
    of(b"  for FILE_MAP_WRITE: writes only", WRITE, [5, 0, 5, 5, 0]);
    of(b"  for SECTION_QUERY: no view at all", 1, [5, 5, 5, 5, 5]);
    of(b"  for GENERIC_ALL: every view", 0x1000_0000, [0, 0, 0, 0, 0]);
    let read = again(h, READ, 0).unwrap_or(null_mut());
    let same = again(read, 0, SAME_ACCESS).unwrap_or(null_mut());
    check(b"DUPLICATE_SAME_ACCESS of one that reads: reads", view(same, READ) == 0 && view(same, WRITE) == 5);
    let more = again(read, READ | WRITE, 0).unwrap_or(null_mut());
    check(b"asked to write of one that reads: allowed, with no descriptor against it", view(more, WRITE) == 0);
    unsafe { for h in [more, same, read, h] { CloseHandle(h); } }
}

fn descriptors() {
    let empty = Acl { revision: 2, zero: 0, size: 8, count: 0, zero2: 0 };
    let closed = Descriptor { revision: 1, zero: 0, control: 4, owner: 0, group: 0, sacl: 0, dacl: &empty };
    let open = Descriptor { revision: 1, zero: 0, control: 4, owner: 0, group: 0, sacl: 0, dacl: null() };
    let with = |d: *const Descriptor| Attributes { size: 24, descriptor: d, inherit: 0 };
    let name = w!("Local\\muninn apitest closed").as_ptr();
    unsafe {
        let h = CreateFileMappingW(PAGING, &with(&closed), 4, 0, 100, name);
        check(b"made with an empty access list: its maker may write", view(h, WRITE) == 0);
        let read = again(h, READ | 1, 0).unwrap_or(null_mut());
        check(b"  and give away one that reads", view(read, READ) == 0 && view(read, WRITE) == 5);
        check_val(b"  from which there is none that writes: ERROR_ACCESS_DENIED",
                  again(read, READ | WRITE, 0) == Err(5) && again(read, WRITE, 0) == Err(5) && again(read, ALL, 0) == Err(5), 0);
        let less = again(read, READ, 0);
        check(b"  though one that does less can be had", less.is_ok());
        CloseHandle(less.unwrap_or(null_mut()));
        set_last_error(0);
        let by_name = OpenFileMappingW(READ, 0, name);
        check_val(b"  nor is it to be opened by name", by_name.is_null() && last_error() == 5, last_error() as u64);
        set_last_error(0);
        let by_name = CreateFileMappingW(PAGING, null(), 4, 0, 100, name);
        check_val(b"  nor made again", by_name.is_null() && last_error() == 5, last_error() as u64);
        CloseHandle(read);
        CloseHandle(h);
        let h = CreateFileMappingW(PAGING, &with(&open), 4, 0, 100, null());
        let read = again(h, READ, 0).unwrap_or(null_mut());
        let more = again(read, WRITE, 0);
        check(b"made with a null access list: open to all", more.is_ok());
        for h in [more.unwrap_or(null_mut()), read, h] { CloseHandle(h); }
    }
}

/// A name with letters past ASCII, ended.
fn units(name: &str) -> [u16; 48] {
    let mut out = [0; 48];
    for (to, unit) in out[..47].iter_mut().zip(name.encode_utf16()) {
        *to = unit;
    }
    out
}

fn names() {
    let name = units("muninn apitest \u{e9}\u{44f}");
    let name = name.as_ptr();
    unsafe {
        let h = CreateFileMappingW(PAGING, null(), 2, 0, 100, name);
        let read = OpenFileMappingW(READ, 0, units("Local\\muninn apitest \u{e9}\u{44f}").as_ptr());
        check(b"opened by name, Local\\ or not, to read", view(read, READ) == 0 && view(read, WRITE) == 5);
        set_last_error(0);
        let other = OpenFileMappingW(READ, 0, units("muninn apitest \u{e9}\u{4f}").as_ptr());
        check_val(b"  a name with the same low bytes is another", other.is_null() && last_error() == 2, last_error() as u64);
        set_last_error(0);
        let twice = CreateFileMappingW(PAGING, null(), 4, 0, 200, name);
        check_val(b"  made again: the same one, ERROR_ALREADY_EXISTS", !twice.is_null() && last_error() == 183, last_error() as u64);
        let e = view(twice, WRITE);
        check_val(b"  and to write it is ERROR_INVALID_PARAMETER, since it was made read-only", e == 87, e as u64);
        set_last_error(0);
        let narrow = CreateFileMappingA(PAGING, null(), 4, 0, 100, b"muninn apitest \xE9\0".as_ptr());
        let wide = OpenFileMappingW(READ, 0, units("muninn apitest \u{e9}").as_ptr());
        check(b"  a name in the ANSI page is the same name in UTF-16", !narrow.is_null() && !wide.is_null());
        for h in [h, read, twice, narrow, wide] { CloseHandle(h); }
    }
}

fn questions() {
    let h = make(4, 5000);
    let (status, b, n) = query(h, 0, 24);
    check_val(b"NtQuerySection: 5000 bytes are two pages, SEC_COMMIT",
              status == 0 && b.size == 8192 && b.attributes == 0x800_0000 && b.base == 0 && n == 24, b.size);
    let read = again(h, READ, 0).unwrap_or(null_mut());
    let s = query(read, 0, 24).0;
    check_val(b"  which a handle must allow: STATUS_ACCESS_DENIED", s == 0xC000_0022, s as u64);
    let s = query(h, 0, 16).0;
    check_val(b"  too little room is STATUS_INFO_LENGTH_MISMATCH", s == 0xC000_0004, s as u64);
    let s = query(h, 1, 64).0;
    check_val(b"  its image: STATUS_SECTION_NOT_IMAGE", s == 0xC000_0049, s as u64);
    let s = query(h, 9, 24).0;
    check_val(b"  no such question: STATUS_INVALID_INFO_CLASS", s == 0xC000_0003, s as u64);
    let s = query(0x7777usize as Handle, 0, 24).0;
    check_val(b"  no such handle: STATUS_INVALID_HANDLE", s == 0xC000_0008, s as u64);
    unsafe {
        let event = CreateEventW(null(), 0, 0, null());
        let s = query(event, 0, 24).0;
        check_val(b"  an event: STATUS_OBJECT_TYPE_MISMATCH", s == 0xC000_0024, s as u64);
        for h in [event, read, h] { CloseHandle(h); }
    }
}

/// The call under MapViewOfFile, which a program that wants to know what is
/// loaded into it asks ntdll for by name.
fn mapped_by_ntdll() {
    let h = make(4, 0x3_0000);
    let map = |h: Handle, offset: i64, size: usize, protect: u32| {
        let (mut base, mut offset, mut size) = (null_mut::<u8>(), offset, size);
        let status = unsafe {
            NtMapViewOfSection(h, GetCurrentProcess(), &mut base, 0, 0, &mut offset, &mut size, 2, 0, protect)
        };
        (status as u32, base, size)
    };
    unsafe {
        let (status, all, size) = map(h, 0, 0, 4);
        check_val(b"NtMapViewOfSection: all of it, and says how much", status == 0 && !all.is_null() && size == 0x3_0000, size as u64);
        let (status, part, size) = map(h, 0x1_0000, 100, 2);
        check_val(b"  100 bytes from 64 KiB on: a page", status == 0 && size == 0x1000, (status as u64) << 32 | size as u64);
        if !all.is_null() && !part.is_null() {
            all.add(0x1_0000).write_volatile(0x5A);
            check(b"  and the same memory", part.read_volatile() == 0x5A);
        }
        let status = map(h, 0x1000, 0, 4).0;
        check_val(b"  from 4 KiB on: STATUS_MAPPED_ALIGNMENT", status == 0xC000_0220, status as u64);
        let status = map(h, 0, 0, 3).0;
        check_val(b"  a protection there is not: STATUS_INVALID_PAGE_PROTECTION", status == 0xC000_0045, status as u64);
        let status = map(h, 0, 0x5_0000, 4).0;
        check_val(b"  more than there is: STATUS_INVALID_VIEW_SIZE", status == 0xC000_001F, status as u64);
        let status = map(0x7F1C as Handle, 0, 0, 4).0;
        check_val(b"  of no handle: STATUS_INVALID_HANDLE", status == 0xC000_0008, status as u64);
        let event = CreateEventW(null(), 0, 0, null());
        let status = map(event, 0, 0, 4).0;
        check_val(b"  of an event: STATUS_OBJECT_TYPE_MISMATCH", status == 0xC000_0024, status as u64);
        CloseHandle(event);
        let read = make(2, 100);
        let status = map(read, 0, 0, 4).0;
        check_val(b"  to write one that may only be read: STATUS_ACCESS_DENIED", status == 0xC000_0022, status as u64);
        CloseHandle(read);
        set_last_error(77);
        map(h, 0, 0, 3);
        // By an address inside it, which is as good as its first.
        let (one, two) = (NtUnmapViewOfSection(GetCurrentProcess(), all.wrapping_add(0x2345)) as u32, NtUnmapViewOfSection(GetCurrentProcess(), part) as u32);
        check(b"NtUnmapViewOfSection: both go", one == 0 && two == 0);
        let status = NtUnmapViewOfSection(GetCurrentProcess(), all) as u32;
        check_val(b"  and once only: STATUS_NOT_MAPPED_VIEW", status == 0xC000_0019, status as u64);
        check_val(b"  none of these touching GetLastError", last_error() == 77, last_error() as u64);
        CloseHandle(h);
    }
}

#[repr(C)]
#[derive(Default)]
struct Region { base: usize, allocation: usize, first: u32, partition: u32, size: usize, state: u32, protect: u32, kind: u32, pad: u32 }

/// A program may look a function up in a library's own export directory,
/// where it lies in memory, and Chromium does it to ntdll.
fn read_by_hand() {
    for (library, text, function) in [
        (w!("ntdll.dll").as_ptr(), &b"ntdll's own directory, read by hand: the function GetProcAddress gives"[..], &b"NtMapViewOfSection\0"[..]),
        (w!("kernel32.dll").as_ptr(), b"  and kernel32's", b"GetTickCount64\0"),
    ] {
        unsafe {
            let m = GetModuleHandleW(library);
            let u32_at = |at: usize| m.add(at).cast::<u32>().read_unaligned() as usize;
            let mut found = 0usize;
            let mut sorted = true;
            if m.cast::<[u8; 2]>().read() == *b"MZ" {
                let headers = u32_at(0x3C);
                let directory = u32_at(headers + 24 + 112);
                let (functions, names, ordinals) = (u32_at(directory + 28), u32_at(directory + 32), u32_at(directory + 36));
                let text = |i: usize| {
                    let at = m.add(u32_at(names + i * 4));
                    let mut n = 0;
                    while at.add(n).read_volatile() != 0 {
                        n += 1;
                    }
                    core::slice::from_raw_parts(at, n + 1)
                };
                for i in 0..u32_at(directory + 24) {
                    sorted &= i == 0 || text(i - 1) < text(i);
                    if text(i) == function {
                        let index = m.add(ordinals + i * 2).cast::<u16>().read_unaligned() as usize;
                        found = m as usize + u32_at(functions + index * 4);
                    }
                }
            }
            let given = GetProcAddress(m, function.as_ptr());
            check_val(text, found != 0 && found == given as usize && sorted, found as u64);
            let (mut code, mut head) = (Region::default(), Region::default());
            VirtualQuery(given, &mut code, 48);
            VirtualQuery(m, &mut head, 48);
            check_val(b"  its code is to be run and not written, its front only to be read",
                      code.protect == 0x20 && head.protect == 2, (code.protect as u64) << 32 | head.protect as u64);
        }
    }
}
