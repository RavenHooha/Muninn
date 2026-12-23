//! Every call that takes a file's name, in both spellings.
//!
//! These were spread over three files, each converting its own way: the
//! wide name narrowed into 64 bytes and refused past ASCII in
//! `CreateFileW`, narrowed into 260 with `?` for anything past Latin-1
//! in `CreateDirectoryW`, measured to 255 bytes in the narrow calls, and
//! passed to a kernel that refused anything over 64. A program could
//! name nothing longer than 64 bytes and nothing outside ASCII, and a
//! directory listing gave a long name back as its 8.3 alias. Now one
//! conversion, `winpath::to_kernel`, makes the kernel's path from any of
//! them, and the errors are the ones Windows gives.
//!
//! The narrow calls widen through the ANSI code page (437 here, as
//! `GetACP` says) and then are the wide ones, which is how Windows
//! builds them too. Both stop at MAX_PATH unless the path begins `\\?\`,
//! when they go to 32 767 units. Where Windows' answer was not certain,
//! `userland/pathtest` was run on Windows 11 and its answer is the one
//! given here.

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::winpath::{self, Rules, LONGEST_PATH};
use crate::{
    call, call_four, heap_alloc, heap_free, set_error, Handle, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
    GENERIC_WRITE, HANDLE_INVALID, REFUSED, SYS_ENTRY, SYS_MKDIR, SYS_OPEN, SYS_REMOVE,
    SYS_FILEINFO, SYS_RENAME, SYS_STAT, SYS_TRUNCATE,
};

pub use crate::winpath::ERROR_PATH_NOT_FOUND;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_NO_MORE_FILES: u32 = 18;
/// What Windows says about a change to a volume that cannot be written:
/// `STATUS_MEDIA_WRITE_PROTECTED` as a Win32 code.
pub const ERROR_WRITE_PROTECT: u32 = 19;
pub const ERROR_FILE_EXISTS: u32 = 80;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_INVALID_NAME: u32 = 123;
pub const ERROR_DIR_NOT_EMPTY: u32 = 145;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_DIRECTORY: u32 = 267;

const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

fn invalid() -> Handle {
    HANDLE_INVALID as Handle
}

// ---- memory for one call ---------------------------------------------

/// Heap memory for as long as one call needs it, given back when it
/// goes. A path can be 98 kilobytes in the kernel's spelling, which is
/// not a thing to put on a program's stack.
pub struct Scratch<T: Copy> {
    at: *mut T,
    len: usize,
}

impl<T: Copy> Scratch<T> {
    pub fn new(len: usize) -> Option<Self> {
        let bytes = len.max(1) * core::mem::size_of::<T>();
        let at = heap_alloc(bytes) as *mut T;
        if at.is_null() {
            return None;
        }
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, bytes) };
        Some(Scratch { at, len })
    }
    pub fn get(&self) -> &[T] {
        unsafe { core::slice::from_raw_parts(self.at, self.len) }
    }
    pub fn get_mut(&mut self) -> &mut [T] {
        unsafe { core::slice::from_raw_parts_mut(self.at, self.len) }
    }
}

impl<T: Copy> Drop for Scratch<T> {
    fn drop(&mut self) {
        heap_free(self.at as *mut u8);
    }
}

// ---- names in, paths out ---------------------------------------------

/// How long a wide string is, stopping one past `most`.
fn wide_len(s: *const u16, most: usize) -> usize {
    let mut n = 0;
    while n <= most && unsafe { s.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    n
}

/// How long a narrow string is, stopping one past `most`.
fn narrow_len(s: *const u8, most: usize) -> usize {
    let mut n = 0;
    while n <= most && unsafe { s.add(n).read() } != 0 {
        n += 1;
    }
    n
}

/// A path in the kernel's spelling, NUL-terminated for the one call
/// (`rename`'s second name) that measures its own.
pub struct KernelPath {
    buf: Scratch<u8>,
    len: usize,
}

impl KernelPath {
    pub fn bytes(&self) -> &[u8] {
        &self.buf.get()[..self.len]
    }
    fn at(&self) -> u64 {
        self.buf.at as u64
    }
    fn n(&self) -> u64 {
        self.len as u64
    }
}

/// The kernel's path for a wide name, or the error the call fails with.
pub fn from_wide(name: *const u16, rules: Rules) -> Result<KernelPath, u32> {
    if name.is_null() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let n = wide_len(name, LONGEST_PATH);
    if n > LONGEST_PATH {
        return Err(winpath::ERROR_FILENAME_EXCED_RANGE);
    }
    from_units(unsafe { core::slice::from_raw_parts(name, n) }, rules)
}

fn from_units(units: &[u16], rules: Rules) -> Result<KernelPath, u32> {
    // An empty name names nothing, and Windows says so this way.
    if units.is_empty() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let mut buf = Scratch::new(winpath::room_for(units.len()) + 1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let len = winpath::to_kernel(units, rules, buf.get_mut())?;
    buf.get_mut()[len] = 0;
    Ok(KernelPath { buf, len })
}

/// A narrow name widened through the ANSI code page, as the narrow calls
/// take it, NUL-terminated: the units and how many there are before the
/// NUL. Then it is held to exactly what a wide name is held to. A
/// narrow call's name was once converted into a MAX_PATH buffer on
/// Windows, but Windows 11 converts it whole - a narrow `\\?\` path
/// past MAX_PATH reaches the filesystem there, which `userland/pathtest`
/// checked - so nothing here cuts it shorter.
pub fn widen_ansi(name: *const u8) -> Result<(Scratch<u16>, usize), u32> {
    if name.is_null() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let n = narrow_len(name, LONGEST_PATH);
    if n > LONGEST_PATH {
        return Err(winpath::ERROR_FILENAME_EXCED_RANGE);
    }
    let mut wide = Scratch::new(n + 1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    for (i, u) in wide.get_mut()[..n].iter_mut().enumerate() {
        *u = winpath::wide_from_ansi(unsafe { name.add(i).read() });
    }
    Ok((wide, n))
}

pub fn from_ansi(name: *const u8, rules: Rules) -> Result<KernelPath, u32> {
    let (wide, n) = widen_ansi(name)?;
    from_units(&wide.get()[..n], rules)
}

/// What is there: a directory or not, and its size.
fn stat(path: &[u8]) -> Option<(bool, u64)> {
    let mut size = 0u64;
    match unsafe { call(SYS_STAT, path.as_ptr() as u64, path.len() as u64, &mut size as *mut u64 as u64) } {
        REFUSED => None,
        1 => Some((true, 0)),
        _ => Some((false, size)),
    }
}

/// Whether a path is on a volume that cannot be written - the laptop's
/// Windows drive, read-only from here. Asked before a change is tried,
/// so the program gets Windows' own reason for the refusal rather than
/// "access denied" or, worse, a handle that fails at the first write.
fn read_only(path: &KernelPath) -> bool {
    unsafe { call_four(SYS_FILEINFO, 1, path.at(), path.n(), 0) == 0 }
}

/// What `SYS_FILEINFO` says about a path: attributes, flags (bit 0 a
/// directory, bit 1 read-only volume), size, and created, written,
/// accessed and changed times.
fn file_info(path: &[u8]) -> Option<(u32, u32, u64, [u64; 4])> {
    let mut out = [0u8; 48];
    if unsafe { call_four(SYS_FILEINFO, 0, path.as_ptr() as u64, path.len() as u64, out.as_mut_ptr() as u64) } != 0 {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes([out[at], out[at + 1], out[at + 2], out[at + 3]]);
    let u64_at = |at: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&out[at..at + 8]);
        u64::from_le_bytes(b)
    };
    Some((u32_at(0), u32_at(4), u64_at(8), [u64_at(16), u64_at(24), u64_at(32), u64_at(40)]))
}

/// Which of Windows' two "not there" errors a missing path gets: the
/// file is missing if its directory is there, and the path is if not.
fn missing(path: &KernelPath) -> u32 {
    let (dir, _) = winpath::split_last(path.bytes());
    if dir == b"\\" || matches!(stat(dir), Some((true, _))) {
        winpath::ERROR_FILE_NOT_FOUND
    } else {
        ERROR_PATH_NOT_FOUND
    }
}

fn fail<T>(code: u32, value: T) -> T {
    set_error(code);
    value
}

// ---- opening ---------------------------------------------------------

const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;

/// A name that asks for a device rather than a file, as written - the
/// spelling `\\.\audio` is not a path and must not be rewritten as one.
fn device(name: *const u16) -> Option<([u8; 16], usize)> {
    let mut narrow = [0u8; 16];
    let mut n = 0;
    loop {
        let u = unsafe { name.add(n).read_unaligned() };
        if u == 0 {
            break;
        }
        if u >= 0x80 || n == narrow.len() {
            return None;
        }
        narrow[n] = u as u8;
        n += 1;
    }
    crate::device_name(&narrow, n).then_some((narrow, n))
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateFileW(
    name: *const u16,
    access: u32,
    _share: u32,
    _security: *mut c_void,
    disposition: u32,
    _flags: u32,
    _template: Handle,
) -> Handle {
    if name.is_null() {
        return fail(ERROR_INVALID_PARAMETER, invalid());
    }
    if !(CREATE_NEW..=TRUNCATE_EXISTING).contains(&disposition) {
        return fail(ERROR_INVALID_PARAMETER, invalid());
    }
    // A device is opened, not created. The write path below makes the
    // file if there is none, which is right for a file and wrong for a
    // thing that already exists and is not a file - so this comes first.
    if let Some((narrow, n)) = device(name) {
        let h = unsafe { call(SYS_OPEN, narrow.as_ptr() as u64, n as u64, 0) };
        if h == 0 || h == REFUSED {
            return fail(winpath::ERROR_FILE_NOT_FOUND, invalid());
        }
        set_error(ERROR_SUCCESS);
        return h as Handle;
    }
    match from_wide(name, winpath::OPEN) {
        Ok(path) => open(path, access, disposition),
        Err(e) => fail(e, invalid()),
    }
}

/// `CreateFileW` once the name is a path.
///
/// The dispositions are honoured as far as the filesystem lets them be
/// told apart. A file that is to be created is created when the handle
/// is opened, empty, as on Windows; it used to appear only at the first
/// write, so a file opened and closed with nothing written was never
/// there, and `CREATE_NEW` could not refuse a name that was taken.
fn open(path: KernelPath, access: u32, disposition: u32) -> Handle {
    let there = stat(path.bytes());
    let for_writing = access & GENERIC_WRITE != 0;
    // Anything that would change the file - writing it, creating it,
    // emptying it - on a volume that cannot be changed.
    let changes = for_writing
        || matches!((there, disposition), (None, CREATE_NEW | CREATE_ALWAYS | OPEN_ALWAYS))
        || matches!((there, disposition), (Some(_), CREATE_ALWAYS | TRUNCATE_EXISTING));
    if changes && read_only(&path) {
        return fail(ERROR_WRITE_PROTECT, invalid());
    }
    match (there, disposition) {
        (Some(_), CREATE_NEW) => return fail(ERROR_FILE_EXISTS, invalid()),
        (None, OPEN_EXISTING | TRUNCATE_EXISTING) => return fail(missing(&path), invalid()),
        (None, _) => {
            let why = missing(&path);
            if why == ERROR_PATH_NOT_FOUND {
                return fail(why, invalid());
            }
            if unsafe { call(SYS_TRUNCATE, path.at(), path.n(), 0) } == REFUSED {
                return fail(ERROR_ACCESS_DENIED, invalid());
            }
        }
        // `CREATE_ALWAYS` and `TRUNCATE_EXISTING` both mean the file
        // starts empty, which is what `"w"` means to a C program.
        (Some((false, _)), CREATE_ALWAYS | TRUNCATE_EXISTING) => {
            if unsafe { call(SYS_TRUNCATE, path.at(), path.n(), 0) } == REFUSED {
                return fail(ERROR_ACCESS_DENIED, invalid());
            }
        }
        (Some((true, _)), CREATE_ALWAYS | TRUNCATE_EXISTING) => {
            return fail(ERROR_ACCESS_DENIED, invalid());
        }
        _ => {}
    }
    // Success that found the file already there says so, for the two
    // dispositions where that is news.
    let existed = there.is_some() && matches!(disposition, CREATE_ALWAYS | OPEN_ALWAYS);
    let done = if existed { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS };

    // A handle opened for writing is a name: the filesystem appends to a
    // name, so the name is what has to be kept. One opened for reading
    // is the kernel's own.
    if for_writing {
        if matches!(there, Some((true, _))) {
            return fail(ERROR_ACCESS_DENIED, invalid());
        }
        return match remember_name(path) {
            Some(h) => fail(done, h),
            None => fail(ERROR_NOT_ENOUGH_MEMORY, invalid()),
        };
    }
    let h = unsafe { call(SYS_OPEN, path.at(), path.n(), 0) };
    if h == 0 || h == REFUSED {
        return fail(if stat(path.bytes()).is_some() { ERROR_ACCESS_DENIED } else { missing(&path) }, invalid());
    }
    fail(done, h as Handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileA(
    name: *const u8,
    access: u32,
    share: u32,
    security: *mut c_void,
    disposition: u32,
    flags: u32,
    template: Handle,
) -> Handle {
    match widen_ansi(name) {
        Ok((_, 0)) => fail(ERROR_PATH_NOT_FOUND, invalid()),
        Ok((wide, _)) => CreateFileW(wide.get().as_ptr(), access, share, security, disposition, flags, template),
        Err(e) => fail(e, invalid()),
    }
}

// ---- handles that are names ------------------------------------------

/// Names of files open for writing, and the handles that stand for them.
///
/// A handle for writing is not the kernel's: the filesystem can append
/// to a *name*, so the name is what has to be kept, and the handle is an
/// index into this table marked so it cannot be mistaken for a kernel
/// one. Each slot holds the heap block of a `KernelPath`'s bytes, its
/// length in the word in front, claimed and released atomically because
/// a program's threads open files at the same time.
///
/// There were eight slots of 64 bytes, and nothing ever gave one back:
/// `CloseHandle` passed the handle to the kernel, which had never heard
/// of it. A program's ninth file opened for writing failed for want of
/// memory, however many it had closed.
pub const WRITE_HANDLE_MARK: usize = 0x7700_0000;
const MAX_WRITABLE: usize = 256;
static WRITABLE: [AtomicUsize; MAX_WRITABLE] = [const { AtomicUsize::new(0) }; MAX_WRITABLE];

fn remember_name(path: KernelPath) -> Option<Handle> {
    let len = path.len;
    let block = heap_alloc(8 + len + 1);
    if block.is_null() {
        return None;
    }
    unsafe {
        (block as *mut usize).write_unaligned(len);
        core::ptr::copy_nonoverlapping(path.bytes().as_ptr(), block.add(8), len);
        block.add(8 + len).write(0);
    }
    for (i, slot) in WRITABLE.iter().enumerate() {
        if slot.compare_exchange(0, block as usize, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return Some((WRITE_HANDLE_MARK | i) as Handle);
        }
    }
    heap_free(block);
    None
}

/// The name behind a writing handle, or `None` if this is not one.
pub fn name_of_handle(handle: Handle) -> Option<&'static [u8]> {
    let h = handle as usize;
    if h & 0xFF00_0000 != WRITE_HANDLE_MARK {
        return None;
    }
    let block = WRITABLE.get(h & 0x00FF_FFFF)?.load(Ordering::Acquire) as *const u8;
    if block.is_null() {
        return None;
    }
    unsafe {
        let len = (block as *const usize).read_unaligned();
        Some(core::slice::from_raw_parts(block.add(8), len))
    }
}

/// Gives a writing handle's slot back. False if it was not one.
pub fn forget_name(handle: Handle) -> bool {
    let h = handle as usize;
    if h & 0xFF00_0000 != WRITE_HANDLE_MARK {
        return false;
    }
    let Some(slot) = WRITABLE.get(h & 0x00FF_FFFF) else { return false };
    let block = slot.swap(0, Ordering::AcqRel);
    if block == 0 {
        return false;
    }
    heap_free(block as *mut u8);
    true
}

/// The size of the file a writing handle names, which the kernel cannot
/// say from the handle because it has never seen it.
pub fn size_of_named(handle: Handle) -> Option<u64> {
    stat(name_of_handle(handle)?).map(|(_, size)| size)
}

// ---- what is there ---------------------------------------------------

fn attributes(path: &KernelPath) -> u32 {
    match file_info(path.bytes()) {
        Some((attributes, _, _, _)) => attributes,
        None => fail(missing(path), INVALID_FILE_ATTRIBUTES),
    }
}

/// Asks the kernel what something is. A program calls this constantly -
/// to test existence, to tell a file from a directory - and answering
/// "normal file" for everything would make every `if (isdir)` wrong.
#[unsafe(no_mangle)]
pub extern "win64" fn GetFileAttributesW(name: *const u16) -> u32 {
    match from_wide(name, winpath::OPEN) {
        Ok(p) => attributes(&p),
        Err(e) => fail(e, INVALID_FILE_ATTRIBUTES),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileAttributesA(name: *const u8) -> u32 {
    match from_ansi(name, winpath::OPEN) {
        Ok(p) => attributes(&p),
        Err(e) => fail(e, INVALID_FILE_ATTRIBUTES),
    }
}

/// `WIN32_FILE_ATTRIBUTE_DATA`: attributes, three times, the size in two
/// halves - high first. The times are zero, because inventing one is
/// worse than a zero a program can recognise. The size is the record's,
/// which a program reading a file it is about to load relies on.
fn attribute_data(path: &KernelPath, level: u32, into: *mut c_void) -> i32 {
    if level != 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let Some((attributes, _, size, times)) = file_info(path.bytes()) else {
        return fail(missing(path), 0);
    };
    if !into.is_null() {
        let p = into as *mut u8;
        unsafe {
            core::ptr::write_bytes(p, 0, 36);
            (p as *mut u32).write_unaligned(attributes);
            // Created, last accessed, last written: zero on a volume
            // that keeps none here (FAT, for now), real on NTFS.
            (p.add(4) as *mut u64).write_unaligned(times[0]);
            (p.add(12) as *mut u64).write_unaligned(times[2]);
            (p.add(20) as *mut u64).write_unaligned(times[1]);
            (p.add(28) as *mut u32).write_unaligned((size >> 32) as u32);
            (p.add(32) as *mut u32).write_unaligned(size as u32);
        }
    }
    set_error(ERROR_SUCCESS);
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetFileAttributesExW(name: *const u16, level: u32, into: *mut c_void) -> i32 {
    match from_wide(name, winpath::OPEN) {
        Ok(p) => attribute_data(&p, level, into),
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFileAttributesExA(name: *const u8, level: u32, into: *mut c_void) -> i32 {
    match from_ansi(name, winpath::OPEN) {
        Ok(p) => attribute_data(&p, level, into),
        Err(e) => fail(e, 0),
    }
}

// ---- making and unmaking ---------------------------------------------

fn delete(path: &KernelPath) -> i32 {
    match stat(path.bytes()) {
        None => fail(missing(path), 0),
        // A directory is RemoveDirectory's to delete.
        Some((true, _)) => fail(ERROR_ACCESS_DENIED, 0),
        Some((false, _)) => {
            if read_only(path) {
                return fail(ERROR_WRITE_PROTECT, 0);
            }
            if unsafe { call(SYS_REMOVE, path.at(), path.n(), 0) } == 0 {
                fail(ERROR_SUCCESS, 1)
            } else {
                fail(ERROR_ACCESS_DENIED, 0)
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteFileW(name: *const u16) -> i32 {
    match from_wide(name, winpath::OPEN) {
        Ok(p) => delete(&p),
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteFileA(name: *const u8) -> i32 {
    match from_ansi(name, winpath::OPEN) {
        Ok(p) => delete(&p),
        Err(e) => fail(e, 0),
    }
}

fn remove_directory(path: &KernelPath) -> i32 {
    match stat(path.bytes()) {
        None => fail(missing(path), 0),
        Some((false, _)) => fail(ERROR_DIRECTORY, 0),
        Some((true, _)) => {
            if path.bytes() == b"\\" {
                return fail(ERROR_ACCESS_DENIED, 0);
            }
            if read_only(path) {
                return fail(ERROR_WRITE_PROTECT, 0);
            }
            // The filesystem refuses a directory with anything in it,
            // which is the one reason left for this to fail.
            if unsafe { call(SYS_REMOVE, path.at(), path.n(), 0) } == 0 {
                fail(ERROR_SUCCESS, 1)
            } else {
                fail(ERROR_DIR_NOT_EMPTY, 0)
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn RemoveDirectoryW(name: *const u16) -> i32 {
    match from_wide(name, winpath::OPEN) {
        Ok(p) => remove_directory(&p),
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RemoveDirectoryA(name: *const u8) -> i32 {
    match from_ansi(name, winpath::OPEN) {
        Ok(p) => remove_directory(&p),
        Err(e) => fail(e, 0),
    }
}

fn make_directory(path: &KernelPath) -> i32 {
    if stat(path.bytes()).is_some() {
        return fail(ERROR_ALREADY_EXISTS, 0);
    }
    if missing(path) == ERROR_PATH_NOT_FOUND {
        return fail(ERROR_PATH_NOT_FOUND, 0);
    }
    if read_only(path) {
        return fail(ERROR_WRITE_PROTECT, 0);
    }
    if unsafe { call(SYS_MKDIR, path.at(), path.n(), 0) } == 0 {
        fail(ERROR_SUCCESS, 1)
    } else {
        // The name has been checked and the parent is there, so what is
        // left is a name FAT reserves (`CON`) or a full disk.
        fail(ERROR_ACCESS_DENIED, 0)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDirectoryW(name: *const u16, _security: *mut c_void) -> i32 {
    match from_wide(name, winpath::MAKE_DIRECTORY) {
        Ok(p) => make_directory(&p),
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDirectoryA(name: *const u8, _security: *mut c_void) -> i32 {
    match from_ansi(name, winpath::MAKE_DIRECTORY) {
        Ok(p) => make_directory(&p),
        Err(e) => fail(e, 0),
    }
}

const MOVEFILE_REPLACE_EXISTING: u32 = 1;

/// Renaming, which the filesystem does within a directory.
///
/// Both names are whole paths, as Windows takes them. The new one used
/// to go to the kernel as it was, and the filesystem refuses a new name
/// with a separator in it - so `MoveFileEx("dir\\a", "dir\\b")`, which
/// is how every program spells a rename, failed. A move to another
/// directory still does: it needs a record written in one directory and
/// removed from another, which the filesystem does not do yet, and
/// refusing is better than half of it.
fn rename(from: &KernelPath, to: &KernelPath, flags: u32) -> i32 {
    let Some(source) = stat(from.bytes()) else {
        return fail(missing(from), 0);
    };
    if read_only(from) || read_only(to) {
        return fail(ERROR_WRITE_PROTECT, 0);
    }
    let (from_dir, _) = winpath::split_last(from.bytes());
    let (to_dir, leaf) = winpath::split_last(to.bytes());
    if leaf.is_empty() {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    if !winpath::same_path(from_dir, to_dir) {
        return fail(if matches!(stat(to_dir), Some((true, _))) { ERROR_NOT_SUPPORTED } else { ERROR_PATH_NOT_FOUND }, 0);
    }
    // Onto something else that is there: refused, or replaced if asked
    // and it is a file. Onto itself under another case is a rename.
    if !winpath::same_path(from.bytes(), to.bytes()) {
        if let Some((directory, _)) = stat(to.bytes()) {
            if flags & MOVEFILE_REPLACE_EXISTING == 0 {
                return fail(ERROR_ALREADY_EXISTS, 0);
            }
            if directory || source.0 {
                return fail(ERROR_ACCESS_DENIED, 0);
            }
            if unsafe { call(SYS_REMOVE, to.at(), to.n(), 0) } != 0 {
                return fail(ERROR_ACCESS_DENIED, 0);
            }
        }
    }
    // The kernel measures the new name to its NUL, and takes only the
    // name: the directory is the old one's.
    let mut leaf_z = match Scratch::<u8>::new(leaf.len() + 1) {
        Some(s) => s,
        None => return fail(ERROR_NOT_ENOUGH_MEMORY, 0),
    };
    leaf_z.get_mut()[..leaf.len()].copy_from_slice(leaf);
    if unsafe { call(SYS_RENAME, from.at(), from.n(), leaf_z.at as u64) } == 0 {
        fail(ERROR_SUCCESS, 1)
    } else {
        fail(ERROR_ACCESS_DENIED, 0)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32 {
    let a = match from_wide(from, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return fail(e, 0),
    };
    let b = match from_wide(to, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return fail(e, 0),
    };
    rename(&a, &b, flags)
}

#[unsafe(no_mangle)]
pub extern "win64" fn MoveFileW(from: *const u16, to: *const u16) -> i32 {
    MoveFileExW(from, to, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> i32 {
    let a = match from_ansi(from, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return fail(e, 0),
    };
    let b = match from_ansi(to, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return fail(e, 0),
    };
    rename(&a, &b, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MoveFileA(from: *const u8, to: *const u8) -> i32 {
    unsafe { MoveFileExA(from, to, 0) }
}

// ---- names out -------------------------------------------------------

/// Writes `units` into a caller's wide buffer the Win32 way: if it fits
/// with its NUL, write it and return the length; if not, write nothing
/// and return the room it needs, NUL included.
fn answer(units: &[u16], into: *mut u16, room: u32) -> u32 {
    let n = units.len();
    if into.is_null() || (room as usize) < n + 1 {
        return n as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), into, n);
        into.add(n).write_unaligned(0);
    }
    n as u32
}

/// The same into a narrow buffer, through the ANSI code page, `?` for
/// anything it does not have. Code page 437 is one byte a unit, so the
/// lengths are the wide ones.
fn answer_ansi(units: &[u16], into: *mut u8, room: u32) -> u32 {
    let n = units.len();
    if into.is_null() || (room as usize) < n + 1 {
        return n as u32 + 1;
    }
    unsafe {
        for (i, &u) in units.iter().enumerate() {
            into.add(i).write(winpath::ansi_from_wide(u).unwrap_or(b'?'));
        }
        into.add(n).write(0);
    }
    n as u32
}

/// The full path of a name, in a heap buffer: `C:` and the rewritten
/// path, with a trailing separator kept if it had one. A `\\?\` path is
/// already as full as it gets and comes back as it went in.
///
/// It used to come back exactly as it went in, always - "one directory,
/// so a name is a full path" - and a program that rewrote `..` itself,
/// or compared a full path against one it built, got a different answer
/// from the one Windows gives.
fn full_path(units: &[u16]) -> Result<(Scratch<u16>, usize), u32> {
    if units.is_empty() {
        return Err(ERROR_INVALID_NAME);
    }
    if winpath::verbatim(units) {
        let mut out = Scratch::new(units.len()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        out.get_mut().copy_from_slice(units);
        return Ok((out, units.len()));
    }
    let k = from_units(units, winpath::REWRITE)?;
    let trailing = units.last().is_some_and(|&u| u == b'\\' as u16 || u == b'/' as u16) && k.bytes() != b"\\";
    let n = 2 + winpath::utf16_len(k.bytes()) + trailing as usize;
    let mut out = Scratch::new(n).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let o = out.get_mut();
    o[0] = b'C' as u16;
    o[1] = b':' as u16;
    winpath::utf16_from_utf8(k.bytes(), &mut o[2..]);
    if trailing {
        o[n - 1] = b'\\' as u16;
    }
    Ok((out, n))
}

/// Where the last part of a full path begins, for `GetFullPathName`'s
/// `file_part`: after the last separator, or nowhere if it ends in one.
fn last_part(units: &[u16]) -> Option<usize> {
    let at = units.iter().rposition(|&u| u == b'\\' as u16).map_or(0, |p| p + 1);
    (at < units.len()).then_some(at)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetFullPathNameW(
    name: *const u16,
    buffer_len: u32,
    buffer: *mut u16,
    file_part: *mut *mut u16,
) -> u32 {
    if name.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let n = wide_len(name, LONGEST_PATH);
    if n > LONGEST_PATH {
        return fail(winpath::ERROR_FILENAME_EXCED_RANGE, 0);
    }
    let (full, len) = match full_path(unsafe { core::slice::from_raw_parts(name, n) }) {
        Ok(f) => f,
        Err(e) => return fail(e, 0),
    };
    let units = &full.get()[..len];
    let got = answer(units, buffer, buffer_len);
    if got as usize == len && !file_part.is_null() {
        unsafe { *file_part = last_part(units).map_or(core::ptr::null_mut(), |at| buffer.add(at)) };
    }
    got
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetFullPathNameA(
    name: *const u8,
    size: u32,
    into: *mut u8,
    part: *mut *mut u8,
) -> u32 {
    let (wide, n) = match widen_ansi(name) {
        Ok(w) => w,
        Err(e) => return fail(e, 0),
    };
    let (full, len) = match full_path(&wide.get()[..n]) {
        Ok(f) => f,
        Err(e) => return fail(e, 0),
    };
    let units = &full.get()[..len];
    let got = answer_ansi(units, into, size);
    if got as usize == len && !part.is_null() {
        unsafe { *part = last_part(units).map_or(core::ptr::null_mut(), |at| into.add(at)) };
    }
    got
}

/// The program's own path: the first word of its command line, or the
/// first quoted string if it begins with a quote - which a path with a
/// space in it has to, and which this used to cut at the space.
fn own_path() -> &'static [u16] {
    let line = crate::GetCommandLineW();
    let n = wide_len(line, 32_767);
    let all = unsafe { core::slice::from_raw_parts(line, n) };
    if all.first() == Some(&(b'"' as u16)) {
        let rest = &all[1..];
        let end = rest.iter().position(|&u| u == b'"' as u16).unwrap_or(rest.len());
        return &rest[..end];
    }
    let end = all.iter().position(|&u| u == b' ' as u16 || u == b'\t' as u16).unwrap_or(all.len());
    &all[..end]
}

/// `GetModuleFileName`'s convention, which is not the usual one: a name
/// that does not fit is written cut short and NUL-terminated, the
/// return is the room, and the error says it was cut.
fn module_answer(units: &[u16], room: u32, mut put: impl FnMut(usize, u16)) -> u32 {
    if room == 0 {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let room = room as usize;
    let n = units.len().min(room - 1);
    for (i, &u) in units[..n].iter().enumerate() {
        put(i, u);
    }
    put(n, 0);
    if units.len() >= room {
        return fail(ERROR_INSUFFICIENT_BUFFER, room as u32);
    }
    fail(ERROR_SUCCESS, n as u32)
}

/// Every module is answered with the program's path: the loader keeps
/// no record of where a library was read from yet.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleFileNameW(_module: Handle, into: *mut u16, room: u32) -> u32 {
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    module_answer(own_path(), room, |i, u| unsafe { into.add(i).write_unaligned(u) })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleFileNameA(_module: Handle, into: *mut u8, room: u32) -> u32 {
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    module_answer(own_path(), room, |i, u| unsafe {
        into.add(i).write(if u == 0 { 0 } else { winpath::ansi_from_wide(u).unwrap_or(b'?') })
    })
}

// ---- finding files ---------------------------------------------------

/// `WIN32_FIND_DATAA`, which a program reads field by field. The offsets
/// are what matter: attributes first, three times, then the sizes, then
/// the name at 44.
#[repr(C)]
pub struct FindData {
    pub attributes: u32,
    // A `FILETIME` is two 32-bit words, not a 64-bit one. The
    // difference is four bytes of padding: Rust aligns a `u64` to
    // eight, so writing these as `u64` put the first one at offset 8
    // instead of 4 and moved the name from offset 44 to 48. A program
    // then read four bytes of the preceding field as the start of the
    // filename, found a zero there, and saw every entry as the empty
    // string - which is what `finddir` reported for all twenty files on
    // the volume.
    pub created: [u32; 2],
    pub accessed: [u32; 2],
    pub written: [u32; 2],
    pub size_high: u32,
    pub size_low: u32,
    pub reserved0: u32,
    pub reserved1: u32,
    pub name: [u8; 260],
    pub alternate: [u8; 14],
}

/// `WIN32_FIND_DATAW`: the same with the names in UTF-16.
#[repr(C)]
pub struct FindDataW {
    pub attributes: u32,
    pub created: [u32; 2],
    pub accessed: [u32; 2],
    pub written: [u32; 2],
    pub size_high: u32,
    pub size_low: u32,
    pub reserved0: u32,
    pub reserved1: u32,
    pub name: [u16; 260],
    pub alternate: [u16; 14],
}

/// What the kernel writes for one entry. The layout is the kernel's and
/// this file's to agree on (`SYS_ENTRY` in kernel/src/syscall.rs): the
/// size, a flag, the 8.3 alias and the long name, both UTF-8 and
/// NUL-terminated.
#[repr(C)]
struct Entry {
    size: u64,
    directory: u64,
    alias: [u8; 48],
    name: [u8; 768],
}

fn until_nul(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

/// A search in progress, in a heap block: which directory, the pattern,
/// and how far through the directory it has got. The position is kept
/// here rather than in the kernel, which is why the kernel's call takes
/// an index - a cursor in the kernel would be state per program that
/// something has to clean up when the program dies.
#[repr(C)]
struct Search {
    at: usize,
    dir_len: usize,
    pattern_len: usize,
    // Then the directory's bytes, then the pattern's units (aligned).
}

impl Search {
    fn dir(&self) -> &[u8] {
        unsafe {
            let base = (self as *const Search).add(1) as *const u8;
            core::slice::from_raw_parts(base, self.dir_len)
        }
    }
    fn pattern(&self) -> &[u16] {
        unsafe {
            let base = (self as *const Search).add(1) as *const u8;
            let at = (self.dir_len + 1) & !1;
            core::slice::from_raw_parts(base.add(at) as *const u16, self.pattern_len)
        }
    }
}

pub const SEARCH_MARK: usize = 0x5300_0000;
const MAX_SEARCHES: usize = 64;
static SEARCHES: [AtomicUsize; MAX_SEARCHES] = [const { AtomicUsize::new(0) }; MAX_SEARCHES];

fn search_of(handle: Handle) -> Option<&'static mut Search> {
    let h = handle as usize;
    if h & 0xFF00_0000 != SEARCH_MARK {
        return None;
    }
    let p = SEARCHES.get(h & 0xFF)?.load(Ordering::Acquire) as *mut Search;
    unsafe { p.as_mut() }
}

/// Fills `into` from the next entry at or after the search's position
/// that matches its pattern, by long name or by alias as Windows
/// matches. False when there are no more.
fn next_match(s: &mut Search, into: &mut FindDataW) -> bool {
    let mut e = Entry { size: 0, directory: 0, alias: [0; 48], name: [0; 768] };
    loop {
        let got = unsafe {
            call_four(SYS_ENTRY, s.dir().as_ptr() as u64, s.dir_len as u64, s.at as u64,
                      &mut e as *mut Entry as u64)
        };
        if got != 0 {
            return false;
        }
        s.at += 1;
        let name = until_nul(&e.name);
        let alias = until_nul(&e.alias);
        let mut wide = [0u16; 260];
        let n = winpath::utf16_from_utf8(name, &mut wide);
        if n >= wide.len() {
            continue;
        }
        let mut short = [0u16; 14];
        let m = winpath::utf16_from_utf8(alias, &mut short);
        let short_ok = m < short.len();
        if !winpath::matches(s.pattern(), &wide[..n])
            && !(short_ok && winpath::matches(s.pattern(), &short[..m]))
        {
            continue;
        }
        unsafe { core::ptr::write_bytes(into as *mut FindDataW as *mut u8, 0, core::mem::size_of::<FindDataW>()) };
        into.attributes = if e.directory & 1 != 0 { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        into.size_low = e.size as u32;
        into.size_high = (e.size >> 32) as u32;
        into.name[..n].copy_from_slice(&wide[..n]);
        // The alias only when it is a different name: Windows leaves the
        // field empty for a file whose name already is its 8.3 name.
        if short_ok && alias != name {
            into.alternate[..m].copy_from_slice(&short[..m]);
        }
        return true;
    }
}

fn find_first(path: KernelPath, into: &mut FindDataW) -> Handle {
    let (dir, last) = winpath::split_last(path.bytes());
    if last.is_empty() {
        return fail(winpath::ERROR_FILE_NOT_FOUND, invalid());
    }
    let units = winpath::utf16_len(last);
    let header = core::mem::size_of::<Search>();
    let block = heap_alloc(header + ((dir.len() + 1) & !1) + units * 2);
    if block.is_null() {
        return fail(ERROR_NOT_ENOUGH_MEMORY, invalid());
    }
    let s = block as *mut Search;
    unsafe {
        s.write(Search { at: 0, dir_len: dir.len(), pattern_len: units });
        let base = s.add(1) as *mut u8;
        core::ptr::copy_nonoverlapping(dir.as_ptr(), base, dir.len());
        let pat = core::slice::from_raw_parts_mut(base.add((dir.len() + 1) & !1) as *mut u16, units);
        winpath::utf16_from_utf8(last, pat);
    }
    let s = unsafe { &mut *s };
    if !next_match(s, into) {
        let why = if matches!(stat(s.dir()), Some((true, _))) { winpath::ERROR_FILE_NOT_FOUND } else { ERROR_PATH_NOT_FOUND };
        heap_free(block);
        return fail(why, invalid());
    }
    for (i, slot) in SEARCHES.iter().enumerate() {
        if slot.compare_exchange(0, block as usize, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return fail(ERROR_SUCCESS, (SEARCH_MARK | i) as Handle);
        }
    }
    heap_free(block);
    fail(ERROR_NOT_ENOUGH_MEMORY, invalid())
}

/// The wide record narrowed through the ANSI code page.
fn narrow_find(from: &FindDataW, into: *mut FindData) {
    unsafe {
        core::ptr::write_bytes(into as *mut u8, 0, core::mem::size_of::<FindData>());
        let into = &mut *into;
        into.attributes = from.attributes;
        into.size_high = from.size_high;
        into.size_low = from.size_low;
        for (i, &u) in from.name.iter().enumerate().take(259) {
            if u == 0 {
                break;
            }
            into.name[i] = winpath::ansi_from_wide(u).unwrap_or(b'?');
        }
        for (i, &u) in from.alternate.iter().enumerate().take(13) {
            if u == 0 {
                break;
            }
            into.alternate[i] = winpath::ansi_from_wide(u).unwrap_or(b'?');
        }
    }
}

fn zeroed_find() -> FindDataW {
    unsafe { core::mem::zeroed() }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindFirstFileW(pattern: *const u16, into: *mut FindDataW) -> Handle {
    if pattern.is_null() || into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, invalid());
    }
    match from_wide(pattern, winpath::SEARCH) {
        Ok(p) => find_first(p, unsafe { &mut *into }),
        Err(e) => fail(e, invalid()),
    }
}

/// The extended search, at the standard level: the fields the basic one
/// fills, which `FindExInfoBasic` is too, less the alias.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindFirstFileExW(
    pattern: *const u16, _level: u32, into: *mut FindDataW,
    _op: u32, _filter: *mut c_void, _flags: u32,
) -> Handle {
    unsafe { FindFirstFileW(pattern, into) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindFirstFileA(pattern: *const u8, into: *mut FindData) -> Handle {
    if pattern.is_null() || into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, invalid());
    }
    let path = match from_ansi(pattern, winpath::SEARCH) {
        Ok(p) => p,
        Err(e) => return fail(e, invalid()),
    };
    let mut wide = zeroed_find();
    let h = find_first(path, &mut wide);
    if h as u64 != HANDLE_INVALID {
        narrow_find(&wide, into);
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindNextFileW(handle: Handle, into: *mut FindDataW) -> i32 {
    let Some(s) = search_of(handle) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    // ERROR_NO_MORE_FILES, which is how a program knows to stop rather
    // than that something went wrong.
    if next_match(s, unsafe { &mut *into }) { fail(ERROR_SUCCESS, 1) } else { fail(ERROR_NO_MORE_FILES, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindNextFileA(handle: Handle, into: *mut FindData) -> i32 {
    let Some(s) = search_of(handle) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let mut wide = zeroed_find();
    if next_match(s, &mut wide) {
        narrow_find(&wide, into);
        fail(ERROR_SUCCESS, 1)
    } else {
        fail(ERROR_NO_MORE_FILES, 0)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindClose(handle: Handle) -> i32 {
    let h = handle as usize;
    if h & 0xFF00_0000 != SEARCH_MARK {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    let Some(slot) = SEARCHES.get(h & 0xFF) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let block = slot.swap(0, Ordering::AcqRel);
    if block == 0 {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    heap_free(block as *mut u8);
    1
}
