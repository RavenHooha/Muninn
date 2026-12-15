//! `advapi32.dll`: security tokens, access checks, and randomness.
//!
//! Almost all of it is refused, and the refusals are the point. This is
//! the library a program asks "who am I and what am I allowed to do",
//! and Muninn has no answer: there are no users, no tokens, and no
//! permissions. A program told that it cannot find out takes the path it
//! takes on a machine where the call failed, which is a path its author
//! wrote. A program told it is an administrator, because that was the
//! convenient constant to return, takes a path nobody tested.
//!
//! The exception is randomness, which the kernel can actually provide.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn QueryPerformanceCounter(out: *mut u64) -> i32;
    fn GetSystemTimeAsFileTime(out: *mut u64);
}

const ERROR_NOT_SUPPORTED: u32 = 50;

fn refuse() -> i32 {
    unsafe { SetLastError(ERROR_NOT_SUPPORTED) };
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenProcessToken(_process: *mut c_void, _access: u32, _token: *mut *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn GetTokenInformation(_token: *mut c_void, _class: u32, _info: *mut c_void, _len: u32, _needed: *mut u32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn SetTokenInformation(_token: *mut c_void, _class: u32, _info: *mut c_void, _len: u32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn DuplicateToken(_token: *mut c_void, _level: u32, _new: *mut *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn CheckTokenMembership(_token: *mut c_void, _sid: *mut c_void, _member: *mut i32) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn AccessCheck(
    _descriptor: *mut c_void, _token: *mut c_void, _desired: u32, _mapping: *mut c_void,
    _set: *mut c_void, _set_size: *mut u32, _granted: *mut u32, _status: *mut i32,
) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn GetSecurityInfo(
    _handle: *mut c_void, _kind: u32, _info: u32, _owner: *mut c_void, _group: *mut c_void,
    _dacl: *mut c_void, _sacl: *mut c_void, _descriptor: *mut c_void,
) -> u32 { ERROR_NOT_SUPPORTED }
#[unsafe(no_mangle)]
pub extern "win64" fn EqualSid(_a: *mut c_void, _b: *mut c_void) -> i32 { 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn SaferCreateLevel(_scope: u32, _level: u32, _open: u32, _handle: *mut *mut c_void, _reserved: *mut c_void) -> i32 { refuse() }
#[unsafe(no_mangle)]
pub extern "win64" fn SaferComputeTokenFromLevel(_level: *mut c_void, _in: *mut c_void, _out: *mut *mut c_void, _flags: u32, _reserved: *mut c_void) -> i32 { refuse() }

/// There is one user and it has no name worth inventing, so this says
/// what is true rather than refusing - a program printing the user is
/// better served by a word than by an error.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserNameA(into: *mut u8, size: *mut u32) -> i32 {
    unsafe {
        let name = b"muninn\0";
        if into.is_null() || size.is_null() || (*size as usize) < name.len() {
            if !size.is_null() {
                *size = name.len() as u32;
            }
            return refuse();
        }
        for (i, b) in name.iter().enumerate() {
            into.add(i).write_volatile(*b);
        }
        *size = (name.len() - 1) as u32;
        1
    }
}

// ---- randomness ------------------------------------------------------
//
// The one thing here the machine can actually do. Mixed from the
// timestamp counter and the clock, which is weak - an attacker who knows
// roughly when a program started has narrowed it a great deal - and is
// not claimed to be more. A program needing real entropy on this system
// does not have it, and the honest place to say so is here rather than
// by handing back zeros.

static mut STATE: u64 = 0;

unsafe fn next() -> u64 {
    unsafe {
        let p = &raw mut STATE;
        if *p == 0 {
            let mut now = 0u64;
            GetSystemTimeAsFileTime(&mut now);
            let mut counter = 0u64;
            QueryPerformanceCounter(&mut counter);
            *p = now ^ counter.rotate_left(17) ^ 0x9E37_79B9_7F4A_7C15;
        }
        // splitmix64, which is small and mixes well enough that
        // consecutive values do not look consecutive.
        *p = (*p).wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *p;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

unsafe fn fill(into: *mut u8, n: u32) -> i32 {
    unsafe {
        if into.is_null() {
            return 0;
        }
        let mut i = 0u32;
        while i < n {
            let word = next().to_le_bytes();
            let take = (n - i).min(8) as usize;
            for k in 0..take {
                // Volatile, so the compiler leaves it a loop. An
                // ordinary copy here becomes a call to `memcpy`, and
                // there is no C runtime linked into this library to
                // provide one.
                into.add((i as usize) + k).write_volatile(word[k]);
            }
            i += take as u32;
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CryptAcquireContextA(
    provider: *mut usize, _container: *const u8, _name: *const u8, _kind: u32, _flags: u32,
) -> i32 {
    unsafe {
        if !provider.is_null() {
            // Any non-zero value: nothing is kept behind it.
            *provider = 1;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CryptGenRandom(_provider: usize, len: u32, into: *mut u8) -> i32 {
    unsafe { fill(into, len) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CryptReleaseContext(_provider: usize, _flags: u32) -> i32 { 1 }

/// `RtlGenRandom` under the name it is exported as, which is the one
/// programs import. The name is not a mistake in the import table.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemFunction036(into: *mut u8, len: u32) -> u8 {
    unsafe { if fill(into, len) != 0 { 1 } else { 0 } }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 { 1 }

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}
