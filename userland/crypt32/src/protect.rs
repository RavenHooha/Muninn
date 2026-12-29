//! `CryptProtectData` and `CryptProtectMemory`: where their keys come
//! from. The ciphers are in seal.rs.
//!
//! What protected data is protected from
//! -------------------------------------
//!
//! Chromium puts its master key through `CryptProtectData` before
//! writing it down, and with that key encrypts the passwords and cookies
//! it saves; a program that keeps a login does the same. On Windows the
//! key behind it is itself encrypted with the user's password, so the
//! files are of no use to someone who has the disk and not the password.
//!
//! Muninn's user has no password, so there is nothing of that kind to
//! make a key from, and this does not pretend there is. The key is 32
//! bytes from the processor's generator, made the first time a program
//! asks and kept in a file in the user's profile,
//! `%APPDATA%\Microsoft\Protect\Muninn.key` - as it is, readable. So:
//!
//! - It protects a protected blob that has gone somewhere without the
//!   key file: copied, backed up, uploaded, sent in a bug report. That
//!   is what "only on this computer" amounts to here.
//! - It protects against change: a blob altered in any way, or opened
//!   with other entropy than it was sealed with, is refused, and nothing
//!   of it is given back (ChaCha20-Poly1305 over all of it).
//! - It does NOT protect from another program on this machine. Every
//!   program can read the file, as every program running as the user can
//!   call `CryptUnprotectData` on Windows.
//! - It does NOT protect from someone who has the disk or the stick,
//!   which has both the blobs and the key. On Windows it would.
//!
//! CRYPTPROTECT_LOCAL_MACHINE, "any user of this computer may open it",
//! makes no difference: there is one user, and one key.
//!
//! A key file that is damaged is an error and is left alone. Making a
//! new one over it would turn every blob sealed so far into rubbish for
//! good, where a damaged one may yet be put back.

use alloc::vec::Vec;
use core::ffi::c_void;

use crate::seal::{self, Refused};
use crate::sys::{self, fail, Lock};

#[path = "../../common/hwrandom.rs"]
mod hwrandom;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn WriteFile(file: *mut c_void, from: *const u8, length: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn FlushFileBuffers(file: *mut c_void) -> i32;
    fn LocalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn LocalFree(at: *mut c_void) -> *mut c_void;
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_WRITE_FAULT: u32 = 29;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_PASSWORD_RESTRICTION: u32 = 1325;
const NTE_BAD_KEY_STATE: u32 = 0x8009_000B;
const NTE_FAIL: u32 = 0x8009_0020;

/// CRYPTOAPI_BLOB, as DATA_BLOB is too, with a pointer to write through.
#[repr(C)]
pub struct DataBlob {
    size: u32,
    data: *mut u8,
}

// ---- the machine's key ---------------------------------------------------------

/// Read once and kept: the file is only looked at by the first call that
/// needs it.
static KEY: Lock<Option<[u8; 32]>> = Lock::new(None);

const FILE_MAGIC: &[u8; 8] = b"MuninnPK";
/// The magic, the key, and the start of a hash of both, which says
/// whether it is whole.
const FILE_SIZE: usize = 8 + 32 + 16;

fn key() -> Result<[u8; 32], u32> {
    let mut slot = KEY.lock();
    if let Some(k) = *slot {
        return Ok(k);
    }
    let folder = folder()?;
    let mut name = folder.clone();
    name.extend("\\Muninn.key\0".encode_utf16());
    let k = match read(&name) {
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => make(&folder, &name)?,
        other => other?,
    };
    *slot = Some(k);
    Ok(k)
}

/// `%APPDATA%\Microsoft\Protect`, where Windows keeps its own.
fn folder() -> Result<Vec<u16>, u32> {
    let variable: Vec<u16> = "APPDATA\0".encode_utf16().collect();
    let mut path = vec![0u16; 1024];
    let n = unsafe { GetEnvironmentVariableW(variable.as_ptr(), path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    path.truncate(n);
    while path.last() == Some(&(b'\\' as u16)) {
        path.pop();
    }
    path.extend("\\Microsoft\\Protect".encode_utf16());
    Ok(path)
}

fn read(name: &[u16]) -> Result<[u8; 32], u32> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const SHARE_ALL: u32 = 7;
    const OPEN_EXISTING: u32 = 3;
    let mut file = [0u8; FILE_SIZE];
    let mut got = 0u32;
    let mut size = 0i64;
    unsafe {
        let none = core::ptr::null_mut();
        let handle = sys::CreateFileW(name.as_ptr(), GENERIC_READ, SHARE_ALL, none, OPEN_EXISTING, 0, none);
        if handle as isize == -1 || handle.is_null() {
            return Err(GetLastError());
        }
        let read = sys::GetFileSizeEx(handle, &mut size) != 0
            && sys::ReadFile(handle, file.as_mut_ptr(), FILE_SIZE as u32, &mut got, none) != 0;
        sys::CloseHandle(handle);
        if !read {
            return Err(ERROR_INVALID_DATA);
        }
    }
    let whole = size == FILE_SIZE as i64
        && got as usize == FILE_SIZE
        && &file[..8] == FILE_MAGIC
        && file[40..] == crate::crypto::sha256(&file[..40])[..16];
    if !whole {
        sys::log("crypt32: the key file for protected data is damaged; it is left as it is, and nothing protected can be opened");
        return Err(ERROR_INVALID_DATA);
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&file[8..40]);
    seal::wipe(&mut file);
    Ok(key)
}

/// Makes the key. It is written under another name and then given its
/// own, which fails if there is one: of two programs doing this at once
/// one wins, and both use the winner's. Nobody can read half a key.
fn make(folder: &[u16], name: &[u16]) -> Result<[u8; 32], u32> {
    let mut random = [0u8; 40];
    if !unsafe { hwrandom::fill(random.as_mut_ptr(), random.len()) } {
        return Err(NTE_FAIL);
    }
    let mut file = [0u8; FILE_SIZE];
    file[..8].copy_from_slice(FILE_MAGIC);
    file[8..40].copy_from_slice(&random[..32]);
    let check = crate::crypto::sha256(&file[..40]);
    file[40..].copy_from_slice(&check[..16]);

    // Each folder on the way there. One that exists is refused, and one
    // that could not be made shows when the file is.
    for (i, &c) in folder.iter().enumerate().skip(3).chain([(folder.len(), &0)]) {
        if c == b'\\' as u16 || i == folder.len() {
            let mut part = folder[..i].to_vec();
            part.push(0);
            unsafe { CreateDirectoryW(part.as_ptr(), core::ptr::null_mut()) };
        }
    }
    let mut serial = 0u64;
    for &b in &random[32..] {
        serial = serial << 8 | b as u64;
    }
    let mut temporary = folder.to_vec();
    let unique = sys::Line::new("\\").x(unsafe { GetCurrentProcessId() } as u64).s("-").x(serial).s(".new\0").text;
    temporary.extend(unique.encode_utf16());

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_NEW: u32 = 1;
    unsafe {
        let none = core::ptr::null_mut();
        let handle = sys::CreateFileW(temporary.as_ptr(), GENERIC_WRITE, 0, none, CREATE_NEW, 0, none);
        if handle as isize == -1 || handle.is_null() {
            return Err(GetLastError());
        }
        let mut written = 0u32;
        let whole = WriteFile(handle, file.as_ptr(), FILE_SIZE as u32, &mut written, none) != 0
            && written as usize == FILE_SIZE
            && FlushFileBuffers(handle) != 0;
        sys::CloseHandle(handle);
        if !whole {
            DeleteFileW(temporary.as_ptr());
            return Err(ERROR_WRITE_FAULT);
        }
        if MoveFileExW(temporary.as_ptr(), name.as_ptr(), 0) == 0 {
            DeleteFileW(temporary.as_ptr());
        } else {
            sys::log("crypt32: made this machine's key for protected data");
        }
    }
    seal::wipe(&mut file);
    seal::wipe(&mut random);
    // What the file says and not what was meant: the key that counts is
    // the one the next program will read.
    read(name)
}

// ---- data --------------------------------------------------------------------------

const UI_FORBIDDEN: u32 = 0x1;
const LOCAL_MACHINE: u32 = 0x4;
const AUDIT: u32 = 0x10;
const NO_RECOVERY: u32 = 0x20;
const VERIFY_PROTECTION: u32 = 0x40;

unsafe fn slice<'a>(b: *const DataBlob) -> Option<&'a [u8]> {
    if b.is_null() {
        return Some(&[]);
    }
    let b = unsafe { &*b };
    if b.size == 0 {
        Some(&[])
    } else if b.data.is_null() {
        None
    } else {
        Some(unsafe { core::slice::from_raw_parts(b.data, b.size as usize) })
    }
}

/// What the two calls refuse alike. A CRYPTPROTECT_PROMPTSTRUCT that
/// asks for the user to be asked cannot be honoured, there being nothing
/// to ask with, and is not ignored: the caller would think the user had
/// agreed.
unsafe fn refusal(data: *const DataBlob, prompt: *const u32, flags: u32, allowed: u32, out: *mut DataBlob) -> Option<u32> {
    if data.is_null() || out.is_null() || flags & !allowed != 0 {
        return Some(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        out.write_unaligned(DataBlob { size: 0, data: core::ptr::null_mut() });
        if !prompt.is_null() && prompt.add(1).read_unaligned() != 0 {
            return Some(ERROR_PASSWORD_RESTRICTION);
        }
    }
    None
}

/// A copy the caller frees with `LocalFree`.
unsafe fn local(bytes: &[u8]) -> *mut u8 {
    let at = unsafe { LocalAlloc(0, bytes.len().max(1)) } as *mut u8;
    if !at.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len()) };
    }
    at
}

/// `CryptProtectData`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptProtectData(
    data: *const DataBlob, description: *const u16, entropy: *const DataBlob, _reserved: *mut c_void,
    prompt: *const u32, flags: u32, out: *mut DataBlob,
) -> i32 {
    let allowed = UI_FORBIDDEN | LOCAL_MACHINE | AUDIT | NO_RECOVERY;
    if let Some(code) = unsafe { refusal(data, prompt, flags, allowed, out) } {
        return fail(code, 0);
    }
    let (Some(plain), Some(entropy)) = (unsafe { slice(data) }, unsafe { slice(entropy) }) else {
        return fail(ERROR_INVALID_PARAMETER, 0);
    };
    let mut words = Vec::new();
    if !description.is_null() {
        loop {
            let c = unsafe { description.add(words.len()).read_unaligned() };
            if c == 0 {
                break;
            }
            words.push(c);
        }
    }
    let mut key = match key() {
        Ok(k) => k,
        Err(code) => return fail(code, 0),
    };
    let mut salt = [0u8; 32];
    if !unsafe { hwrandom::fill(salt.as_mut_ptr(), salt.len()) } {
        return fail(NTE_FAIL, 0);
    }
    let blob = seal::protect(&key, &salt, flags, entropy, &words, plain);
    seal::wipe(&mut key);
    let Ok(size) = u32::try_from(blob.len()) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let at = unsafe { local(&blob) };
    if at.is_null() {
        return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
    }
    unsafe { out.write_unaligned(DataBlob { size, data: at }) };
    1
}

/// `CryptUnprotectData`. Anything that is not a blob made here - one of
/// Windows' own, from a profile copied over, among them - or not whole,
/// or not with this entropy, is ERROR_INVALID_DATA; one made under
/// another key is NTE_BAD_KEY_STATE.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptUnprotectData(
    data: *const DataBlob, description: *mut *mut u16, entropy: *const DataBlob, _reserved: *mut c_void,
    prompt: *const u32, flags: u32, out: *mut DataBlob,
) -> i32 {
    if !description.is_null() {
        unsafe { description.write_unaligned(core::ptr::null_mut()) };
    }
    let allowed = UI_FORBIDDEN | LOCAL_MACHINE | AUDIT | NO_RECOVERY | VERIFY_PROTECTION;
    if let Some(code) = unsafe { refusal(data, prompt, flags, allowed, out) } {
        return fail(code, 0);
    }
    let (Some(blob), Some(entropy)) = (unsafe { slice(data) }, unsafe { slice(entropy) }) else {
        return fail(ERROR_INVALID_PARAMETER, 0);
    };
    let mut key = match key() {
        Ok(k) => k,
        Err(code) => return fail(code, 0),
    };
    let opened = seal::unprotect(&key, entropy, blob);
    seal::wipe(&mut key);
    let (words, mut plain) = match opened {
        Ok(o) => o,
        Err(Refused::Invalid) => return fail(ERROR_INVALID_DATA, 0),
        Err(Refused::OtherKey) => return fail(NTE_BAD_KEY_STATE, 0),
    };
    let at = unsafe { local(&plain) };
    let size = plain.len() as u32;
    seal::wipe(&mut plain);
    if at.is_null() {
        return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
    }
    if !description.is_null() {
        let text: Vec<u8> = words.iter().chain(&[0]).flat_map(|w| w.to_le_bytes()).collect();
        let text = unsafe { local(&text) };
        if text.is_null() {
            unsafe {
                seal::wipe(core::slice::from_raw_parts_mut(at, size as usize));
                LocalFree(at as *mut c_void);
            }
            return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
        }
        unsafe { description.write_unaligned(text as *mut u16) };
    }
    unsafe { out.write_unaligned(DataBlob { size, data: at }) };
    1
}

// ---- memory ------------------------------------------------------------------------

/// This process's own, made on the first use and never written down.
static MEMORY_KEY: Lock<Option<[u8; 32]>> = Lock::new(None);

/// Both ways. The key is in this process too, so what this is good for
/// is what it is good for on Windows: a secret does not lie readable in
/// memory for long, to be found in a crash dump or by a stray read.
///
/// Memory another process is to decipher (CROSS_PROCESS, SAME_LOGON)
/// would need a key they share, and is ERROR_NOT_SUPPORTED.
unsafe fn memory(at: *mut u8, length: u32, flags: u32, enciphering: bool) -> i32 {
    if at.is_null() || length as usize % seal::BLOCK != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if flags != 0 {
        return fail(if flags <= 2 { ERROR_NOT_SUPPORTED } else { ERROR_INVALID_PARAMETER }, 0);
    }
    let key = {
        let mut slot = MEMORY_KEY.lock();
        if slot.is_none() {
            let mut fresh = [0u8; 32];
            if !unsafe { hwrandom::fill(fresh.as_mut_ptr(), fresh.len()) } {
                return fail(NTE_FAIL, 0);
            }
            *slot = Some(fresh);
        }
        slot.unwrap_or_default()
    };
    if length > 0 {
        seal::memory(&key, unsafe { core::slice::from_raw_parts_mut(at, length as usize) }, enciphering);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptProtectMemory(at: *mut u8, length: u32, flags: u32) -> i32 {
    unsafe { memory(at, length, flags, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CryptUnprotectMemory(at: *mut u8, length: u32, flags: u32) -> i32 {
    unsafe { memory(at, length, flags, false) }
}
