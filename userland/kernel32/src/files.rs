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
//! The narrow calls widen through the ANSI code page (1252, as
//! `GetACP` says) and then are the wide ones, which is how Windows
//! builds them too. Both stop at MAX_PATH unless the path begins `\\?\`,
//! when they go to 32 767 units. Where Windows' answer was not certain,
//! `userland/pathtest` was run on Windows 11 and its answer is the one
//! given here.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::codepage;
use crate::winpath::{self, Rules, LONGEST_PATH};
use crate::{
    call, call_four, heap_alloc, heap_free, set_error, Handle, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
    HANDLE_INVALID, REFUSED, SYS_LIST, SYS_MKDIR, SYS_OPEN, SYS_REMOVE,
    SYS_FILEINFO, SYS_RENAME, SYS_STAT,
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

pub fn from_units(units: &[u16], rules: Rules) -> Result<KernelPath, u32> {
    // An empty name names nothing, and Windows says so this way.
    if units.is_empty() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    // Where a relative name starts from. Most are not.
    let mut here = [0u8; crate::process::DIRECTORY_BYTES];
    let n = if winpath::relative(units) { crate::process::directory(&mut here) } else { 0 };
    let mut buf = Scratch::new(n + winpath::room_for(units.len()) + 1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let len = winpath::to_kernel(units, &here[..n], rules, buf.get_mut())?;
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
        *u = codepage::wide_from_ansi(unsafe { name.add(i).read() });
    }
    Ok((wide, n))
}

pub fn from_ansi(name: *const u8, rules: Rules) -> Result<KernelPath, u32> {
    let (wide, n) = widen_ansi(name)?;
    from_units(&wide.get()[..n], rules)
}

/// What is there: a directory or not, and its size.
pub fn stat(path: &[u8]) -> Option<(bool, u64)> {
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

/// Whether a file of this name could be written, for a program of this
/// system's own that asks before it promises: 1 if the path is, or would
/// be, on a volume of Muninn's own; 0 if it is on the laptop's Windows
/// volume, which is only read; and -1 if neither has it or the folder it
/// would be in. Not a Windows function: Windows has no such question, and
/// a program there finds out by trying. The file picker asks it so that a
/// folder nothing can be saved in says so while the person can still
/// choose another (kernel/src/vfs.rs, `writable`).
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_writable(name: *const u16) -> i32 {
    let Ok(path) = from_wide(name, winpath::OPEN) else { return -1 };
    match unsafe { call_four(SYS_FILEINFO, 1, path.at(), path.n(), 0) } {
        1 => 1,
        0 => 0,
        _ => -1,
    }
}

/// What `SYS_FILEINFO` says about a path: attributes, flags (bit 0 a
/// directory, bit 1 read-only volume), size, and created, written,
/// accessed and changed times.
pub(crate) fn file_info(path: &[u8]) -> Option<(u32, u32, u64, [u64; 4])> {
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

/// Whether the laptop's Windows installation is visible: a `\Windows`
/// directory on a volume that cannot be written, which is how the
/// Windows partition is mounted (read-only, three times over - see
/// ARCHITECTURE.md). A `Windows` directory somebody put on the stick is
/// not it. Asked once a process; the volumes do not change under it.
pub(crate) fn windows_tree() -> bool {
    static KNOWN: AtomicU32 = AtomicU32::new(0);
    match KNOWN.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let yes = matches!(file_info(b"\\Windows"), Some((_, flags, _, _)) if flags & 3 == 3);
            KNOWN.store(if yes { 2 } else { 1 }, Ordering::Relaxed);
            yes
        }
    }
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

// ---- what failed, said in the log ------------------------------------
//
// Every file call that fails says so in the boot log, once: the call,
// the name the program gave, what it asked for decoded, and the error it
// was given. A program that stops because a file would not open - a
// Unity player exits 127 when its log file will not open, saying only
// that - leaves the reason on the stick rather than nowhere. Bounded, so
// a program probing in a loop cannot fill the log: the first 200
// failures, and separately the first 100 of the calls programs use to
// ask whether something is there (`GetFileAttributes`, `FindFirstFile`),
// which fail as a matter of course.

const SYS_LOG: u64 = 52;
static FAILURES: AtomicU32 = AtomicU32::new(0);
static PROBES: AtomicU32 = AtomicU32::new(0);
const MOST_FAILURES: u32 = 200;
const MOST_PROBES: u32 = 100;

/// One line of the log being put together, cut short rather than split
/// inside a character.
pub struct Line {
    buf: [u8; 1000],
    n: usize,
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let mut b = [0u8; 4];
            let e = c.encode_utf8(&mut b);
            if self.n + e.len() > self.buf.len() {
                break;
            }
            self.buf[self.n..self.n + e.len()].copy_from_slice(e.as_bytes());
            self.n += e.len();
        }
        Ok(())
    }
}

impl Line {
    /// Plain text.
    pub fn text(&mut self, s: &str) {
        use core::fmt::Write;
        let _ = self.write_str(s);
    }

    /// A name the program gave in UTF-16, as text.
    pub fn wide(&mut self, name: *const u16) {
        use core::fmt::Write;
        if name.is_null() {
            let _ = self.write_str("(null)");
            return;
        }
        let n = wide_len(name, 400);
        self.units(unsafe { core::slice::from_raw_parts(name, n) });
    }

    pub fn units(&mut self, units: &[u16]) {
        use core::fmt::Write;
        let _ = self.write_char('"');
        for c in char::decode_utf16(units.iter().copied()) {
            let _ = self.write_char(c.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        let _ = self.write_char('"');
    }

    /// A name in the kernel's spelling, as text.
    pub fn path(&mut self, bytes: &[u8]) {
        use core::fmt::Write;
        let _ = self.write_char('"');
        let _ = self.write_str(core::str::from_utf8(bytes).unwrap_or("(not UTF-8)"));
        let _ = self.write_char('"');
    }

    /// A handle, and the name it was opened by if kernel32 knows it.
    pub fn handle(&mut self, h: Handle) {
        use core::fmt::Write;
        let _ = write!(self, "handle {:#x}", h as usize);
        if let Some(name) = handle_name(h) {
            let _ = self.write_char(' ');
            self.path(name);
        }
    }

    /// The error, by number and by name.
    pub fn error(&mut self, code: u32) {
        use core::fmt::Write;
        let _ = write!(self, " -> {} {}", code, error_name(code));
    }
}

fn error_name(code: u32) -> &'static str {
    match code {
        0 => "ERROR_SUCCESS",
        2 => "ERROR_FILE_NOT_FOUND",
        3 => "ERROR_PATH_NOT_FOUND",
        5 => "ERROR_ACCESS_DENIED",
        6 => "ERROR_INVALID_HANDLE",
        8 => "ERROR_NOT_ENOUGH_MEMORY",
        17 => "ERROR_NOT_SAME_DEVICE",
        18 => "ERROR_NO_MORE_FILES",
        19 => "ERROR_WRITE_PROTECT",
        32 => "ERROR_SHARING_VIOLATION",
        38 => "ERROR_HANDLE_EOF",
        50 => "ERROR_NOT_SUPPORTED",
        53 => "ERROR_BAD_NETPATH",
        80 => "ERROR_FILE_EXISTS",
        87 => "ERROR_INVALID_PARAMETER",
        112 => "ERROR_DISK_FULL",
        122 => "ERROR_INSUFFICIENT_BUFFER",
        123 => "ERROR_INVALID_NAME",
        131 => "ERROR_NEGATIVE_SEEK",
        145 => "ERROR_DIR_NOT_EMPTY",
        183 => "ERROR_ALREADY_EXISTS",
        206 => "ERROR_FILENAME_EXCED_RANGE",
        223 => "ERROR_FILE_TOO_LARGE",
        267 => "ERROR_DIRECTORY",
        1117 => "ERROR_IO_DEVICE",
        1175 => "ERROR_UNABLE_TO_REMOVE_REPLACED",
        1176 => "ERROR_UNABLE_TO_MOVE_REPLACEMENT",
        1177 => "ERROR_UNABLE_TO_MOVE_REPLACEMENT_2",
        1235 => "ERROR_REQUEST_ABORTED",
        4390 => "ERROR_NOT_A_REPARSE_POINT",
        _ => "",
    }
}

/// Writes one failure to the log if the budget for its kind allows.
/// `probe` is for the calls that ask whether something exists.
pub fn report(probe: bool, describe: impl FnOnce(&mut Line)) {
    use core::fmt::Write;
    let (count, most) = if probe { (&PROBES, MOST_PROBES) } else { (&FAILURES, MOST_FAILURES) };
    let k = count.fetch_add(1, Ordering::Relaxed);
    if k > most {
        return;
    }
    let mut line = Line { buf: [0; 1000], n: 0 };
    let _ = line.write_str("kernel32: ");
    if k == most {
        let _ = line.write_str(if probe {
            "further failed existence checks are not logged"
        } else {
            "further failed file calls are not logged"
        });
    } else {
        describe(&mut line);
    }
    unsafe { call(SYS_LOG, line.buf.as_ptr() as u64, line.n as u64, 0) };
}

/// What `CreateFile` was asked for, decoded.
fn describe_open(l: &mut Line, access: u32, share: u32, disposition: u32, flags: u32) {
    use core::fmt::Write;
    let named = |l: &mut Line, value: u32, names: &[(u32, &str)]| {
        let mut first = true;
        for &(bit, name) in names {
            if value & bit == bit && bit != 0 {
                let _ = l.write_str(if first { " " } else { "|" });
                let _ = l.write_str(name);
                first = false;
            }
        }
    };
    let _ = write!(l, " access={:#x}", access);
    named(l, access, &[(0x8000_0000, "GENERIC_READ"), (0x4000_0000, "GENERIC_WRITE"),
                       (0x2000_0000, "GENERIC_EXECUTE"), (0x1000_0000, "GENERIC_ALL"),
                       (0x0200_0000, "MAXIMUM_ALLOWED"), (0x1, "READ_DATA"), (0x2, "WRITE_DATA"),
                       (0x4, "APPEND_DATA"), (0x20, "EXECUTE"), (0x80, "READ_ATTRIBUTES"),
                       (0x100, "WRITE_ATTRIBUTES"), (0x1_0000, "DELETE"), (0x10_0000, "SYNCHRONIZE")]);
    let _ = write!(l, " share={:#x}", share);
    named(l, share, &[(1, "READ"), (2, "WRITE"), (4, "DELETE")]);
    let _ = write!(l, " disposition={}", match disposition {
        CREATE_NEW => "CREATE_NEW",
        CREATE_ALWAYS => "CREATE_ALWAYS",
        OPEN_EXISTING => "OPEN_EXISTING",
        OPEN_ALWAYS => "OPEN_ALWAYS",
        TRUNCATE_EXISTING => "TRUNCATE_EXISTING",
        _ => "(invalid)",
    });
    let _ = write!(l, " flags={:#x}", flags);
    named(l, flags, &[(0x1, "READONLY"), (0x2, "HIDDEN"), (0x4, "SYSTEM"), (0x20, "ARCHIVE"),
                      (0x80, "NORMAL"), (0x100, "TEMPORARY"), (0x8000_0000, "WRITE_THROUGH"),
                      (0x4000_0000, "OVERLAPPED"), (0x2000_0000, "NO_BUFFERING"),
                      (0x1000_0000, "RANDOM_ACCESS"), (0x0800_0000, "SEQUENTIAL_SCAN"),
                      (0x0400_0000, "DELETE_ON_CLOSE"), (0x0200_0000, "BACKUP_SEMANTICS"),
                      (0x0100_0000, "POSIX_SEMANTICS")]);
}

// ---- handles on files -------------------------------------------------
//
// A file handle is the kernel's own number for an open of the file, and
// every operation on it is the kernel's: reading and writing at the
// position or at an offset, seeking past the end, the size, setting the
// end, flushing, sharing. It used to be two kinds: a kernel handle that
// could only read, and for writing a name kept here, under a mark, that
// each write appended to - so nothing could be written anywhere but the
// end, no handle could both read and write, and `SetEndOfFile` failed.

const SYS_FOPEN: u64 = 80;
pub const SYS_WRITE_AT: u64 = 81;
pub const SYS_READ_AT: u64 = 82;
pub const SYS_SET_LEN: u64 = 83;
pub const SYS_FLUSH: u64 = 84;
pub const SYS_FCTL: u64 = 85;
/// `SYS_WRITE_AT`'s and `SYS_READ_AT`'s offsets that are not offsets.
pub const AT_END: u64 = u64::MAX;
pub const AT_POSITION: u64 = u64::MAX - 1;

/// The kernel's access bits (`vfs::READ` and the rest).
const K_READ: u32 = 1;
const K_WRITE: u32 = 2;
const K_APPEND: u32 = 4;
const K_DELETE: u32 = 8;
/// And its flags.
const K_DELETE_ON_CLOSE: u32 = 1;
pub(crate) const K_OVERLAPPED: u32 = 2;
const K_WRITE_THROUGH: u32 = 4;
/// The kernel's word for FILE_FLAG_BACKUP_SEMANTICS: a directory's own
/// handle is asked for.
const K_AS_DIRECTORY: u32 = 8;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// The Win32 error behind a refused file call: the kernel answers the
/// calls from 80 up, and `SYS_SEEK`, `SYS_REMOVE` and `SYS_RENAME`, with
/// `u64::MAX - code`. Plain REFUSED is code 0, for which the caller has
/// its own best guess.
pub fn refusal(answer: u64) -> Option<u32> {
    (answer >= u64::MAX - 0xFFFF).then(|| (u64::MAX - answer) as u32)
}

/// Whether a handle is a number the kernel gave for an open file: small,
/// with no mark in its high byte, and not one of the standard three.
pub fn is_file(h: Handle) -> bool {
    let v = h as u64;
    (3..0x0100_0000).contains(&v)
}

/// The names files were opened by, by handle number, for the log: a
/// failure on a handle says which file it was. Only for the first few
/// hundred numbers, which is every handle a program has in practice.
const NAMED: usize = 512;
static NAMES: [AtomicUsize; NAMED] = [const { AtomicUsize::new(0) }; NAMED];

fn remember_name(h: Handle, path: &[u8]) {
    let Some(slot) = NAMES.get(h as usize) else { return };
    let block = heap_alloc(8 + path.len());
    if block.is_null() {
        return;
    }
    unsafe {
        (block as *mut usize).write_unaligned(path.len());
        core::ptr::copy_nonoverlapping(path.as_ptr(), block.add(8), path.len());
    }
    let old = slot.swap(block as usize, Ordering::AcqRel);
    if old != 0 {
        heap_free(old as *mut u8);
    }
}

/// The name a file handle was opened by, if it is known.
pub fn handle_name(h: Handle) -> Option<&'static [u8]> {
    let block = NAMES.get(h as usize)?.load(Ordering::Acquire) as *const u8;
    if block.is_null() {
        return None;
    }
    unsafe { Some(core::slice::from_raw_parts(block.add(8), (block as *const usize).read_unaligned())) }
}

/// A duplicate's name is its original's, so a failure on either says
/// which file it was.
pub fn copy_handle_name(from: Handle, to: Handle) {
    if let Some(name) = handle_name(from) {
        remember_name(to, name);
    }
}

/// Forgets a closed handle's name.
pub fn forget_handle_name(h: Handle) {
    if let Some(slot) = NAMES.get(h as usize) {
        let old = slot.swap(0, Ordering::AcqRel);
        if old != 0 {
            heap_free(old as *mut u8);
        }
    }
}

/// What a handle is, from the kernel: its access bits and flags. None
/// for anything that is not an open file.
pub fn file_access(h: Handle) -> Option<(u32, u32)> {
    if !is_file(h) {
        return None;
    }
    let a = unsafe { call(SYS_FCTL, h as u64, 2, 0) };
    if refusal(a).is_some() {
        return None;
    }
    Some(((a & 0xFF) as u32, ((a >> 8) & 0xFF) as u32))
}

// ---- opening ---------------------------------------------------------

const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_APPEND_DATA: u32 = 0x4;
const FILE_EXECUTE: u32 = 0x20;
const DELETE_ACCESS: u32 = 0x1_0000;

const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

/// The kernel's access bits for what a program asked `CreateFile` for.
/// A generic right means what Windows maps it to for a file; reading
/// data and executing count as reading, writing data as writing, and
/// appending alone - FILE_APPEND_DATA without FILE_WRITE_DATA - is the
/// kernel's own kind of handle, whose every write lands at the end.
pub fn kernel_access(access: u32, read_only: bool) -> u32 {
    let mut k = 0;
    if access & (GENERIC_READ | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED | FILE_READ_DATA | FILE_EXECUTE) != 0 {
        k |= K_READ;
    }
    if access & (GENERIC_WRITE_ACCESS | GENERIC_ALL | FILE_WRITE_DATA) != 0
        || (access & MAXIMUM_ALLOWED != 0 && !read_only)
    {
        k |= K_WRITE;
    } else if access & FILE_APPEND_DATA != 0 {
        k |= K_APPEND;
    }
    if access & (DELETE_ACCESS | GENERIC_ALL) != 0 || (access & MAXIMUM_ALLOWED != 0 && !read_only) {
        k |= K_DELETE;
    }
    k
}

/// And what Windows says a file's handle allows for each of them, from the
/// lowest. What every handle on one allows goes with them.
pub const ACCESS_SAID: [u32; 4] = [0x12_0089, 0x12_0116, 0x12_0114, 0x11_0080];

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

/// Whether a name is the console's: `CONIN$` its input, `CONOUT$` its
/// output, and `CON` either, by the access asked for - read for input,
/// write for output, and both refused with ERROR_FILE_NOT_FOUND, as
/// Microsoft documents. Also with the device prefix `\\.\`, and in any
/// case. None for any other name.
fn console_name(name: *const u16, access: u32) -> Option<Result<u32, u32>> {
    let mut narrow = [0u8; 12];
    let mut n = 0;
    loop {
        let u = unsafe { name.add(n).read_unaligned() };
        if u == 0 {
            break;
        }
        if u >= 0x80 || n == narrow.len() {
            return None;
        }
        narrow[n] = (u as u8).to_ascii_uppercase();
        n += 1;
    }
    let bare = narrow[..n].strip_prefix(b"\\\\.\\").unwrap_or(&narrow[..n]);
    match bare {
        b"CONIN$" => Some(Ok(crate::handles::CONSOLE_INPUT)),
        b"CONOUT$" => Some(Ok(crate::handles::CONSOLE_OUTPUT)),
        b"CON" => {
            const READS: u32 = 0x8000_0000 | 0x0001;
            const WRITES: u32 = 0x4000_0000 | 0x0002 | 0x0004;
            match (access & READS != 0, access & WRITES != 0) {
                (true, false) => Some(Ok(crate::handles::CONSOLE_INPUT)),
                (false, true) => Some(Ok(crate::handles::CONSOLE_OUTPUT)),
                _ => Some(Err(winpath::ERROR_FILE_NOT_FOUND)),
            }
        }
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn CreateFileW(
    name: *const u16,
    access: u32,
    share: u32,
    security: *mut c_void,
    disposition: u32,
    flags: u32,
    _template: Handle,
) -> Handle {
    let given = |h: Handle| {
        unsafe { crate::handles::apply_security(h, security) };
        h
    };
    let refused = |code: u32| -> Handle {
        report(false, |l| {
            use core::fmt::Write;
            let _ = l.write_str("CreateFileW ");
            l.wide(name);
            describe_open(l, access, share, disposition, flags);
            l.error(code);
        });
        fail(code, invalid())
    };
    if name.is_null() {
        return refused(ERROR_INVALID_PARAMETER);
    }
    if !(CREATE_NEW..=TRUNCATE_EXISTING).contains(&disposition) {
        return refused(ERROR_INVALID_PARAMETER);
    }
    // The console is opened, not created - CONOUT$ made a 53-byte file
    // of that name on the stick - and is the console whatever standard
    // output has been pointed at.
    match console_name(name, access) {
        Some(Ok(which)) => {
            let h = crate::handles::console_handle(which);
            if h.is_null() {
                return refused(ERROR_NOT_ENOUGH_MEMORY);
            }
            set_error(ERROR_SUCCESS);
            return given(h);
        }
        Some(Err(code)) => return refused(code),
        None => {}
    }
    // A pipe is joined.
    let k = kernel_access(access, false);
    match unsafe { crate::pipes::open(name, k & K_READ != 0, k & (K_WRITE | K_APPEND) != 0) } {
        Some(Ok(h)) => {
            set_error(ERROR_SUCCESS);
            return given(h);
        }
        Some(Err(code)) => return refused(code),
        None => {}
    }
    // A device is opened, not created - so this comes before anything
    // that might make a file of that name.
    if let Some((narrow, n)) = device(name) {
        let h = unsafe { call(SYS_OPEN, narrow.as_ptr() as u64, n as u64, 0) };
        if h == 0 || h == REFUSED {
            return refused(winpath::ERROR_FILE_NOT_FOUND);
        }
        set_error(ERROR_SUCCESS);
        return h as Handle;
    }
    match from_wide(name, winpath::OPEN) {
        Ok(path) => match open(&path, access, share, disposition, flags) {
            Ok(h) => given(h),
            Err(code) => refused(code),
        },
        Err(e) => refused(e),
    }
}

/// Holds a directory open the way Windows holds a program's current one:
/// for no access, and letting nobody delete it. Zero if it will not open,
/// or is a root, which nobody can.
pub fn hold_directory(path: &[u8]) -> u64 {
    if path.is_empty() || path == b"\\" {
        return 0;
    }
    let args = [0u32, 3, OPEN_EXISTING, 0];
    let answer = unsafe { call(SYS_FOPEN, path.as_ptr() as u64, path.len() as u64, args.as_ptr() as u64) };
    if refusal(answer).is_some() { 0 } else { answer & 0xFF_FFFF_FFFF }
}

/// `CreateFileW` once the name is a path: the kernel opens it, with the
/// access, sharing, disposition and flags asked for, and says why if it
/// will not - the Windows error, sharing violations and all.
fn open(path: &KernelPath, access: u32, share: u32, disposition: u32, flags: u32) -> Result<Handle, u32> {
    // "The calling process must open the file with the GENERIC_WRITE bit
    // set as part of the dwDesiredAccess parameter" - Windows refuses
    // TRUNCATE_EXISTING without it, with this.
    if disposition == TRUNCATE_EXISTING && kernel_access(access, false) & K_WRITE == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let read_only = access & MAXIMUM_ALLOWED != 0 && read_only(path);
    let mut k_access = kernel_access(access, read_only);
    let mut k_flags = 0;
    if flags & FILE_FLAG_DELETE_ON_CLOSE != 0 {
        // CreateFile asks for DELETE itself when this is set.
        k_flags |= K_DELETE_ON_CLOSE;
        k_access |= K_DELETE;
    }
    if flags & FILE_FLAG_OVERLAPPED != 0 {
        k_flags |= K_OVERLAPPED;
    }
    if flags & FILE_FLAG_WRITE_THROUGH != 0 {
        k_flags |= K_WRITE_THROUGH;
    }
    if flags & FILE_FLAG_BACKUP_SEMANTICS != 0 {
        k_flags |= K_AS_DIRECTORY;
    }
    let args = [k_access, share & 7, disposition, k_flags];
    let answer = unsafe { call(SYS_FOPEN, path.at(), path.n(), args.as_ptr() as u64) };
    if let Some(code) = refusal(answer) {
        return Err(if code == 0 { ERROR_ACCESS_DENIED } else { code });
    }
    let h = (answer & 0xFF_FFFF_FFFF) as Handle;
    let existed = answer & 1 << 40 != 0;
    remember_name(h, path.bytes());
    // Success that found the file already there says so, for the two
    // dispositions where that is news.
    let done = if existed && matches!(disposition, CREATE_ALWAYS | OPEN_ALWAYS) { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS };
    Ok(fail(done, h))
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
        Err(e) => {
            report(false, |l| {
                use core::fmt::Write;
                let _ = write!(l, "CreateFileA (a name that would not convert)");
                describe_open(l, access, share, disposition, flags);
                l.error(e);
            });
            fail(e, invalid())
        }
    }
}

// ---- what is there ---------------------------------------------------

fn attributes(path: &KernelPath) -> u32 {
    match file_info(path.bytes()) {
        Some((attributes, _, _, _)) => attributes,
        None => {
            let why = missing(path);
            report(true, |l| {
                use core::fmt::Write;
                let _ = l.write_str("GetFileAttributes ");
                l.path(path.bytes());
                l.error(why);
            });
            fail(why, INVALID_FILE_ATTRIBUTES)
        }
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
        let why = missing(path);
        report(true, |l| {
            use core::fmt::Write;
            let _ = l.write_str("GetFileAttributesEx ");
            l.path(path.bytes());
            l.error(why);
        });
        return fail(why, 0);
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

/// A failed call on a path, logged, and the error set.
fn path_failed(call: &str, path: &KernelPath, code: u32) -> i32 {
    report(false, |l| {
        use core::fmt::Write;
        let _ = l.write_str(call);
        let _ = l.write_char(' ');
        l.path(path.bytes());
        l.error(code);
    });
    fail(code, 0)
}

/// The kernel's answer to a change by name: 0, or the reason - a file
/// open without FILE_SHARE_DELETE is a sharing violation - with
/// `otherwise` for a plain refusal.
fn changed(answer: u64, otherwise: u32) -> Result<(), u32> {
    match refusal(answer) {
        None => Ok(()),
        Some(0) => Err(otherwise),
        Some(code) => Err(code),
    }
}

fn delete(path: &KernelPath) -> i32 {
    let code = match stat(path.bytes()) {
        None => missing(path),
        // A directory is RemoveDirectory's to delete.
        Some((true, _)) => ERROR_ACCESS_DENIED,
        Some((false, _)) => {
            if read_only(path) {
                ERROR_WRITE_PROTECT
            } else {
                match changed(unsafe { call(SYS_REMOVE, path.at(), path.n(), 0) }, ERROR_ACCESS_DENIED) {
                    Ok(()) => return fail(ERROR_SUCCESS, 1),
                    Err(code) => code,
                }
            }
        }
    };
    path_failed("DeleteFile", path, code)
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteFileW(name: *const u16) -> i32 {
    match from_wide(name, winpath::OPEN) {
        Ok(p) => delete(&p),
        Err(e) => name_failed("DeleteFileW", name, e),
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
    let code = match stat(path.bytes()) {
        None => missing(path),
        Some((false, _)) => ERROR_DIRECTORY,
        Some((true, _)) if path.bytes() == b"\\" => ERROR_ACCESS_DENIED,
        Some((true, _)) if read_only(path) => ERROR_WRITE_PROTECT,
        // The filesystem refuses a directory with anything in it, which
        // is the one reason left for this to fail.
        Some((true, _)) => match changed(unsafe { call(SYS_REMOVE, path.at(), path.n(), 0) }, ERROR_DIR_NOT_EMPTY) {
            Ok(()) => return fail(ERROR_SUCCESS, 1),
            Err(ERROR_ACCESS_DENIED) => ERROR_DIR_NOT_EMPTY,
            Err(code) => code,
        },
    };
    path_failed("RemoveDirectory", path, code)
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
    let code = if stat(path.bytes()).is_some() {
        // Not logged: asking for a directory that is already there is
        // how a program makes sure of a whole tree, a level at a time.
        return fail(ERROR_ALREADY_EXISTS, 0);
    } else if missing(path) == ERROR_PATH_NOT_FOUND {
        ERROR_PATH_NOT_FOUND
    } else if read_only(path) {
        ERROR_WRITE_PROTECT
    } else if unsafe { call(SYS_MKDIR, path.at(), path.n(), 0) } == 0 {
        return fail(ERROR_SUCCESS, 1);
    } else {
        // The name has been checked and the parent is there, so what is
        // left is a name FAT reserves (`CON`) or a full disk.
        ERROR_ACCESS_DENIED
    };
    path_failed("CreateDirectory", path, code)
}

/// A call that failed before its name was a path, logged.
fn name_failed(call: &str, name: *const u16, code: u32) -> i32 {
    report(false, |l| {
        use core::fmt::Write;
        let _ = l.write_str(call);
        let _ = l.write_char(' ');
        l.wide(name);
        l.error(code);
    });
    fail(code, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateDirectoryW(name: *const u16, _security: *mut c_void) -> i32 {
    match from_wide(name, winpath::MAKE_DIRECTORY) {
        Ok(p) => make_directory(&p),
        Err(e) => name_failed("CreateDirectoryW", name, e),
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
/// Both names are whole paths, as Windows takes them. A move to another
/// directory is refused: it needs a record written in one directory and
/// removed from another, which the filesystem does not do yet, and
/// refusing is better than half of it.
///
/// Onto a file that is there, with MOVEFILE_REPLACE_EXISTING: the kernel
/// removes it and renames in one hold of the volume, refusing if
/// anything has the old file open (ERROR_ACCESS_DENIED, as NTFS does).
/// A source that is open without FILE_SHARE_DELETE is a sharing
/// violation.
fn rename(from: &KernelPath, to: &KernelPath, flags: u32) -> i32 {
    let code = rename_inner(from, to, flags);
    if code == ERROR_SUCCESS {
        return fail(ERROR_SUCCESS, 1);
    }
    report(false, |l| {
        use core::fmt::Write;
        let _ = l.write_str("MoveFileEx ");
        l.path(from.bytes());
        let _ = l.write_str(" to ");
        l.path(to.bytes());
        let _ = write!(l, " flags={:#x}", flags);
        l.error(code);
    });
    fail(code, 0)
}

fn rename_inner(from: &KernelPath, to: &KernelPath, flags: u32) -> u32 {
    let Some(source) = stat(from.bytes()) else {
        return missing(from);
    };
    if read_only(from) || read_only(to) {
        return ERROR_WRITE_PROTECT;
    }
    let (from_dir, _) = winpath::split_last(from.bytes());
    let (to_dir, leaf) = winpath::split_last(to.bytes());
    if leaf.is_empty() {
        return ERROR_ACCESS_DENIED;
    }
    if !winpath::same_path(from_dir, to_dir) {
        return if matches!(stat(to_dir), Some((true, _))) { ERROR_NOT_SUPPORTED } else { ERROR_PATH_NOT_FOUND };
    }
    // Onto something else that is there: refused, or replaced if asked
    // and it is a file. Onto itself under another case is a rename.
    let mut replace = 0;
    if !winpath::same_path(from.bytes(), to.bytes()) {
        if let Some((directory, _)) = stat(to.bytes()) {
            if flags & MOVEFILE_REPLACE_EXISTING == 0 {
                return ERROR_ALREADY_EXISTS;
            }
            if directory || source.0 {
                return ERROR_ACCESS_DENIED;
            }
            replace = 1;
        }
    }
    // The kernel measures the new name to its NUL, and takes only the
    // name: the directory is the old one's.
    let mut leaf_z = match Scratch::<u8>::new(leaf.len() + 1) {
        Some(s) => s,
        None => return ERROR_NOT_ENOUGH_MEMORY,
    };
    leaf_z.get_mut()[..leaf.len()].copy_from_slice(leaf);
    let answer = unsafe { call_four(SYS_RENAME, from.at(), from.n(), leaf_z.at as u64, replace) };
    match changed(answer, ERROR_ACCESS_DENIED) {
        Ok(()) => ERROR_SUCCESS,
        Err(ERROR_FILE_EXISTS) => ERROR_ALREADY_EXISTS,
        Err(code) => code,
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32 {
    let a = match from_wide(from, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return name_failed("MoveFileExW", from, e),
    };
    let b = match from_wide(to, winpath::OPEN) {
        Ok(p) => p,
        Err(e) => return name_failed("MoveFileExW (new name)", to, e),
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
pub(crate) fn answer(units: &[u16], into: *mut u16, room: u32) -> u32 {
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
/// anything it does not have. Code page 1252 is one byte a unit, so the
/// lengths are the wide ones.
pub(crate) fn answer_ansi(units: &[u16], into: *mut u8, room: u32) -> u32 {
    let n = units.len();
    if into.is_null() || (room as usize) < n + 1 {
        return n as u32 + 1;
    }
    unsafe {
        for (i, &u) in units.iter().enumerate() {
            into.add(i).write(codepage::ansi_from_wide(u).unwrap_or(b'?'));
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
pub(crate) fn full_path(units: &[u16]) -> Result<(Scratch<u16>, usize), u32> {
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

const SYS_LIBRARY: u64 = 51;
const ERROR_MOD_NOT_FOUND: u32 = 126;

/// A module's file, as Windows names it: the full path with the drive -
/// `C:\Games\MnM\mnm.exe` for the program (a null module), the
/// library's own file for a library, wherever it was found, and
/// `C:\KERNEL32.SHM` for kernel32, ntdll and the other names this library
/// answers to, since that is the file it was read from. The loader keeps
/// each path (SYS_LIBRARY 9). It answered the command line's first word
/// for every module, which may have no drive, no directory or no
/// extension - whatever the program's parent typed.
pub fn module_file(module: Handle) -> Result<(Scratch<u16>, usize), u32> {
    let base = if module.is_null() {
        crate::IMAGE_BASE.load(Ordering::Relaxed) as u64
    } else if module == crate::wanted_by_putty::KERNELBASE_HANDLE {
        // kernelbase is the shim under another of its names: the same
        // file.
        crate::wanted_by_putty::SHIM_HANDLE as u64
    } else {
        module as u64
    };
    let n = unsafe { call_four(SYS_LIBRARY, 9, base, 0, 0) } as usize;
    if n == 0 {
        if module.is_null() {
            // A program the kernel's own startup began, with no file
            // recorded: the command line's word, made whole the way any
            // name is.
            return full_path(own_path());
        }
        return Err(ERROR_MOD_NOT_FOUND);
    }
    let mut bytes = Scratch::<u8>::new(n + 1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let got = unsafe { call_four(SYS_LIBRARY, 9, base, bytes.get_mut().as_mut_ptr() as u64, n as u64 + 1) } as usize;
    if got != n {
        return Err(ERROR_MOD_NOT_FOUND);
    }
    let path = &bytes.get()[..n];
    let units = winpath::utf16_len(path);
    let mut out = Scratch::<u16>::new(units + 2).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let o = out.get_mut();
    o[0] = b'C' as u16;
    o[1] = b':' as u16;
    let wrote = winpath::utf16_from_utf8(path, &mut o[2..]);
    Ok((out, wrote + 2))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32 {
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    match module_file(module) {
        Ok((path, n)) => module_answer(&path.get()[..n], room, |i, u| unsafe { into.add(i).write_unaligned(u) }),
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetModuleFileNameA(module: Handle, into: *mut u8, room: u32) -> u32 {
    if into.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    match module_file(module) {
        Ok((path, n)) => module_answer(&path.get()[..n], room, |i, u| unsafe {
            into.add(i).write(if u == 0 { 0 } else { codepage::ansi_from_wide(u).unwrap_or(b'?') })
        }),
        Err(e) => fail(e, 0),
    }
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

/// The head of what the kernel writes for one entry, the name and the
/// alias after it as UTF-8. The layout is the kernel's and this file's to
/// agree on (`SYS_LIST` in kernel/src/syscall.rs).
#[repr(C)]
struct Entry {
    size: u64,
    created: u64,
    modified: u64,
    accessed: u64,
    attributes: u32,
    name: u16,
    alias: u16,
}

/// A search in progress, in a heap block: which directory, the pattern,
/// everything that was in the directory when the search began, and how far
/// through that it has got. All of it is here and none in the kernel - state
/// there per program is something to clean up when the program dies.
///
/// The directory as it was, as Windows gives it: a program that deletes
/// what it finds as it goes is still shown every name. It was asked of the
/// kernel a name at a time by number, and the numbers moved.
#[repr(C)]
struct Search {
    at: usize,
    dir_len: usize,
    pattern_len: usize,
    list: *mut u8,
    list_len: usize,
    /// How many of the directory's own two names, `.` and `..`, have
    /// been offered: they come first, as Windows lists them, in every
    /// directory but a drive's top, which has neither. The kernel's
    /// list does not hold them.
    own: u8,
    // Then the directory's bytes, then the pattern's units (aligned).
}

/// Everything in a directory, in a heap block of the caller's to free: null
/// with no bytes for one with nothing in it, None for no memory.
fn list_of(dir: &[u8]) -> Option<(*mut u8, usize)> {
    let mut room = 0usize;
    let mut block: *mut u8 = core::ptr::null_mut();
    loop {
        let need = unsafe { call_four(SYS_LIST, dir.as_ptr() as u64, dir.len() as u64, block as u64, room as u64) };
        if need == REFUSED {
            heap_free(block);
            return Some((core::ptr::null_mut(), 0));
        }
        if need as usize <= room {
            return Some((block, need as usize));
        }
        // More than was there a moment ago: with some to spare.
        heap_free(block);
        room = need as usize + 4096;
        block = heap_alloc(room);
        if block.is_null() {
            return None;
        }
    }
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
    const HEAD: usize = core::mem::size_of::<Entry>();
    // The directory's own two names first, if the pattern takes them.
    while s.own < 2 {
        s.own += 1;
        let dots = [b'.' as u16; 2];
        let name = &dots[..s.own as usize];
        if winpath::matches(s.pattern(), name) {
            unsafe { core::ptr::write_bytes(into as *mut FindDataW as *mut u8, 0, core::mem::size_of::<FindDataW>()) };
            into.attributes = FILE_ATTRIBUTE_DIRECTORY;
            into.name[..name.len()].copy_from_slice(name);
            return true;
        }
    }
    loop {
        if s.at + HEAD > s.list_len {
            return false;
        }
        let e = unsafe { (s.list.add(s.at) as *const Entry).read_unaligned() };
        let (n, m) = (e.name as usize, e.alias as usize);
        if s.at + HEAD + n + m > s.list_len {
            return false;
        }
        let name = unsafe { core::slice::from_raw_parts(s.list.add(s.at + HEAD), n) };
        let alias = unsafe { core::slice::from_raw_parts(s.list.add(s.at + HEAD + n), m) };
        s.at += (HEAD + n + m + 7) & !7;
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
        into.attributes = e.attributes;
        into.created = [e.created as u32, (e.created >> 32) as u32];
        into.accessed = [e.accessed as u32, (e.accessed >> 32) as u32];
        into.written = [e.modified as u32, (e.modified >> 32) as u32];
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
    let Some((list, list_len)) = list_of(dir) else {
        heap_free(block);
        return fail(ERROR_NOT_ENOUGH_MEMORY, invalid());
    };
    let s = block as *mut Search;
    unsafe {
        // A drive's top is the one directory with no `.` and `..`: its
        // two are counted as offered already.
        let top = dir.is_empty() || dir == b"\\";
        s.write(Search { at: 0, dir_len: dir.len(), pattern_len: units, list, list_len, own: if top { 2 } else { 0 } });
        let base = s.add(1) as *mut u8;
        core::ptr::copy_nonoverlapping(dir.as_ptr(), base, dir.len());
        let pat = core::slice::from_raw_parts_mut(base.add((dir.len() + 1) & !1) as *mut u16, units);
        winpath::utf16_from_utf8(last, pat);
    }
    let s = unsafe { &mut *s };
    if !next_match(s, into) {
        let why = if matches!(stat(s.dir()), Some((true, _))) { winpath::ERROR_FILE_NOT_FOUND } else { ERROR_PATH_NOT_FOUND };
        report(true, |l| {
            use core::fmt::Write;
            let _ = l.write_str("FindFirstFile ");
            l.path(path.bytes());
            l.error(why);
        });
        heap_free(list);
        heap_free(block);
        return fail(why, invalid());
    }
    for (i, slot) in SEARCHES.iter().enumerate() {
        if slot.compare_exchange(0, block as usize, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return fail(ERROR_SUCCESS, (SEARCH_MARK | i) as Handle);
        }
    }
    heap_free(list);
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
            into.name[i] = codepage::ansi_from_wide(u).unwrap_or(b'?');
        }
        for (i, &u) in from.alternate.iter().enumerate().take(13) {
            if u == 0 {
                break;
            }
            into.alternate[i] = codepage::ansi_from_wide(u).unwrap_or(b'?');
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
    heap_free(unsafe { (*(block as *const Search)).list });
    heap_free(block as *mut u8);
    1
}

// ---- copying -----------------------------------------------------------
//
// One copy, three ways in: `CopyFileW`, `CopyFileExW` with its progress
// routine and cancel flag, and `CopyFile2` with its extended parameters
// and messages. A copy is a read of the source and a write of a new
// destination through the handles above, a chunk at a time; the progress
// routine is told before the first chunk and after each, as Windows tells
// it, and may cancel (the destination is removed), stop (it is kept), or
// ask to be told no more. A destination on the read-only Windows volume
// is refused with ERROR_WRITE_PROTECT, as write-protected media is.

const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x1;
const ERROR_REQUEST_ABORTED: u32 = 1235;
const COPY_CHUNK: usize = 1024 * 1024;

/// What a copy tells its caller about.
pub enum CopyEvent {
    /// The stream is starting: its size.
    Started { total: u64 },
    /// A chunk was written: how much so far, of how much.
    Chunk { done: u64, total: u64, number: u64, size: u64 },
    /// The stream is done.
    Finished { total: u64 },
    /// Reading (`writing` false) or writing failed with this error.
    Failed { writing: bool, error: u32, done: u64, total: u64 },
}

/// What the caller answers.
#[derive(Clone, Copy, PartialEq)]
pub enum CopyAnswer {
    Continue,
    /// Stop and remove the destination.
    Cancel,
    /// Stop and keep what was written.
    Stop,
    /// Carry on, and ask no more.
    Quiet,
}

/// Copies `from` to `to`. `tell` is called with the source and
/// destination handles and each event; `cancelled` is checked between
/// chunks. Ok, or the Win32 error the copy failed with.
pub fn copy_file(from: *const u16, to: *const u16, flags: u32, cancelled: *const i32,
                 mut tell: impl FnMut(Handle, Handle, CopyEvent) -> CopyAnswer) -> Result<(), u32> {
    if from.is_null() || to.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    const GENERIC_WRITE: u32 = 0x4000_0000;
    let source = CreateFileW(from, GENERIC_READ, 7, core::ptr::null_mut(), OPEN_EXISTING, 0x0800_0000,
                             core::ptr::null_mut());
    if source as u64 == HANDLE_INVALID {
        return Err(crate::GetLastError());
    }
    let mut total = 0i64;
    if unsafe { crate::GetFileSizeEx(source, &mut total) } == 0 {
        let e = crate::GetLastError();
        crate::CloseHandle(source);
        return Err(e);
    }
    let total = total as u64;
    let disposition = if flags & COPY_FILE_FAIL_IF_EXISTS != 0 { CREATE_NEW } else { CREATE_ALWAYS };
    let dest = CreateFileW(to, GENERIC_WRITE, 0, core::ptr::null_mut(), disposition, 0x80, core::ptr::null_mut());
    if dest as u64 == HANDLE_INVALID {
        let e = crate::GetLastError();
        crate::CloseHandle(source);
        return Err(e);
    }
    let finish = |result: Result<(), u32>, keep: bool| -> Result<(), u32> {
        crate::CloseHandle(source);
        crate::CloseHandle(dest);
        if result.is_err() && !keep {
            DeleteFileW(to);
        }
        if let Err(e) = result {
            set_error(e);
        }
        result
    };
    let buffer = match Scratch::<u8>::new(COPY_CHUNK) {
        Some(b) => b,
        None => return finish(Err(ERROR_NOT_ENOUGH_MEMORY), false),
    };
    let mut quiet = false;
    let ask = |e: CopyEvent, quiet: &mut bool, tell: &mut dyn FnMut(Handle, Handle, CopyEvent) -> CopyAnswer| {
        if *quiet {
            return CopyAnswer::Continue;
        }
        let a = tell(source, dest, e);
        if a == CopyAnswer::Quiet {
            *quiet = true;
            return CopyAnswer::Continue;
        }
        a
    };
    let stopped = |a: CopyAnswer| match a {
        CopyAnswer::Cancel => Some(false),
        CopyAnswer::Stop => Some(true),
        _ => None,
    };
    let is_cancelled = || !cancelled.is_null() && unsafe { cancelled.read_volatile() } != 0;
    if let Some(keep) = stopped(ask(CopyEvent::Started { total }, &mut quiet, &mut tell)) {
        return finish(Err(ERROR_REQUEST_ABORTED), keep);
    }
    let mut done = 0u64;
    let mut number = 0u64;
    while done < total {
        if is_cancelled() {
            return finish(Err(ERROR_REQUEST_ABORTED), false);
        }
        let mut got = 0u32;
        let want = (total - done).min(COPY_CHUNK as u64) as u32;
        let p = buffer.get().as_ptr() as *mut u8;
        if crate::ReadFile(source, p, want, &mut got, core::ptr::null_mut()) == 0 || got == 0 {
            let error = if got == 0 && crate::GetLastError() == 0 { ERROR_INVALID_PARAMETER } else { crate::GetLastError() };
            ask(CopyEvent::Failed { writing: false, error, done, total }, &mut quiet, &mut tell);
            return finish(Err(error), false);
        }
        let mut put = 0u32;
        if unsafe { crate::WriteFile(dest, p, got, &mut put, core::ptr::null_mut()) } == 0 || put != got {
            let error = crate::GetLastError();
            ask(CopyEvent::Failed { writing: true, error, done, total }, &mut quiet, &mut tell);
            return finish(Err(error), false);
        }
        done += got as u64;
        let answer = ask(CopyEvent::Chunk { done, total, number, size: got as u64 }, &mut quiet, &mut tell);
        number += 1;
        if let Some(keep) = stopped(answer) {
            return finish(Err(ERROR_REQUEST_ABORTED), keep);
        }
    }
    if is_cancelled() {
        return finish(Err(ERROR_REQUEST_ABORTED), false);
    }
    ask(CopyEvent::Finished { total }, &mut quiet, &mut tell);
    finish(Ok(()), true)
}

/// `LPPROGRESS_ROUTINE`.
type ProgressRoutine = unsafe extern "win64" fn(total: i64, transferred: i64, stream_size: i64,
                                                stream_transferred: i64, stream: u32, reason: u32,
                                                source: Handle, dest: Handle, data: *mut c_void) -> u32;

/// A copy with a progress routine and a cancel flag. The routine is
/// called once with CALLBACK_STREAM_SWITCH before any bytes move and
/// after each chunk with CALLBACK_CHUNK_FINISHED; its PROGRESS_CANCEL
/// removes the destination, PROGRESS_STOP keeps it, both failing with
/// ERROR_REQUEST_ABORTED, and PROGRESS_QUIET stops the calls. The flag
/// set while the copy runs cancels it the same way.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyFileExW(from: *const u16, to: *const u16, progress: Option<ProgressRoutine>,
                                         data: *mut c_void, cancel: *const i32, flags: u32) -> i32 {
    let answer = |code: u32| match code {
        0 => CopyAnswer::Continue,
        1 => CopyAnswer::Cancel,
        2 => CopyAnswer::Stop,
        _ => CopyAnswer::Quiet,
    };
    let result = copy_file(from, to, flags, cancel, |source, dest, e| {
        let Some(routine) = progress else { return CopyAnswer::Continue };
        match e {
            CopyEvent::Started { total } => answer(unsafe { routine(total as i64, 0, total as i64, 0, 1, 1, source, dest, data) }),
            CopyEvent::Chunk { done, total, .. } => {
                answer(unsafe { routine(total as i64, done as i64, total as i64, done as i64, 1, 0, source, dest, data) })
            }
            _ => CopyAnswer::Continue,
        }
    });
    match result {
        Ok(()) => fail(ERROR_SUCCESS, 1),
        Err(e) => {
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("CopyFileExW ");
                l.wide(from);
                let _ = l.write_str(" to ");
                l.wide(to);
                let _ = write!(l, " flags={:#x}", flags);
                l.error(e);
            });
            fail(e, 0)
        }
    }
}

/// `PCOPYFILE2_PROGRESS_ROUTINE`.
type Copy2Routine = unsafe extern "win64" fn(message: *const u8, context: *mut c_void) -> u32;

/// `CopyFile2`: the same copy, its options in COPYFILE2_EXTENDED_PARAMETERS
/// (size, flags, cancel flag, routine, context) and its answer an
/// HRESULT. The routine is sent COPYFILE2_MESSAGEs: STREAM_STARTED,
/// CHUNK_FINISHED after each chunk, STREAM_FINISHED, and ERROR when a
/// read or write fails.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyFile2(from: *const u16, to: *const u16, params: *const u8) -> i32 {
    const E_INVALIDARG: u32 = 0x8007_0057;
    let hresult = |e: u32| (0x8007_0000 | (e & 0xFFFF)) as i32;
    let (flags, cancel, routine, context) = if params.is_null() {
        (0, core::ptr::null(), None, core::ptr::null_mut())
    } else {
        unsafe {
            let size = (params as *const u32).read_unaligned();
            if size < 32 {
                set_error(ERROR_INVALID_PARAMETER);
                return E_INVALIDARG as i32;
            }
            let flags = (params.add(4) as *const u32).read_unaligned();
            let cancel = (params.add(8) as *const *const i32).read_unaligned();
            let routine = (params.add(16) as *const Option<Copy2Routine>).read_unaligned();
            let context = (params.add(24) as *const *mut c_void).read_unaligned();
            (flags, cancel, routine, context)
        }
    };
    let result = copy_file(from, to, flags, cancel, |source, dest, e| {
        let Some(routine) = routine else { return CopyAnswer::Continue };
        // COPYFILE2_MESSAGE: the type, padding, then the union.
        let mut m = [0u64; 11];
        let put = |m: &mut [u64; 11], at: usize, v: u64| m[1 + at / 8] = v;
        let words = |m: &mut [u64; 11], lo: u32, hi: u32| m[1] = lo as u64 | (hi as u64) << 32;
        let kind: u64 = match e {
            CopyEvent::Started { total } => {
                words(&mut m, 1, 0);
                put(&mut m, 8, source as u64);
                put(&mut m, 16, dest as u64);
                put(&mut m, 24, total);
                put(&mut m, 32, total);
                3
            }
            CopyEvent::Chunk { done, total, number, size } => {
                words(&mut m, 1, 0);
                put(&mut m, 8, source as u64);
                put(&mut m, 16, dest as u64);
                put(&mut m, 24, number);
                put(&mut m, 32, size);
                put(&mut m, 40, total);
                put(&mut m, 48, done);
                put(&mut m, 56, total);
                put(&mut m, 64, done);
                2
            }
            CopyEvent::Finished { total } => {
                words(&mut m, 1, 0);
                put(&mut m, 8, source as u64);
                put(&mut m, 16, dest as u64);
                put(&mut m, 24, total);
                put(&mut m, 32, total);
                put(&mut m, 40, total);
                put(&mut m, 48, total);
                4
            }
            CopyEvent::Failed { writing, error, done, total } => {
                // COPYFILE2_PHASE_READ_SOURCE (4) or _WRITE_DESTINATION (5).
                words(&mut m, if writing { 5 } else { 4 }, 1);
                put(&mut m, 8, (0x8007_0000u32 | (error & 0xFFFF)) as u64);
                put(&mut m, 24, total);
                put(&mut m, 32, done);
                put(&mut m, 40, total);
                put(&mut m, 48, done);
                6
            }
        };
        m[0] = kind;
        match unsafe { routine(m.as_ptr() as *const u8, context) } {
            0 => CopyAnswer::Continue,
            1 => CopyAnswer::Cancel,
            2 => CopyAnswer::Stop,
            3 => CopyAnswer::Quiet,
            // COPYFILE2_PROGRESS_PAUSE has nothing to pause: stopped,
            // with the destination kept for a restart, as it would be.
            _ => CopyAnswer::Stop,
        }
    });
    match result {
        Ok(()) => {
            set_error(ERROR_SUCCESS);
            0
        }
        Err(e) => {
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("CopyFile2 ");
                l.wide(from);
                let _ = l.write_str(" to ");
                l.wide(to);
                let _ = write!(l, " flags={:#x}", flags);
                l.error(e);
            });
            set_error(e);
            hresult(e)
        }
    }
}

// ---- long names ----------------------------------------------------------

/// A path with each part that is an 8.3 alias turned into the long name
/// it stands for - each part looked up as `FindFirstFile` looks it up,
/// and replaced by the name the directory has, case and all. The rest of
/// the path - a `\\?\` prefix, a drive, the separators, `.` and `..` -
/// is kept as it was given. The path must exist.
///
/// Windows' buffer contract: if the long path and its NUL fit, it is
/// written and its length returned; if not, nothing is written and the
/// room it needs, NUL included, is returned. The same buffer may be both.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLongPathNameW(short: *const u16, long: *mut u16, room: u32) -> u32 {
    if short.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let n = wide_len(short, LONGEST_PATH);
    if n > LONGEST_PATH {
        return fail(winpath::ERROR_FILENAME_EXCED_RANGE, 0);
    }
    if n == 0 {
        return fail(ERROR_PATH_NOT_FOUND, 0);
    }
    let input = unsafe { core::slice::from_raw_parts(short, n) };
    let Some(mut out) = Scratch::<u16>::new(n * 2 + 300) else {
        return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    let Some(mut probe) = Scratch::<u16>::new(n * 2 + 300) else {
        return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    let sep = |u: u16| u == b'\\' as u16 || u == b'/' as u16;
    let mut o = 0usize;
    let mut i = 0usize;
    // The part of the path that is no name: `\\?\`, then a drive.
    if winpath::verbatim(input) {
        out.get_mut()[..4].copy_from_slice(&input[..4]);
        o = 4;
        i = 4;
    }
    if input.len() >= i + 2 && input[i + 1] == b':' as u16 && (input[i] as u8 as u16 == input[i])
        && (input[i] as u8).is_ascii_alphabetic()
    {
        out.get_mut()[o..o + 2].copy_from_slice(&input[i..i + 2]);
        o += 2;
        i += 2;
    }
    while i < input.len() {
        if sep(input[i]) {
            out.get_mut()[o] = input[i];
            o += 1;
            i += 1;
            continue;
        }
        let start = i;
        while i < input.len() && !sep(input[i]) {
            i += 1;
        }
        let part = &input[start..i];
        let dots = part == [b'.' as u16] || part == [b'.' as u16, b'.' as u16];
        if dots {
            out.get_mut()[o..o + part.len()].copy_from_slice(part);
            o += part.len();
            continue;
        }
        // Looked up as everything resolved so far plus this part, as it
        // was given.
        let p = probe.get_mut();
        p[..o].copy_from_slice(&out.get()[..o]);
        p[o..o + part.len()].copy_from_slice(part);
        p[o + part.len()] = 0;
        let mut found = zeroed_find();
        let h = unsafe { FindFirstFileW(probe.get().as_ptr(), &mut found) };
        if h as u64 == HANDLE_INVALID {
            let e = crate::GetLastError();
            report(false, |l| {
                use core::fmt::Write;
                let _ = l.write_str("GetLongPathNameW ");
                l.wide(short);
                l.error(e);
            });
            return fail(e, 0);
        }
        unsafe { FindClose(h) };
        // A pattern in the name is no name: Windows refuses it.
        if part.iter().any(|&u| u == b'*' as u16 || u == b'?' as u16) {
            return fail(ERROR_INVALID_NAME, 0);
        }
        let name_len = found.name.iter().position(|&u| u == 0).unwrap_or(found.name.len());
        if out.get().len() < o + name_len + (input.len() - i) + 1 {
            return fail(ERROR_NOT_ENOUGH_MEMORY, 0);
        }
        out.get_mut()[o..o + name_len].copy_from_slice(&found.name[..name_len]);
        o += name_len;
    }
    let units = &out.get()[..o];
    set_error(ERROR_SUCCESS);
    answer(units, long, room)
}

/// There are no volume mount points here: every volume is reached by
/// path from the one root. So there is none to delete. A path that is
/// not there fails as a missing path does; the root, which is a
/// volume's own, is refused as Windows refuses an unprivileged caller
/// removing a drive letter; any other directory or file is not a mount
/// point, and says so with ERROR_NOT_A_REPARSE_POINT, which is what
/// Windows answers for a directory that is not one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DeleteVolumeMountPointW(point: *const u16) -> i32 {
    const ERROR_NOT_A_REPARSE_POINT: u32 = 4390;
    if point.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let code = match from_wide(point, winpath::OPEN) {
        Err(e) => e,
        Ok(path) if path.bytes() == b"\\" => ERROR_ACCESS_DENIED,
        Ok(path) => match stat(path.bytes()) {
            None => missing(&path),
            Some(_) => ERROR_NOT_A_REPARSE_POINT,
        },
    };
    name_failed("DeleteVolumeMountPointW", point, code)
}
