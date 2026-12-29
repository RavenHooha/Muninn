//! `userenv.dll`: a user's environment, and the names of app containers.
//!
//! `DeriveAppContainerSidFromAppContainerName` is a rule about names and
//! is Windows' own to the last bit. That a container has a SID does not
//! make one: Muninn has no app containers, and starting a program in one
//! is refused by `CreateProcessW`'s attributes, not here.
//!
//! `CreateEnvironmentBlock` with no user is the system's variables, made
//! from the calls that say where things are, so that what a program has
//! done to its own environment is not in them. With a user's token it
//! would be that user's; there are no tokens (advapi32 says why), so
//! nothing given as one is, and it fails with ERROR_INVALID_HANDLE.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[allow(dead_code)]
#[path = "../../advapi32/src/hash.rs"]
mod hash;
#[path = "../../common/heap.rs"]
mod heap;

use alloc::vec::Vec;
use core::ffi::c_void;

type Handle = *mut c_void;

const FALSE: i32 = 0;
const TRUE: i32 = 1;
const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(block: *mut u16) -> i32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetComputerNameW(name: *mut u16, room: *mut u32) -> i32;
    fn GetSystemInfo(out: *mut [u32; 12]);
    fn LCMapStringEx(
        locale: *const u16, flags: u32, from: *const u16, length: i32, into: *mut u16, room: i32,
        version: *mut c_void, reserved: *mut c_void, sort: isize,
    ) -> i32;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AllocateAndInitializeSid(
        authority: *const [u8; 6], count: u8, a: u32, b: u32, c: u32, d: u32, e: u32, f: u32, g: u32, h: u32,
        out: *mut *mut c_void,
    ) -> i32;
}

fn refuse(error: u32) -> i32 {
    unsafe { SetLastError(error) };
    FALSE
}

// ---- environments ------------------------------------------------------

/// The variables, each `name=value`, sorted by name as a block's must be.
struct Block(Vec<Vec<u16>>);

impl Block {
    fn add(&mut self, name: &str, value: &[u16]) {
        self.0.push(name.encode_utf16().chain([b'=' as u16]).chain(value.iter().copied()).collect());
    }

    /// Each with its NUL, and one more. Freed by `DestroyEnvironmentBlock`.
    fn give(mut self) -> *mut u16 {
        let upper = |c: u16| if c < 128 { (c as u8).to_ascii_uppercase() as u16 } else { c };
        let key = |line: &Vec<u16>| -> Vec<u16> {
            line.iter().take_while(|&&c| c != b'=' as u16).map(|&c| upper(c)).collect()
        };
        self.0.sort_by_cached_key(key);
        let units = self.0.iter().map(|line| line.len() + 1).sum::<usize>() + 1;
        unsafe {
            // An empty block has both its NULs too.
            let at = HeapAlloc(GetProcessHeap(), 8, units.max(2) * 2) as *mut u16;
            if !at.is_null() {
                let mut to = at;
                for line in &self.0 {
                    core::ptr::copy_nonoverlapping(line.as_ptr(), to, line.len());
                    to = to.add(line.len() + 1);
                }
            }
            at
        }
    }
}

/// What one of the calls that name a directory says.
fn directory(call: unsafe extern "system" fn(*mut u16, u32) -> u32) -> Vec<u16> {
    let mut name = [0u16; 261];
    let n = unsafe { call(name.as_mut_ptr(), name.len() as u32) } as usize;
    name[..if n < name.len() { n } else { 0 }].to_vec()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// The system's variables: those kernel32 gives a new process, without the
/// user's.
fn system() -> Block {
    let mut block = Block(Vec::new());
    let windows = directory(GetWindowsDirectoryW);
    block.add("SystemRoot", &windows);
    block.add("windir", &windows);
    let own = directory(GetSystemDirectoryW);
    block.add("SystemDrive", &own[..own.len().min(2)]);
    for name in ["Path", "TEMP", "TMP"] {
        block.add(name, &own);
    }
    for name in ["ALLUSERSPROFILE", "ProgramData"] {
        block.add(name, &wide("C:\\ProgramData"));
    }
    block.add("ProgramFiles", &wide("C:\\Program Files"));
    let mut name = [0u16; 64];
    let mut length = name.len() as u32;
    if unsafe { GetComputerNameW(name.as_mut_ptr(), &mut length) } != 0 {
        block.add("COMPUTERNAME", &name[..length as usize]);
    }
    let mut info = [0u32; 12];
    unsafe { GetSystemInfo(&mut info) };
    let mut digits = Vec::new();
    let mut left = info[8];
    while left != 0 {
        digits.insert(0, b'0' as u16 + (left % 10) as u16);
        left /= 10;
    }
    block.add("NUMBER_OF_PROCESSORS", &digits);
    block.add("PROCESSOR_ARCHITECTURE", &wide("AMD64"));
    block
}

/// The variables of this process, over the system's.
fn inherited(block: &mut Block) {
    unsafe {
        let start = GetEnvironmentStringsW();
        if start.is_null() {
            return;
        }
        let mut at = start;
        while at.read_volatile() != 0 {
            let mut n = 0;
            while at.add(n).read_volatile() != 0 {
                n += 1;
            }
            let line = core::slice::from_raw_parts(at, n).to_vec();
            // From the second character: `=C:` is a name too.
            let name = 1 + line[1..].iter().position(|&c| c == b'=' as u16).unwrap_or(n - 1);
            let same = |old: &Vec<u16>| {
                old.get(name) == Some(&(b'=' as u16))
                    && old.iter().zip(&line[..name]).all(|(&a, &b)| {
                        a == b || a < 128 && b < 128 && (a as u8).eq_ignore_ascii_case(&(b as u8))
                    })
            };
            block.0.retain(|old| !same(old));
            block.0.push(line);
            at = at.add(n + 1);
        }
        FreeEnvironmentStringsW(start);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateEnvironmentBlock(out: *mut *mut c_void, token: Handle, inherit: i32) -> i32 {
    unsafe {
        if out.is_null() {
            return refuse(ERROR_INVALID_PARAMETER);
        }
        out.write_unaligned(core::ptr::null_mut());
        if !token.is_null() {
            return refuse(ERROR_INVALID_HANDLE);
        }
        let mut block = system();
        if inherit != 0 {
            inherited(&mut block);
        }
        let at = block.give();
        if at.is_null() {
            return refuse(ERROR_NOT_ENOUGH_MEMORY);
        }
        out.write_unaligned(at as *mut c_void);
        TRUE
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DestroyEnvironmentBlock(block: *mut c_void) -> i32 {
    if block.is_null() {
        return refuse(ERROR_INVALID_PARAMETER);
    }
    unsafe { HeapFree(GetProcessHeap(), 0, block) }
}

// ---- app containers ----------------------------------------------------

/// S-1-15-2- and the first seven numbers of the SHA-256 of the name in
/// lower case. Freed with `FreeSid`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DeriveAppContainerSidFromAppContainerName(
    name: *const u16, out: *mut *mut c_void,
) -> i32 {
    const LONGEST: usize = 64;
    const LCMAP_LOWERCASE: u32 = 0x100;
    unsafe {
        if name.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let mut n = 0;
        while n <= LONGEST && name.add(n).read_volatile() != 0 {
            n += 1;
        }
        if n == 0 || n > LONGEST {
            return E_INVALIDARG;
        }
        let mut lower = [0u16; LONGEST];
        let invariant = [0u16];
        let mapped = LCMapStringEx(
            invariant.as_ptr(), LCMAP_LOWERCASE, name, n as i32, lower.as_mut_ptr(), LONGEST as i32,
            core::ptr::null_mut(), core::ptr::null_mut(), 0,
        );
        if mapped != n as i32 {
            return E_INVALIDARG;
        }
        let mut digest = hash::Digest::new(hash::Kind::Sha256);
        for c in &lower[..n] {
            digest.update(&c.to_le_bytes());
        }
        let mut bytes = [0u8; 32];
        digest.finish(&mut bytes);
        let part = |i: usize| u32::from_le_bytes([bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2], bytes[i * 4 + 3]]);
        // SECURITY_APP_PACKAGE_AUTHORITY and SECURITY_APP_PACKAGE_BASE_RID.
        let authority = [0, 0, 0, 0, 0, 15];
        let made = AllocateAndInitializeSid(
            &authority, 8, 2, part(0), part(1), part(2), part(3), part(4), part(5), part(6), out,
        );
        if made != 0 { S_OK } else { E_OUTOFMEMORY }
    }
}
