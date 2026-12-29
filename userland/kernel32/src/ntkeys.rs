//! The registry by ntdll's names, and the other ntdll calls Chromium's
//! `chrome_elf.dll` makes: it runs before kernel32 may be relied on, so it
//! reads its settings through these.
//!
//! The registry itself is the kernel's (`SYS_REGISTRY`), the same one
//! advapi32's calls read and write. A key opened here is a handle of its
//! own kind, holding the key's path; `NtClose` closes these and passes any
//! other handle to `CloseHandle`.
//!
//! Paths are the kernel's object names: `\Registry\Machine\...` is
//! HKEY_LOCAL_MACHINE, and `\Registry\User\<this user>\...` is
//! HKEY_CURRENT_USER. Names are kept to what the registry keeps: ASCII.

use super::*;

const STATUS_SUCCESS: i32 = 0;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;
const STATUS_INVALID_INFO_CLASS: i32 = 0xC000_0003u32 as i32;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
const STATUS_OBJECT_NAME_INVALID: i32 = 0xC000_0033u32 as i32;
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const STATUS_INSUFFICIENT_RESOURCES: i32 = 0xC000_009Au32 as i32;

const SYS_REGISTRY: u64 = 49;
const EXISTS: u64 = 0;
const CREATE: u64 = 1;
const REMOVE: u64 = 2;
const GET: u64 = 3;
const SET: u64 = 4;

/// As the kernel's `RegRequest`.
#[repr(C)]
struct Request {
    path: u64,
    name: u64,
    data: u64,
    name_length: u64,
    length: u64,
    kind: u32,
    index: u32,
}

fn registry(what: u64, path: &[u8], name: &[u8], data: u64, length: u64, kind: u32) -> Option<(u32, u64)> {
    let mut r = Request {
        path: path.as_ptr() as u64, name: name.as_ptr() as u64, data, name_length: 0, length, kind, index: 0,
    };
    let answer = unsafe { call(SYS_REGISTRY, what, &raw mut r as u64, 0) };
    (answer != REFUSED && (what != EXISTS || answer != 0)).then_some((r.kind, r.length))
}

// ---- open keys -----------------------------------------------------------------

/// 0x4B, a mark no other kind of handle here has.
const KEY_MARK: usize = 0x4B00_0000;
const KEYS: usize = 256;
const PATH_MOST: usize = 512;

/// Each a heap block: the path, NUL-terminated.
static OPEN: [AtomicUsize; KEYS] = [const { AtomicUsize::new(0) }; KEYS];

type Path = [u8; PATH_MOST];

fn open(path: &Path) -> Option<Handle> {
    let block = heap_alloc(PATH_MOST);
    if block.is_null() {
        return None;
    }
    unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), block, PATH_MOST) };
    for (i, slot) in OPEN.iter().enumerate() {
        if slot.compare_exchange(0, block as usize, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return Some((KEY_MARK | i << 2) as Handle);
        }
    }
    heap_free(block);
    None
}

fn slot(key: Handle) -> Option<&'static AtomicUsize> {
    let h = key as usize;
    if h & 0xFF00_0000 != KEY_MARK || h & 3 != 0 || h >> 32 != 0 {
        return None;
    }
    OPEN.get((h & 0x00FF_FFFF) >> 2)
}

fn path_of(key: Handle) -> Option<Path> {
    let block = slot(key)?.load(Ordering::Acquire);
    if block == 0 {
        return None;
    }
    let mut path = [0u8; PATH_MOST];
    unsafe { core::ptr::copy_nonoverlapping(block as *const u8, path.as_mut_ptr(), PATH_MOST) };
    Some(path)
}

fn length(path: &Path) -> usize {
    path.iter().position(|&b| b == 0).unwrap_or(PATH_MOST - 1)
}

// ---- names ---------------------------------------------------------------------

/// A UNICODE_STRING as bytes with a NUL after them. None if it does not
/// fit or is not ASCII.
unsafe fn ascii(name: *const u8, into: &mut [u8]) -> Option<usize> {
    if name.is_null() {
        into[0] = 0;
        return Some(0);
    }
    unsafe {
        let n = (name as *const u16).read_unaligned() as usize / 2;
        let text = (name.add(8) as *const *const u16).read_unaligned();
        if n >= into.len() || (n > 0 && text.is_null()) {
            return None;
        }
        for (i, b) in into[..n].iter_mut().enumerate() {
            let c = text.add(i).read_unaligned();
            if c == 0 || c > 0x7F {
                return None;
            }
            *b = c as u8;
        }
        into[n] = 0;
        Some(n)
    }
}

/// This user, for the one name that has to spell it out. There is one
/// user, with no account behind them, so the number is the shape of a
/// local account's and nothing more.
const USER: &[u8] = b"S-1-5-21-0-0-0-1000";

/// An object name as a registry path. None for one outside the registry,
/// or another user's.
fn from_object(name: &[u8], path: &mut Path) -> Option<usize> {
    fn after<'a>(text: &'a [u8], start: &[u8]) -> Option<&'a [u8]> {
        let (head, rest) = text.split_at_checked(start.len())?;
        (head.eq_ignore_ascii_case(start) && (rest.is_empty() || rest[0] == b'\\')).then_some(rest)
    }
    let inside = after(name, b"\\Registry")?;
    let (root, rest): (&[u8], &[u8]) = if let Some(rest) = after(inside, b"\\Machine") {
        (b"HKEY_LOCAL_MACHINE", rest)
    } else {
        let user = after(inside, b"\\User")?;
        match user.strip_prefix(b"\\").and_then(|u| after(u, USER)) {
            Some(rest) => (b"HKEY_CURRENT_USER", rest),
            None => (b"HKEY_USERS", user),
        }
    };
    put(path, 0, root).and_then(|n| put(path, n, rest))
}

fn put(path: &mut Path, at: usize, text: &[u8]) -> Option<usize> {
    let end = at + text.len();
    if end >= PATH_MOST {
        return None;
    }
    path[at..end].copy_from_slice(text);
    path[end] = 0;
    Some(end)
}

/// The path an OBJECT_ATTRIBUTES names: under its root if it has one, an
/// object name if it does not.
unsafe fn named(attributes: *const u8) -> Result<Path, i32> {
    if attributes.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    unsafe {
        let root = (attributes.add(8) as *const Handle).read_unaligned();
        let name = (attributes.add(16) as *const *const u8).read_unaligned();
        let mut text = [0u8; PATH_MOST];
        let n = ascii(name, &mut text).ok_or(STATUS_OBJECT_NAME_INVALID)?;
        if root.is_null() {
            let mut path = [0u8; PATH_MOST];
            from_object(&text[..n], &mut path).ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            return Ok(path);
        }
        let mut path = path_of(root).ok_or(STATUS_INVALID_HANDLE)?;
        if n > 0 {
            let at = length(&path);
            put(&mut path, at, b"\\").and_then(|at| put(&mut path, at, &text[..n]))
                .ok_or(STATUS_OBJECT_NAME_INVALID)?;
        }
        Ok(path)
    }
}

unsafe fn hand_out(path: &Path, out: *mut Handle) -> i32 {
    match open(path) {
        Some(key) => {
            unsafe { out.write_unaligned(key) };
            STATUS_SUCCESS
        }
        None => STATUS_INSUFFICIENT_RESOURCES,
    }
}

// ---- the calls -----------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtOpenKeyEx(out: *mut Handle, _access: u32, attributes: *const u8, _options: u32) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match unsafe { named(attributes) } {
        Err(status) => status,
        Ok(path) if registry(EXISTS, &path, b"\0", 0, 0, 0).is_none() => STATUS_OBJECT_NAME_NOT_FOUND,
        Ok(path) => unsafe { hand_out(&path, out) },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtCreateKey(
    out: *mut Handle, _access: u32, attributes: *const u8, _title: u32, _class: *const u8, _options: u32,
    disposition: *mut u32,
) -> i32 {
    const CREATED: u32 = 1;
    const OPENED: u32 = 2;
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let path = match unsafe { named(attributes) } {
        Ok(p) => p,
        Err(status) => return status,
    };
    let there = registry(EXISTS, &path, b"\0", 0, 0, 0).is_some();
    if !there && registry(CREATE, &path, b"\0", 0, 0, 0).is_none() {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    let status = unsafe { hand_out(&path, out) };
    if status == STATUS_SUCCESS && !disposition.is_null() {
        unsafe { disposition.write_unaligned(if there { OPENED } else { CREATED }) };
    }
    status
}

#[unsafe(no_mangle)]
pub extern "win64" fn NtDeleteKey(key: Handle) -> i32 {
    match path_of(key) {
        None => STATUS_INVALID_HANDLE,
        Some(path) if registry(REMOVE, &path, b"\0", 0, 0, 0).is_none() => STATUS_OBJECT_NAME_NOT_FOUND,
        Some(_) => STATUS_SUCCESS,
    }
}

/// A value, with what surrounds it as the class asks: its kind and name
/// (0), those and its data (1), or its kind and data (2). How much the
/// whole takes is always said; a buffer that holds the fixed part and not
/// the rest gets the fixed part and STATUS_BUFFER_OVERFLOW.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQueryValueKey(
    key: Handle, name: *const u8, class: u32, into: *mut u8, room: u32, needed: *mut u32,
) -> i32 {
    let Some(path) = path_of(key) else { return STATUS_INVALID_HANDLE };
    let mut text = [0u8; PATH_MOST];
    let Some(letters) = (unsafe { ascii(name, &mut text) }) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    let Some((kind, size)) = registry(GET, &path, &text, 0, 0, 0) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    let named = letters * 2;
    let full_at = (20 + named).next_multiple_of(8);
    let (fixed, data_at, total) = match class {
        0 => (12, None, 12 + named),
        1 => (20, Some(full_at), full_at + size as usize),
        2 => (12, Some(12), 12 + size as usize),
        _ => return STATUS_INVALID_PARAMETER,
    };
    unsafe {
        if !needed.is_null() {
            needed.write_unaligned(total as u32);
        }
        if into.is_null() || (room as usize) < fixed {
            return STATUS_BUFFER_TOO_SMALL;
        }
        let word = |at: usize, v: u32| (into.add(at) as *mut u32).write_unaligned(v);
        word(0, 0);
        word(4, kind);
        match class {
            0 => word(8, named as u32),
            1 => {
                word(8, full_at as u32);
                word(12, size as u32);
                word(16, named as u32);
            }
            _ => word(8, size as u32),
        }
        if (room as usize) < total {
            return STATUS_BUFFER_OVERFLOW;
        }
        if class != 2 {
            for (i, &b) in text[..letters].iter().enumerate() {
                (into.add(fixed + 2 * i) as *mut u16).write_unaligned(b as u16);
            }
        }
        if let Some(at) = data_at.filter(|_| size > 0) {
            // It may have grown between the two: then it was not written.
            match registry(GET, &path, &text, into.add(at) as u64, size, 0) {
                Some((_, now)) if now <= size => {}
                _ => return STATUS_BUFFER_OVERFLOW,
            }
        }
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtSetValueKey(
    key: Handle, name: *const u8, _title: u32, kind: u32, data: *const u8, size: u32,
) -> i32 {
    let Some(path) = path_of(key) else { return STATUS_INVALID_HANDLE };
    let mut text = [0u8; PATH_MOST];
    if unsafe { ascii(name, &mut text) }.is_none() {
        return STATUS_OBJECT_NAME_INVALID;
    }
    match registry(SET, &path, &text, data as u64, size as u64, kind) {
        Some(_) => STATUS_SUCCESS,
        None => STATUS_OBJECT_NAME_NOT_FOUND,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn NtClose(handle: Handle) -> i32 {
    if let Some(slot) = slot(handle) {
        return match slot.swap(0, Ordering::AcqRel) {
            0 => STATUS_INVALID_HANDLE,
            block => {
                heap_free(block as *mut u8);
                STATUS_SUCCESS
            }
        };
    }
    let before = GetLastError();
    let closed = CloseHandle(handle) != 0;
    // An Nt call leaves the thread's error alone.
    set_error(before);
    if closed { STATUS_SUCCESS } else { STATUS_INVALID_HANDLE }
}

/// A handle's two flags (class 4). What the kernel object behind it is
/// called, and how many handles it has, are not kept.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQueryObject(
    handle: Handle, class: u32, into: *mut u8, room: u32, needed: *mut u32,
) -> i32 {
    const HANDLE_FLAGS: u32 = 4;
    if class != HANDLE_FLAGS {
        return STATUS_INVALID_INFO_CLASS;
    }
    if handles::kind_of(handle).is_none() && path_of(handle).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    unsafe {
        if !needed.is_null() {
            needed.write_unaligned(2);
        }
        if into.is_null() || room != 2 {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        let flags = handles::flags_of(handle);
        into.write((flags & handles::HANDLE_FLAG_INHERIT != 0) as u8);
        into.add(1).write((flags & handles::HANDLE_FLAG_PROTECT_FROM_CLOSE != 0) as u8);
    }
    STATUS_SUCCESS
}

/// `\Registry\User\<this user>`, in a buffer `RtlFreeUnicodeString` frees.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlFormatCurrentUserKeyPath(out: *mut u8) -> i32 {
    const START: &[u8] = b"\\REGISTRY\\USER\\";
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let n = START.len() + USER.len();
    let buffer = heap_alloc(2 * (n + 1)) as *mut u16;
    if buffer.is_null() {
        return STATUS_NO_MEMORY;
    }
    unsafe {
        for (i, &b) in START.iter().chain(USER).chain(b"\0").enumerate() {
            buffer.add(i).write(b as u16);
        }
        (out as *mut u16).write_unaligned(2 * n as u16);
        (out.add(2) as *mut u16).write_unaligned(2 * (n as u16 + 1));
        (out.add(8) as *mut u64).write_unaligned(buffer as u64);
    }
    STATUS_SUCCESS
}

/// The last status a Win32 call turned into an error, from where the
/// thread block keeps it. Nothing here writes one, so it is what the
/// program's own code last put there, or success.
#[unsafe(no_mangle)]
pub extern "win64" fn RtlGetLastNtStatus() -> i32 {
    const LAST_STATUS: usize = 0x1250;
    unsafe { (loader::teb().add(LAST_STATUS) as *const i32).read_volatile() }
}
