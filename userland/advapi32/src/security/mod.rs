//! Security identifiers, access-control lists, security descriptors and
//! the text they are written as - and what they are worth here.
//!
//! **The formats are real.** A SID, an ACL, a descriptor and an SDDL
//! string are pure data, laid out in [MS-DTYP], and every one of them is
//! built, taken apart and checked here as Windows does it; the answers
//! were compared with Windows 11's advapi32 (`tools/secref.py`). There is
//! one module for each format and nothing else in this library knows how
//! any of them is laid out.
//!
//! **The protection is not there.** Muninn has one user and checks no
//! access: whatever a descriptor says, every program may open every file,
//! key and object the machine lets any program open. So nothing here ever
//! says otherwise:
//!
//! - Asked how an object is protected (`objects.rs`), the answer is the
//!   descriptor that means "not at all": owned by everyone, with a NULL
//!   DACL, which grants everyone everything.
//! - Asked to protect one, the call fails with ERROR_NOT_SUPPORTED,
//!   unless what is asked for is what is already true.
//! - A token says who a process is - the one user, with everything
//!   allowed - and that is all one is (`token.rs`). A program cannot be
//!   given fewer rights than it has, so making a restricted token,
//!   starting a process with one, or taking on another identity fails.
//!   A program that wants a sandbox is told it has not got one.

pub mod accounts;
pub mod acl;
pub mod condition;
pub mod descriptor;
pub mod entries;
pub mod objects;
pub mod sddl;
pub mod sid;
pub mod token;

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn LocalAlloc(flags: u32, bytes: usize) -> *mut c_void;
}

pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_INVALID_NAME: u32 = 123;
pub const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
pub const ERROR_NOACCESS: u32 = 998;
pub const ERROR_INVALID_FLAGS: u32 = 1004;
pub const ERROR_NO_TOKEN: u32 = 1008;
pub const ERROR_UNKNOWN_REVISION: u32 = 1305;
pub const ERROR_REVISION_MISMATCH: u32 = 1306;
pub const ERROR_NO_SUCH_PRIVILEGE: u32 = 1313;
pub const ERROR_NONE_MAPPED: u32 = 1332;
pub const ERROR_INVALID_ACL: u32 = 1336;
pub const ERROR_INVALID_SID: u32 = 1337;
pub const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;
pub const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;
pub const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;
pub const RPC_S_INVALID_STRING_UUID: u32 = 1705;
pub const ERROR_UNKNOWN_ACE_TYPE: u32 = 1804; // ERROR_INVALID_DATATYPE

/// FALSE, and why.
pub fn no(code: u32) -> i32 {
    unsafe { SetLastError(code) };
    0
}

pub fn set_last_error(code: u32) {
    unsafe { SetLastError(code) };
}

/// A BOOL call's answer.
pub fn answer(result: Result<(), u32>) -> i32 {
    match result {
        Ok(()) => 1,
        Err(code) => no(code),
    }
}

/// A copy of `bytes` the caller frees with `LocalFree`, or null.
pub fn local_copy(bytes: &[u8]) -> *mut u8 {
    let at = unsafe { LocalAlloc(0, bytes.len()) } as *mut u8;
    if !at.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len()) };
    }
    at
}

/// A NUL-terminated string as a slice, without its terminator. Volatile,
/// so that the loop is not made into a call to `wcslen`, which nothing
/// here provides.
pub unsafe fn wide<'a>(text: *const u16) -> &'a [u16] {
    let mut n = 0;
    while unsafe { text.add(n).read_volatile() } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(text, n) }
}

pub fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

pub fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Whether a wide string is an ASCII one, letters in either case.
pub fn is(text: &[u16], ascii: &str) -> bool {
    text.len() == ascii.len()
        && text.iter().zip(ascii.bytes()).all(|(&c, a)| c < 128 && (c as u8).eq_ignore_ascii_case(&a))
}
