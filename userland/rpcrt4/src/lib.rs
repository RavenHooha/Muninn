//! `rpcrt4.dll`, the part of it that is not remote procedure calls: the
//! functions for UUIDs, which programs use with no call to make.
//!
//! VLC's crash handler asks for `UuidCreate` by name as it starts, to
//! name the report it would write, and would not start without it. A
//! UUID made here is a random one (version 4), as Windows' are since
//! they stopped carrying the network card's address; the text form is
//! lower case with hyphens, and is read back in either case.
//!
//! What each call answers at its edges - a null UUID counts as the nil
//! one, a string that is not a UUID is RPC_S_INVALID_STRING_UUID, a null
//! string reads as nil - is what this machine's Windows answered when
//! its rpcrt4.dll was asked. Not here: `UuidCreateSequential`, which is
//! the old kind made from the time and the card's address, `UuidHash`,
//! and everything that is a remote procedure call; nothing met so far
//! asks for them, and a program that does is told by the loader.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, block: *mut c_void) -> i32;
}

#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    fn ProcessPrng(into: *mut u8, bytes: usize) -> i32;
}

const RPC_S_OK: i32 = 0;
const RPC_S_OUT_OF_MEMORY: i32 = 14;
const RPC_S_INVALID_STRING_UUID: i32 = 1705;

/// A UUID as Windows lays it out: the first three fields are numbers in
/// the machine's byte order, the last eight bytes are as written.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Uuid {
    first: u32,
    second: u16,
    third: u16,
    rest: [u8; 8],
}

const NIL: Uuid = Uuid { first: 0, second: 0, third: 0, rest: [0; 8] };

/// The UUID a pointer is to; a null one stands for the nil UUID.
unsafe fn read(uuid: *const Uuid) -> Uuid {
    if uuid.is_null() { NIL } else { unsafe { uuid.read_unaligned() } }
}

/// A random UUID: version 4 in the third field's top four bits, and the
/// variant every UUID of this family has in the top two of the ninth
/// byte.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidCreate(into: *mut Uuid) -> i32 {
    let mut bytes = [0u8; 16];
    unsafe { ProcessPrng(bytes.as_mut_ptr(), 16) };
    bytes[7] = bytes[7] & 0x0F | 0x40;
    bytes[8] = bytes[8] & 0x3F | 0x80;
    unsafe { (into as *mut [u8; 16]).write_unaligned(bytes) };
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidCreateNil(into: *mut Uuid) -> i32 {
    unsafe { into.write_unaligned(NIL) };
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidIsNil(uuid: *const Uuid, status: *mut i32) -> i32 {
    unsafe {
        status.write_unaligned(RPC_S_OK);
        (read(uuid) == NIL) as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidEqual(a: *const Uuid, b: *const Uuid, status: *mut i32) -> i32 {
    unsafe {
        status.write_unaligned(RPC_S_OK);
        (read(a) == read(b)) as i32
    }
}

/// Which of two comes first, field by field: -1, 0 or 1.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidCompare(a: *const Uuid, b: *const Uuid, status: *mut i32) -> i32 {
    unsafe {
        status.write_unaligned(RPC_S_OK);
        let (a, b) = (read(a), read(b));
        let order = (a.first, a.second, a.third, a.rest).cmp(&(b.first, b.second, b.third, b.rest));
        order as i32
    }
}

/// The thirty-six characters of a UUID's text, lower case.
fn text(uuid: Uuid) -> [u8; 36] {
    let mut out = [b'-'; 36];
    let mut at = 0;
    let put = |value: u64, digits: usize, out: &mut [u8; 36], at: &mut usize| {
        for k in (0..digits).rev() {
            out[*at] = b"0123456789abcdef"[(value >> (4 * k) & 15) as usize];
            *at += 1;
        }
    };
    put(uuid.first as u64, 8, &mut out, &mut at);
    at += 1;
    put(uuid.second as u64, 4, &mut out, &mut at);
    at += 1;
    put(uuid.third as u64, 4, &mut out, &mut at);
    at += 1;
    for (i, &b) in uuid.rest.iter().enumerate() {
        if i == 2 {
            at += 1;
        }
        put(b as u64, 2, &mut out, &mut at);
    }
    out
}

/// A UUID from its text: thirty-six characters, hyphens where they
/// belong, hexadecimal digits of either case everywhere else, and
/// nothing after them.
fn parse(at: impl Fn(usize) -> u32) -> Option<Uuid> {
    let digit = |i: usize| char::from_u32(at(i)).and_then(|c| c.to_digit(16)).map(|d| d as u64);
    let number = |from: usize, digits: usize| (from..from + digits).try_fold(0u64, |n, i| Some(n << 4 | digit(i)?));
    if [8, 13, 18, 23].iter().any(|&i| at(i) != b'-' as u32) {
        return None;
    }
    let mut uuid = Uuid {
        first: number(0, 8)? as u32,
        second: number(9, 4)? as u16,
        third: number(14, 4)? as u16,
        rest: [0; 8],
    };
    for i in 0..8 {
        uuid.rest[i] = number(if i < 2 { 19 + 2 * i } else { 20 + 2 * i }, 2)? as u8;
    }
    (at(36) == 0).then_some(uuid)
}

/// The text form in memory of this library's, for `RpcStringFree` to
/// give back.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidToStringW(uuid: *const Uuid, into: *mut *mut u16) -> i32 {
    unsafe {
        let made = HeapAlloc(GetProcessHeap(), 0, 37 * 2) as *mut u16;
        if made.is_null() {
            return RPC_S_OUT_OF_MEMORY;
        }
        for (i, &c) in text(read(uuid)).iter().enumerate() {
            made.add(i).write(c as u16);
        }
        made.add(36).write(0);
        into.write_unaligned(made);
        RPC_S_OK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidToStringA(uuid: *const Uuid, into: *mut *mut u8) -> i32 {
    unsafe {
        let made = HeapAlloc(GetProcessHeap(), 0, 37) as *mut u8;
        if made.is_null() {
            return RPC_S_OUT_OF_MEMORY;
        }
        for (i, &c) in text(read(uuid)).iter().enumerate() {
            made.add(i).write(c);
        }
        made.add(36).write(0);
        into.write_unaligned(made);
        RPC_S_OK
    }
}

/// A null string is the nil UUID; one that is not a UUID's text is
/// refused, and what was there is left.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidFromStringW(string: *const u16, into: *mut Uuid) -> i32 {
    unsafe {
        if string.is_null() {
            into.write_unaligned(NIL);
            return RPC_S_OK;
        }
        // Never read past the terminator: a character is looked at only
        // once all those before it have been.
        let length = (0..37).position(|i| string.add(i).read_unaligned() == 0).unwrap_or(37);
        match parse(|i| if i < length { string.add(i).read_unaligned() as u32 } else { 0 }).filter(|_| length == 36) {
            Some(uuid) => {
                into.write_unaligned(uuid);
                RPC_S_OK
            }
            None => RPC_S_INVALID_STRING_UUID,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn UuidFromStringA(string: *const u8, into: *mut Uuid) -> i32 {
    unsafe {
        if string.is_null() {
            into.write_unaligned(NIL);
            return RPC_S_OK;
        }
        let length = (0..37).position(|i| string.add(i).read() == 0).unwrap_or(37);
        match parse(|i| if i < length { string.add(i).read() as u32 } else { 0 }).filter(|_| length == 36) {
            Some(uuid) => {
                into.write_unaligned(uuid);
                RPC_S_OK
            }
            None => RPC_S_INVALID_STRING_UUID,
        }
    }
}

/// Gives back a string this library made, and clears the pointer to it.
/// One that is already clear is nothing to do.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RpcStringFreeW(string: *mut *mut u16) -> i32 {
    unsafe {
        if !string.is_null() && !(*string).is_null() {
            HeapFree(GetProcessHeap(), 0, *string as *mut c_void);
            string.write_unaligned(core::ptr::null_mut());
        }
        RPC_S_OK
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RpcStringFreeA(string: *mut *mut u8) -> i32 {
    unsafe { RpcStringFreeW(string as *mut *mut u16) }
}
