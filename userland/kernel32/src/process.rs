//! Starting programs, and what this one was started with.
//!
//! What a program is started with is in the parameters block the PEB
//! points at (kernel/src/start.rs writes it), at the offsets Windows has
//! it: the command line, the environment, the current directory, the
//! standard handles and the rest of a STARTUPINFO. The functions that ask
//! for them read it, and those that change them write it, as Windows' do,
//! for there are programs that look there themselves.
//!
//! What each call answers was asked of Windows 11 on 2026-12-29;
//! design/PROCESSES.md has the answers.

use super::env::{narrowed, text, widened, Run};
use super::*;

const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_DIRECTORY: u32 = 267;

const SEPARATOR: u16 = b'\\' as u16;
const QUOTE: u16 = b'"' as u16;

// ---- the parameters block -------------------------------------------------

const STANDARD: usize = 0x20;
const DIRECTORY: usize = 0x38;
/// The current directory, held open so that nobody can remove it.
const DIRECTORY_HANDLE: usize = 0x48;
const LINE: usize = 0x70;
const ENVIRONMENT: usize = 0x80;
/// Nine 32-bit numbers, in the order STARTUPINFO has them.
const NUMBERS: usize = 0x88;
const TITLE: usize = 0xB0;
const DESKTOP: usize = 0xC0;
/// What STARTUPINFO calls lpReserved: an empty string, not a null.
const SHELL: usize = 0xD0;
const RUNTIME: usize = 0xE0;
const ENVIRONMENT_SIZE: usize = 0x3F0;

fn block() -> *mut u8 {
    unsafe { ((machine::peb() + 0x20) as *const u64).read_volatile() as *mut u8 }
}

/// A UNICODE_STRING of the block's: where it is and how many bytes.
fn string(at: usize) -> (*mut u16, usize) {
    unsafe {
        let s = block().add(at);
        ((s.add(8) as *const *mut u16).read_volatile(), (s as *const u16).read_volatile() as usize)
    }
}

fn units(at: usize) -> &'static [u16] {
    let (start, bytes) = string(at);
    if start.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(start, bytes / 2) } }
}

/// The environment the parent gave, its last zero left off. None for a
/// program nobody's program started.
pub fn environment_given() -> Option<&'static [u16]> {
    unsafe {
        let at = (block().add(ENVIRONMENT) as *const *const u16).read_volatile();
        let bytes = (block().add(ENVIRONMENT_SIZE) as *const usize).read_volatile();
        (!at.is_null() && bytes >= 2).then(|| core::slice::from_raw_parts(at, bytes / 2 - 1))
    }
}

/// Where the environment is from now on.
pub fn environment_is(at: *mut u16, bytes: usize) {
    unsafe {
        (block().add(ENVIRONMENT) as *mut *mut u16).write_volatile(at);
        (block().add(ENVIRONMENT_SIZE) as *mut usize).write_volatile(bytes);
    }
}

// ---- the command line -------------------------------------------------------

/// What to say for a program that was given no line at all: a runtime
/// that is handed an empty one, not even argv[0], refuses to start.
static NO_LINE: [u16; 7] = [
    b'm' as u16, b'u' as u16, b'n' as u16, b'i' as u16, b'n' as u16, b'n' as u16, 0,
];

/// Windows hands a program one string, not an argument array - splitting
/// it is the runtime's job, which is why this exists at all and why two
/// programs can disagree about how to parse the same line.
#[unsafe(no_mangle)]
pub extern "win64" fn GetCommandLineW() -> *const u16 {
    match string(LINE) {
        (at, bytes) if bytes != 0 => at,
        _ => NO_LINE.as_ptr(),
    }
}

/// Something made once, the first time it is asked for, and kept.
struct Once {
    at: AtomicUsize,
    making: AtomicU32,
}

impl Once {
    const fn new() -> Once {
        Once { at: AtomicUsize::new(0), making: AtomicU32::new(0) }
    }

    fn get(&self, make: impl FnOnce() -> usize) -> usize {
        let at = self.at.load(Ordering::Acquire);
        if at != 0 {
            return at;
        }
        mutex_lock(&self.making, u64::MAX);
        let mut at = self.at.load(Ordering::Acquire);
        if at == 0 {
            at = make();
            self.at.store(at, Ordering::Release);
        }
        mutex_unlock(&self.making);
        at
    }
}

/// Text in the ANSI page with its zero, on the heap for good; an empty
/// string if there is no memory.
fn narrow_for_good(s: &[u16]) -> usize {
    static EMPTY: [u8; 1] = [0];
    let made = Run::<u16>::new(s.len() + 1).and_then(|copy| unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), copy.at, s.len());
        copy.at.add(s.len()).write(0);
        narrowed(copy.all())
    });
    made.map_or(EMPTY.as_ptr() as usize, |m| m.give() as usize)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetCommandLineA() -> *const u8 {
    static LINE_A: Once = Once::new();
    LINE_A.get(|| narrow_for_good(unsafe { text(GetCommandLineW()) })) as *const u8
}

/// The line as a C program's `argv`, by the C runtime's rules: the first
/// word ends at a space outside quotes, and nothing in it is escaped;
/// after it, 2n backslashes before a quote are n and the quote is one,
/// 2n+1 are n and a quote that is only a character, and two quotes inside
/// quotes are one.
///
/// Gives how many there are, and the array, which ends in a null pointer.
pub fn arguments() -> (i32, *mut *const u8) {
    static ARGUMENTS: Once = Once::new();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    static mut NONE: [*const u8; 1] = [core::ptr::null()];
    let at = ARGUMENTS.get(|| {
        let line = unsafe { core::slice::from_raw_parts(GetCommandLineA(), narrow_length(GetCommandLineA())) };
        // No more arguments than every other character, and no more text
        // than there is.
        let most = line.len() / 2 + 2;
        let (Some(array), Some(out)) = (Run::<*const u8>::new(most), Run::<u8>::new(line.len() + most)) else {
            return &raw mut NONE as usize;
        };
        let (array, out) = (array.give(), out.give());
        let (mut n, mut o, mut i) = (0usize, 0usize, 0usize);
        let mut put = |b: u8| unsafe {
            out.add(o).write(b);
            o += 1;
            out.add(o)
        };
        let blank = |i: usize| i >= line.len() || line[i] == b' ' || line[i] == b'\t';
        let mut start = out;
        loop {
            let first = n == 0;
            if !first {
                while i < line.len() && blank(i) {
                    i += 1;
                }
                if i >= line.len() {
                    break;
                }
            }
            let mut quoted = false;
            while i < line.len() && (quoted || !blank(i)) {
                let mut slashes = 0;
                while !first && line.get(i + slashes) == Some(&b'\\') {
                    slashes += 1;
                }
                let quote = line.get(i + slashes) == Some(&b'"');
                for _ in 0..if quote { slashes / 2 } else { slashes } {
                    put(b'\\');
                }
                i += slashes;
                if quote && slashes % 2 == 1 {
                    put(b'"');
                    i += 1;
                } else if quote {
                    if quoted && !first && line.get(i + 1) == Some(&b'"') {
                        put(b'"');
                        i += 1;
                    } else {
                        quoted = !quoted;
                    }
                    i += 1;
                } else if slashes == 0 {
                    put(line[i]);
                    i += 1;
                }
            }
            unsafe { array.add(n).write(start) };
            start = put(0);
            n += 1;
        }
        unsafe { array.add(n).write(core::ptr::null()) };
        COUNT.store(n as u32, Ordering::Release);
        array as usize
    });
    (COUNT.load(Ordering::Acquire) as i32, at as *mut *const u8)
}

fn narrow_length(s: *const u8) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

// ---- the startup record ------------------------------------------------------

/// STARTUPINFO, either kind: 104 bytes. The standard handles are in it
/// only where the flags say that they are.
///
/// The shell's string is empty, so its first unit is the end of a narrow
/// one as well.
unsafe fn startup(info: *mut u8, desktop: *const c_void, title: *const c_void) {
    const STARTF_USESTDHANDLES: u32 = 0x100;
    unsafe {
        let long = |at: usize, v: usize| (info.add(at) as *mut usize).write_unaligned(v);
        core::ptr::write_bytes(info, 0, 104);
        (info as *mut u32).write_unaligned(104);
        long(8, string(SHELL).0 as usize);
        long(16, desktop as usize);
        long(24, title as usize);
        let from = block().add(NUMBERS);
        // Eight of 32 bits, the last of them dwFlags, and one that is 16
        // there, wShowWindow.
        core::ptr::copy_nonoverlapping(from, info.add(32), 34);
        let (runtime, bytes) = string(RUNTIME);
        if bytes != 0 {
            (info.add(66) as *mut u16).write_unaligned(bytes as u16);
            long(72, runtime as usize);
        }
        if (from.add(28) as *const u32).read_volatile() & STARTF_USESTDHANDLES != 0 {
            for (i, which) in [0xFFFF_FFF6, 0xFFFF_FFF5, 0xFFFF_FFF4].into_iter().enumerate() {
                long(80 + 8 * i, GetStdHandle(which) as usize);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStartupInfoW(info: *mut u8) {
    if !info.is_null() {
        unsafe { startup(info, string(DESKTOP).0 as *const c_void, string(TITLE).0 as *const c_void) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStartupInfoA(info: *mut u8) {
    static DESKTOP_A: Once = Once::new();
    static TITLE_A: Once = Once::new();
    if !info.is_null() {
        let desktop = DESKTOP_A.get(|| narrow_for_good(units(DESKTOP)));
        let title = TITLE_A.get(|| narrow_for_good(units(TITLE)));
        unsafe { startup(info, desktop as *const c_void, title as *const c_void) };
    }
}

/// Where in the block a standard handle is.
fn standard(which: u32) -> Option<*mut u64> {
    let i = match which {
        0xFFFF_FFF6 => 0, // STD_INPUT_HANDLE
        0xFFFF_FFF5 => 1, // STD_OUTPUT_HANDLE
        0xFFFF_FFF4 => 2, // STD_ERROR_HANDLE
        _ => return None,
    };
    Some(unsafe { (block().add(STANDARD) as *mut u64).add(i) })
}

/// What the parent chose, or this program since. A shell pipeline makes
/// one program's output another's input, and the program at each end asks
/// this and writes to whatever it gets - it is not told that its output is
/// a pipe, which is the whole point.
#[unsafe(no_mangle)]
pub extern "win64" fn GetStdHandle(which: u32) -> Handle {
    let Some(at) = standard(which) else {
        set_error(ERROR_INVALID_HANDLE);
        return HANDLE_INVALID as Handle;
    };
    unsafe { at.read_volatile() as usize as Handle }
}

/// The one that was there is not closed.
#[unsafe(no_mangle)]
pub extern "win64" fn SetStdHandle(which: u32, handle: Handle) -> i32 {
    let Some(at) = standard(which) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    unsafe { at.write_volatile(handle as u64) };
    1
}

// ---- the current directory ----------------------------------------------------

/// Held while the directory is read or changed: the block's copy, which
/// ends in a separator as Windows' does, and the kernel's spelling of it.
static PLACE: AtomicU32 = AtomicU32::new(0);

/// The kernel's spelling of the current directory, `\Games\MnM`, or
/// nothing at the root, into `into`. A path of three bytes a unit at most.
pub fn directory(into: &mut [u8; DIRECTORY_BYTES]) -> usize {
    let mut whole = [0u16; MOST];
    let n = directory_units(&mut whole);
    // Past the drive, and without the separator at its end.
    if n <= 3 { 0 } else { winpath::utf8_from_utf16(&whole[2..n - 1], into).unwrap_or(0) }
}

/// The longest it may be, its last separator and its zero counted.
const MOST: usize = 260;
pub const DIRECTORY_BYTES: usize = MOST * 3;

/// The current directory as the block has it, `C:\Games\MnM\`.
fn directory_units(into: &mut [u16; MOST]) -> usize {
    mutex_lock(&PLACE, u64::MAX);
    let here = units(DIRECTORY);
    let n = here.len().min(MOST);
    into[..n].copy_from_slice(&here[..n]);
    mutex_unlock(&PLACE);
    n
}

/// As Windows says it: with no separator at the end but the root's.
fn directory_said(into: &mut [u16; MOST]) -> usize {
    let n = directory_units(into);
    if n > 3 { n - 1 } else { n }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentDirectoryW(room: u32, into: *mut u16) -> u32 {
    let mut here = [0u16; MOST];
    let n = directory_said(&mut here);
    unsafe { wanted_by_unity::give_wide(&here[..n], into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetCurrentDirectoryA(room: u32, into: *mut u8) -> u32 {
    let mut here = [0u16; MOST];
    let n = directory_said(&mut here);
    let Some(narrow) = narrowed(&here[..n]) else {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    unsafe { wanted_by_putty::answer_narrow(narrow.all(), into, room) }
}

/// A directory's full path with a separator at its end, or why it cannot
/// be one to be in.
fn as_directory(name: &[u16]) -> Result<(files::Scratch<u16>, usize), u32> {
    if name.is_empty() {
        return Err(ERROR_INVALID_NAME);
    }
    let path = files::from_units(name, winpath::OPEN)?;
    match files::stat(path.bytes()) {
        Some((true, _)) => {}
        Some((false, _)) => return Err(ERROR_DIRECTORY),
        None => {
            // Which part of it is not there.
            let (above, _) = winpath::split_last(path.bytes());
            let there = matches!(files::stat(above), Some((true, _)));
            return Err(if there { ERROR_FILE_NOT_FOUND } else { ERROR_PATH_NOT_FOUND });
        }
    }
    let n = 2 + winpath::utf16_len(path.bytes());
    let mut whole = files::Scratch::<u16>::new(n + 1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let w = whole.get_mut();
    w[0] = b'C' as u16;
    w[1] = b':' as u16;
    winpath::utf16_from_utf8(path.bytes(), &mut w[2..]);
    let n = if w[n - 1] == SEPARATOR { n } else { n + 1 };
    w[n - 1] = SEPARATOR;
    if n >= MOST { Err(ERROR_FILENAME_EXCED_RANGE) } else { Ok((whole, n)) }
}

/// Keeps this as the handle on the current directory; the one before it.
fn holding(handle: u64) -> u64 {
    unsafe {
        let at = block().add(DIRECTORY_HANDLE) as *mut u64;
        let before = at.read_volatile();
        at.write_volatile(handle);
        before
    }
}

fn let_go(handle: u64) {
    if handle != 0 {
        unsafe { call(SYS_CLOSE, handle, 0, 0) };
    }
}

/// Before anything of the program's runs: the directory it was given is
/// held as one it chose itself is.
pub fn begin() {
    let mut path = [0u8; DIRECTORY_BYTES];
    let n = directory(&mut path);
    holding(files::hold_directory(&path[..n]));
}

fn set_directory(name: &[u16]) -> i32 {
    match as_directory(name) {
        Ok((path, n)) => {
            let mut kernels = [0u8; DIRECTORY_BYTES];
            let k = winpath::utf8_from_utf16(&path.get()[2..n - 1], &mut kernels).unwrap_or(0);
            let held = files::hold_directory(&kernels[..k]);
            mutex_lock(&PLACE, u64::MAX);
            let (at, _) = string(DIRECTORY);
            unsafe {
                core::ptr::copy_nonoverlapping(path.get().as_ptr(), at, n);
                at.add(n).write(0);
                (block().add(DIRECTORY) as *mut u16).write_volatile((n * 2) as u16);
            }
            let before = holding(held);
            mutex_unlock(&PLACE);
            let_go(before);
            1
        }
        Err(code) => {
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetCurrentDirectoryW(path: *const u16) -> i32 {
    if path.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    set_directory(unsafe { text(path) })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetCurrentDirectoryA(path: *const u8) -> i32 {
    if path.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    match unsafe { widened(path) } {
        Some(path) => set_directory(path.all()),
        None => {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            0
        }
    }
}

// ---- which file a line means -----------------------------------------------------

/// What there is under a name: the kernel's path of a file, or why not.
fn file_at(name: &[u16]) -> Result<files::KernelPath, u32> {
    let path = files::from_units(name, winpath::OPEN)?;
    match files::stat(path.bytes()) {
        Some((false, _)) => Ok(path),
        Some((true, _)) => Err(ERROR_ACCESS_DENIED),
        None => Err(ERROR_FILE_NOT_FOUND),
    }
}

/// `directory`, a separator if it has none, `name`, and `.exe` if asked.
fn joined(directory: &[u16], name: &[u16], exe: bool) -> Option<Run<u16>> {
    const EXE: [u16; 4] = [b'.' as u16, b'e' as u16, b'x' as u16, b'e' as u16];
    let separator = !directory.is_empty() && directory.last() != Some(&SEPARATOR);
    let parts: [&[u16]; 4] = [directory, if separator { &[SEPARATOR] } else { &[] }, name, if exe { &EXE } else { &[] }];
    let out = Run::<u16>::new(parts.iter().map(|p| p.len()).sum())?;
    let mut at = 0;
    for p in parts {
        unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), out.at.add(at), p.len()) };
        at += p.len();
    }
    Some(out)
}

/// A program by the name a line gives it. One with a directory in it is
/// where it says. A bare one is looked for where this program is, in the
/// current directory - unless the environment has
/// NoDefaultCurrentDirectoryInExePath - in the system's directory and
/// Windows' own, and along PATH. `.exe` is added to a name with no
/// extension.
fn program(name: &[u16]) -> Result<files::KernelPath, u32> {
    let is_place = |&c: &u16| c == SEPARATOR || c == b'/' as u16 || c == b':' as u16;
    let leaf = name.iter().rposition(is_place).map_or(0, |i| i + 1);
    let bare = leaf == 0;
    let dotted = name[leaf..].contains(&(b'.' as u16));
    let mut why = ERROR_FILE_NOT_FOUND;
    let mut look = |directory: &[u16]| -> Option<files::KernelPath> {
        // As it is, where that is not a bare name without an extension,
        // and with `.exe`.
        for exe in [false, true] {
            if (exe && dotted) || (!exe && bare && !dotted) {
                continue;
            }
            match file_at(joined(directory, name, exe)?.all()) {
                Ok(path) => return Some(path),
                // A directory of that name counts only where nothing else
                // does.
                Err(ERROR_FILE_NOT_FOUND) => {}
                Err(code) => why = code,
            }
        }
        None
    };
    if !bare {
        return look(&[]).ok_or(why);
    }
    if let Ok((own, n)) = files::module_file(core::ptr::null_mut()) {
        let own = &own.get()[..n];
        let end = own.iter().rposition(|&c| c == SEPARATOR).map_or(0, |i| i + 1);
        if let Some(path) = look(&own[..end]) {
            return Ok(path);
        }
    }
    let not_here = env::value_of(b"NoDefaultCurrentDirectoryInExePath").is_some();
    let mut here = [0u16; MOST];
    let n = directory_units(&mut here);
    if let Some(path) = if not_here { None } else { look(&here[..n]) } {
        return Ok(path);
    }
    let mut place = [0u16; 32];
    for directory in [wanted_by_putty::SYSTEM_ROOT, wanted_by_putty::windows_dir()] {
        for (to, &b) in place.iter_mut().zip(directory) {
            *to = b as u16;
        }
        if let Some(path) = look(&place[..directory.len()]) {
            return Ok(path);
        }
    }
    if let Some(path) = env::value_of(b"PATH") {
        for directory in path.all().split(|&c| c == b';' as u16) {
            let directory = match directory {
                [QUOTE, inside @ .., QUOTE] => inside,
                all => all,
            };
            if let Some(path) = if directory.is_empty() { None } else { look(directory) } {
                return Ok(path);
            }
        }
    }
    Err(why)
}

/// The program a command line begins with. Quoted, it is what the quotes
/// hold; otherwise each space may be the name's end, the first that gives
/// a file is, and `C:\Program Files\a.exe` works without quotes.
fn program_of(line: &[u16]) -> Result<files::KernelPath, u32> {
    let is_blank = |&c: &u16| c == b' ' as u16 || c == b'\t' as u16;
    if line.first() == Some(&QUOTE) {
        let end = line[1..].iter().position(|&c| c == QUOTE).map_or(line.len(), |i| i + 1);
        let name = &line[1..end];
        return if name.is_empty() { Err(ERROR_INVALID_PARAMETER) } else { program(name) };
    }
    if line.is_empty() || is_blank(&line[0]) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut why = None;
    let mut from = 0;
    loop {
        let end = line[from..].iter().position(is_blank).map_or(line.len(), |i| from + i);
        match program(&line[..end]) {
            Ok(path) => return Ok(path),
            // What was wrong with the first is what the call says.
            Err(code) => why = why.or(Some(code)),
        }
        match line[end..].iter().position(|c| !is_blank(c)) {
            Some(more) => from = end + more,
            None => return Err(why.unwrap_or(ERROR_FILE_NOT_FOUND)),
        }
    }
}

// ---- CreateProcess ------------------------------------------------------------------

/// What `CreateProcess` fills in about what it started.
#[repr(C)]
pub struct ProcessInformation {
    pub process: Handle,
    pub thread: Handle,
    pub process_id: u32,
    pub thread_id: u32,
}

const SYS_CREATE: u64 = 111;
/// The kernel says no with this above the error.
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

const DEBUG_PROCESS: u32 = 0x1;
const DEBUG_ONLY_THIS_PROCESS: u32 = 0x2;
const CREATE_SUSPENDED: u32 = 0x4;
const DETACHED_PROCESS: u32 = 0x8;
const CREATE_NEW_CONSOLE: u32 = 0x10;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x8_0000;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// What kernel/src/start.rs is told of the handles.
const GIVE_INHERIT: u64 = 1;
const GIVE_CHOSEN: u64 = 2;
const GIVE_OWN_CONSOLE: u64 = 4;
const GIVE_NO_CONSOLE: u64 = 8;
const GIVE_SUSPENDED: u64 = 16;
const GIVE_MARKED_PROCESS: u64 = 32;
const GIVE_MARKED_THREAD: u64 = 64;
const GIVE_BREAKS_AWAY: u64 = 128;

/// The attribute list a STARTUPINFOEX has, as `UpdateProcThreadAttribute`
/// filled it.
#[derive(Default)]
struct Attributes<'a> {
    /// The handles to inherit, and no others.
    list: Option<&'a [u64]>,
    /// The process to be started by instead of this one, zero for none.
    parent: u64,
    /// Jobs to begin in.
    jobs: &'a [u64],
}

impl Attributes<'_> {
    unsafe fn of<'a>(startup: *const u8, flags: u32) -> Result<Attributes<'a>, u32> {
        const HANDLE_LIST: usize = 0x2_0002;
        const PARENT_PROCESS: usize = 0x2_0000;
        const JOB_LIST: usize = 0x2_000D;
        let mut out = Attributes::default();
        if flags & EXTENDED_STARTUPINFO_PRESENT == 0 {
            return Ok(out);
        }
        unsafe {
            if (startup as *const u32).read_unaligned() < 112 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            for (attribute, value, size) in wanted_by_unity::attributes((startup.add(104) as *const *const u8).read_unaligned()) {
                match attribute {
                    PARENT_PROCESS => out.parent = (value as *const u64).read_unaligned(),
                    HANDLE_LIST => out.list = Some(core::slice::from_raw_parts(value as *const u64, size / 8)),
                    JOB_LIST => out.jobs = core::slice::from_raw_parts(value as *const u64, size / 8),
                    // Mostly how much less than usual the child may do.
                    _ => crate::files::report(false, |l| {
                        use core::fmt::Write;
                        let _ = write!(l, "CreateProcess: attribute {:#x} is not here, and the child is made without it",
                                       attribute);
                    }),
                }
            }
        }
        Ok(out)
    }
}

/// A list of handles as the kernel takes it, four bytes each, without those
/// it does not have.
///
/// Those of another process, which is to be the parent, are as they are.
fn attributes_handles(given: &[u64], ours: bool) -> Result<Run<u32>, u32> {
    let list = Run::<u32>::new(given.len()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut n = 0;
    for &h in given {
        if ours && handles::stays(h as usize as Handle)? {
            continue;
        }
        unsafe { list.at.add(n).write(u32::try_from(h).map_err(|_| ERROR_INVALID_PARAMETER)?) };
        n += 1;
    }
    Ok(list.cut(n))
}

/// How many units an environment is, with every string's zero and without
/// the last. One with nothing in it is a zero, and another by custom.
unsafe fn environment_length(at: *const u16) -> usize {
    unsafe {
        let mut n = 0;
        while at.add(n).read_unaligned() != 0 {
            while at.add(n).read_unaligned() != 0 {
                n += 1;
            }
            n += 1;
        }
        n
    }
}

/// The strings of a call to start a program, all wide.
struct Asked<'a> {
    application: Option<&'a [u16]>,
    line: Option<&'a [u16]>,
    environment: Option<Run<u16>>,
    directory: Option<&'a [u16]>,
    title: &'a [u16],
    desktop: &'a [u16],
}

unsafe fn create(
    asked: Asked, inherit: bool, marks: u64, flags: u32, startup: *const u8, info: *mut ProcessInformation,
) -> Result<(), u32> {
    if info.is_null() || startup.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // There is no debugging, and a program that asks for it goes on to
    // something that needs it.
    if flags & (DEBUG_PROCESS | DEBUG_ONLY_THIS_PROCESS) != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    // The application's name is taken as it is. Its line, where it has
    // none, is its name.
    let line = match (asked.line, asked.application) {
        (Some(line), _) if !line.is_empty() => line,
        (_, Some(name)) => name,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let image = match asked.application {
        Some(name) if name.is_empty() => return Err(ERROR_PATH_NOT_FOUND),
        Some(name) => file_at(name)?,
        None => program_of(line)?,
    };
    if line.len() > 32_766 {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let mut here = [0u16; MOST];
    let given;
    let directory = match asked.directory {
        None => {
            let n = directory_units(&mut here);
            &here[..n]
        }
        Some(name) => {
            given = as_directory(name).map_err(|_| ERROR_DIRECTORY)?;
            &given.0.get()[..given.1]
        }
    };
    let environment = match asked.environment {
        Some(given) => given,
        None => env::copy().ok_or(ERROR_NOT_ENOUGH_MEMORY)?,
    };

    // STARTUPINFO on x64: cb, three pointers at 8, 16 and 24, seven
    // 32-bit numbers from 32, dwFlags at 60, two 16-bit ones at 64 and
    // 66, lpReserved2 at 72, then the three handles at 80, 88 and 96. The
    // flag says whether the handles mean anything; without it they are
    // whatever the caller left on its stack.
    const STARTF_USESTDHANDLES: u64 = 0x100 << 32;
    let word = |at: usize| unsafe { (startup.add(at) as *const u64).read_unaligned() };
    let half = |at: usize| unsafe { (startup.add(at) as *const u16).read_unaligned() } as u64;
    let chosen = word(56) & STARTF_USESTDHANDLES != 0;
    // Where the caller chose none, its own go with the call: which of them
    // the child is given is the kernel's to work out.
    let standard = [0usize, 1, 2].map(|i| unsafe {
        if chosen { word(80 + 8 * i) } else { (block().add(STANDARD + 8 * i) as *const u64).read_volatile() }
    });
    let attributes = unsafe { Attributes::of(startup, flags) }?;
    let mut giving = marks | (inherit as u64) * GIVE_INHERIT | (chosen as u64) * GIVE_CHOSEN;
    if flags & CREATE_SUSPENDED != 0 {
        giving |= GIVE_SUSPENDED;
    }
    if flags & CREATE_BREAKAWAY_FROM_JOB != 0 {
        giving |= GIVE_BREAKS_AWAY;
    }
    if flags & DETACHED_PROCESS != 0 {
        giving |= GIVE_NO_CONSOLE;
    } else if flags & (CREATE_NO_WINDOW | CREATE_NEW_CONSOLE) != 0 {
        giving |= GIVE_OWN_CONSOLE;
    }
    // Before the kernel is asked, for the log to say it of a child that is
    // then made.
    let list = attributes.list.map(|given| attributes_handles(given, attributes.parent == 0)).transpose()?;
    if inherit && list.is_none() && attributes.parent == 0 {
        handles::say_what_stays();
    }
    let runtime = if word(72) == 0 { 0 } else { half(66) };
    // kernel/src/start.rs names each word.
    let wide = |s: &[u16]| [s.as_ptr() as u64, s.len() as u64];
    let [line, environment, directory, title, desktop] =
        [line, environment.all(), directory, asked.title, asked.desktop].map(wide);
    let mut record: [u64; 32] = [
        image.bytes().as_ptr() as u64, image.bytes().len() as u64,
        line[0], line[1], environment[0], environment[1], directory[0], directory[1],
        title[0], title[1], desktop[0], desktop[1], word(72), runtime,
        word(32), word(40), word(48), word(56), half(64),
        standard[0], standard[1], standard[2],
        giving,
        list.as_ref().map_or(0, |l| l.at as u64), list.as_ref().map_or(0, |l| l.all().len() as u64),
        attributes.parent,
        attributes.jobs.as_ptr() as u64, attributes.jobs.len() as u64,
        0, 0, 0, 0,
    ];
    let made = unsafe { call(SYS_CREATE, record.as_mut_ptr() as u64, core::mem::size_of_val(&record) as u64, 0) };
    if made >= FAILED {
        return Err(made as u32);
    }
    let [.., process, thread, pid, tid] = unsafe { (&raw const record).read_volatile() };
    unsafe {
        // Two handles, closed separately, as Windows gives: a program
        // closes the thread's at once and keeps the process's to wait on.
        info.write_unaligned(ProcessInformation {
            process: process as usize as Handle,
            thread: thread as usize as Handle,
            process_id: pid as u32,
            thread_id: tid as u32,
        });
    }
    Ok(())
}

/// Which of the two handles are marked for a child, by the
/// SECURITY_ATTRIBUTES for each.
unsafe fn marks(process: *const c_void, thread: *const c_void) -> u64 {
    unsafe {
        handles::inherits(process) as u64 * GIVE_MARKED_PROCESS
            | handles::inherits(thread) as u64 * GIVE_MARKED_THREAD
    }
}

/// The call's answer, and in the log what could not be started.
fn answer(made: Result<(), u32>, asked: &[u16]) -> i32 {
    let Err(code) = made else { return 1 };
    report(false, |l| {
        l.text("CreateProcess ");
        l.units(&asked[..asked.len().min(200)]);
        l.error(code);
    });
    set_error(code);
    0
}

unsafe fn maybe<'a>(s: *const u16) -> Option<&'a [u16]> {
    if s.is_null() { None } else { Some(unsafe { text(s) }) }
}

/// Of the security records, what they say about inheriting the two handles
/// is done. Who may do what is not: nothing here is refused to anyone yet.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessW(
    application: *const u16, line: *const u16, process: *mut c_void, thread: *mut c_void, inherit: i32,
    flags: u32, environment: *mut c_void, directory: *const u16, startup: *mut c_void,
    info: *mut ProcessInformation,
) -> i32 {
    unsafe {
        let (application, line) = (maybe(application), maybe(line));
        let startup = startup as *const u8;
        let of = |at: usize| {
            if startup.is_null() { None } else { maybe((startup.add(at) as *const *const u16).read_unaligned()) }
        };
        let made = given_environment(environment, flags).and_then(|environment| {
            let asked = Asked {
                application, line, environment, directory: maybe(directory),
                title: of(24).unwrap_or(&[]), desktop: of(16).unwrap_or(&[]),
            };
            create(asked, inherit != 0, marks(process, thread), flags, startup, info)
        });
        answer(made, application.or(line).unwrap_or(&[]))
    }
}

/// The environment a call gives, as UTF-16; None where it gives none.
unsafe fn given_environment(at: *const c_void, flags: u32) -> Result<Option<Run<u16>>, u32> {
    if at.is_null() {
        return Ok(None);
    }
    let made = unsafe {
        if flags & CREATE_UNICODE_ENVIRONMENT != 0 {
            let n = environment_length(at as *const u16);
            Run::<u16>::new(n).inspect(|r| {
                core::ptr::copy_nonoverlapping(at as *const u8, r.at as *mut u8, n * 2);
            })
        } else {
            env::widened_block(at as *const u8)
        }
    };
    made.map(Some).ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessA(
    application: *const u8, line: *const u8, process: *mut c_void, thread: *mut c_void, inherit: i32,
    flags: u32, environment: *mut c_void, directory: *const u8, startup: *mut c_void,
    info: *mut ProcessInformation,
) -> i32 {
    unsafe {
        let startup = startup as *const u8;
        let wide = |s: *const u8| if s.is_null() { Ok(None) } else { widened(s).map(Some).ok_or(ERROR_NOT_ENOUGH_MEMORY) };
        let of = |at: usize| {
            wide(if startup.is_null() { core::ptr::null() } else { (startup.add(at) as *const *const u8).read_unaligned() })
        };
        let all = || Ok((wide(application)?, wide(line)?, wide(directory)?, of(24)?, of(16)?,
                         given_environment(environment, flags)?));
        match all() {
            Ok((application, line, directory, title, desktop, environment)) => {
                fn view(r: &Option<Run<u16>>) -> Option<&[u16]> {
                    r.as_ref().map(|r| r.all())
                }
                let asked = Asked {
                    application: view(&application), line: view(&line), environment, directory: view(&directory),
                    title: view(&title).unwrap_or(&[]), desktop: view(&desktop).unwrap_or(&[]),
                };
                let made = create(asked, inherit != 0, marks(process, thread), flags, startup, info);
                answer(made, view(&application).or(view(&line)).unwrap_or(&[]))
            }
            Err(code) => answer(Err(code), &[]),
        }
    }
}
