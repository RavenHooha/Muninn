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
    fn CloseHandle(h: Handle) -> i32;
    fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQuerySection(h: Handle, class: u32, into: *mut Basic, room: usize, needed: *mut usize) -> i32;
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
