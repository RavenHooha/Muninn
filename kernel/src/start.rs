//! What a program is started with: its command line, environment,
//! directory and the rest of a STARTUPINFO, and where they go.
//!
//! Windows keeps them in one block in the new process's own memory,
//! RTL_USER_PROCESS_PARAMETERS, which the PEB points at from 0x20, and so
//! does Muninn, at the same offsets: programs read it there, a C runtime
//! on its way out for one. The strings follow the block, and it is as
//! large as they need.
//!
//! `SYS_CREATE` is how one program starts another. What it asks for is in
//! one record of 64-bit words, below, because it is far more than a call
//! has registers for. Text is UTF-16 as the program had it, but for the
//! file to run, which is a path as the kernel spells them.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// One program starts another: the record's address and its size. The
/// first thread's number (`thread::Handle`), or `vm::FAILED` and why not.
pub const SYS_CREATE: u64 = 111;

// The record, by word. Lengths are in bytes for the image and the runtime
// data and in units for the rest, and count no closing zero, but for the
// environment, whose every string is closed by one.
const IMAGE: usize = 0;
const LINE: usize = 2;
const ENVIRONMENT: usize = 4;
const DIRECTORY: usize = 6;
const TITLE: usize = 8;
const DESKTOP: usize = 10;
const RUNTIME: usize = 12;
/// Two of STARTUPINFO's numbers a word, in its order: dwX, dwY, dwXSize,
/// dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags; then
/// wShowWindow alone.
const NUMBERS: usize = 14;
const STANDARD: usize = 19;
/// `INHERIT`, and nothing else yet.
const FLAGS: usize = 22;
/// How many words there are.
pub const WORDS: usize = 23;

const INHERIT: u64 = 1;

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_NOACCESS: u32 = 998;

/// The most a line may be, without its zero: a UNICODE_STRING's length is
/// sixteen bits of bytes, and Windows takes no more.
const LONGEST_LINE: u64 = 32_766;
/// The most an environment may be, in units. Windows sets no limit; this
/// is what the window its block goes in leaves, and some megabytes.
const LONGEST_ENVIRONMENT: u64 = 3 * 1024 * 1024;

/// How large the block itself is, before its strings: to the end of
/// EnvironmentSize, at 0x3F0, and rounded.
const BLOCK: usize = 0x400;

#[derive(Default, Clone)]
pub struct Start {
    pub line: Vec<u16>,
    /// None for a program nobody's program started: kernel32 gives it the
    /// variables a Windows process begins with.
    pub environment: Option<Vec<u16>>,
    /// As Windows spells it, with its drive: `C:\Games`. Empty is the
    /// root.
    pub directory: Vec<u16>,
    pub title: Vec<u16>,
    pub desktop: Vec<u16>,
    /// lpReserved2: what one C runtime tells the next about its files.
    pub runtime: Vec<u8>,
    pub numbers: [u32; 9],
}

impl Start {
    pub fn with_line(line: &str) -> Start {
        Start { line: line.encode_utf16().take(LONGEST_LINE as usize).collect(), ..Start::default() }
    }

    /// How many bytes the block and its strings take, the image's path
    /// among them.
    pub fn size(&self, image: &[u16]) -> usize {
        let text = |s: &[u16]| (s.len() * 2 + 2).next_multiple_of(8);
        BLOCK
            + text(image)
            + text(&self.line)
            + self.environment.as_ref().map_or(0, |e| text(e))
            // The directory with a separator behind it, and room for the
            // longest there is: a program that writes a new one does it
            // in place.
            + text(&self.directory).max(DIRECTORY_ROOM + 8)
            + text(&self.title)
            + text(&self.desktop)
            + text(&[])
            + self.runtime.len().next_multiple_of(8)
    }

    /// Writes it all at `at`, for a program whose image is `image`.
    ///
    /// # Safety
    /// `size` zeroed bytes at `at` are mapped and writable, and nothing
    /// else uses them.
    pub unsafe fn write(&self, at: u64, image: &[u16], standard: [u64; 3]) {
        let mut next = at + BLOCK as u64;
        // A string after the ones before it, and where it went.
        let mut put = |s: &[u16], room: usize| {
            let here = next;
            unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), here as *mut u16, s.len()) };
            next += (s.len() * 2 + 2).next_multiple_of(8).max(room) as u64;
            here
        };
        let word = |offset: u64, v: u32| unsafe { ((at + offset) as *mut u32).write(v) };
        let long = |offset: u64, v: u64| unsafe { ((at + offset) as *mut u64).write(v) };
        let name = |offset: u64, bytes: usize, room: usize, buffer: u64| {
            word(offset, bytes as u32 | (room.min(0xFFFE) as u32) << 16);
            long(offset + 8, buffer);
        };
        let string = |offset: u64, s: &[u16], buffer: u64| name(offset, s.len() * 2, s.len() * 2 + 2, buffer);

        let root = [b'C' as u16, b':' as u16, b'\\' as u16];
        let mut directory = self.directory.clone();
        if directory.is_empty() {
            directory.extend(root);
        }
        if directory.last() != Some(&(b'\\' as u16)) {
            directory.push(b'\\' as u16);
        }
        let here = put(&directory, DIRECTORY_ROOM + 8);
        name(0x38, directory.len() * 2, DIRECTORY_ROOM, here);  // CurrentDirectory
        string(0x60, image, put(image, 0));                     // ImagePathName
        string(0x70, &self.line, put(&self.line, 0));           // CommandLine
        string(0xB0, &self.title, put(&self.title, 0));         // WindowTitle
        string(0xC0, &self.desktop, put(&self.desktop, 0));     // DesktopInfo
        string(0xD0, &[], put(&[], 0));                         // ShellInfo, which nobody gives
        if let Some(environment) = &self.environment {
            long(0x80, put(environment, 0));                    // Environment
            long(0x3F0, environment.len() as u64 * 2 + 2);      // EnvironmentSize
        }
        for (i, &n) in self.numbers.iter().enumerate() {
            word(0x88 + 4 * i as u64, n);                       // StartingX to ShowWindowFlags
        }
        for (i, &h) in standard.iter().enumerate() {
            long(0x20 + 8 * i as u64, h);
        }
        if !self.runtime.is_empty() {
            unsafe { core::ptr::copy_nonoverlapping(self.runtime.as_ptr(), next as *mut u8, self.runtime.len()) };
            name(0xE0, self.runtime.len(), self.runtime.len(), next);   // RuntimeData
            next += self.runtime.len().next_multiple_of(8) as u64;
        }
        word(0, (next - at) as u32);                            // MaximumLength
        word(4, (next - at) as u32);                            // Length
        word(8, 1);                                             // Flags: its pointers are pointers
    }
}

/// The room Windows leaves for the current directory: MAX_PATH units.
const DIRECTORY_ROOM: usize = 520;

/// `len` units or bytes at `ptr` in the caller's memory.
fn text<T: Copy + Default>(ptr: u64, len: u64, most: u64) -> Result<Vec<T>, u32> {
    if len > most {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let mut out = vec![T::default(); len as usize];
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u8, core::mem::size_of_val(&out[..]))
    };
    if crate::vm::copy_from_user(bytes, ptr) { Ok(out) } else { Err(ERROR_NOACCESS) }
}

/// `SYS_CREATE`.
///
/// # Safety
/// Called from a system call, with the caller's tables active.
pub unsafe fn create(record: u64, size: u64) -> Result<crate::thread::Handle, u32> {
    if size != (WORDS * 8) as u64 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let r: Vec<u64> = text(record, WORDS as u64, WORDS as u64)?;
    let image = String::from_utf8(text(r[IMAGE], r[IMAGE + 1], 4096)?).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let units = |at: usize, most: u64| text::<u16>(r[at], r[at + 1], most);
    let mut numbers = [0u32; 9];
    for (i, n) in numbers.iter_mut().enumerate() {
        *n = (r[NUMBERS + i / 2] >> (32 * (i % 2))) as u32;
    }
    let start = Start {
        line: units(LINE, LONGEST_LINE)?,
        environment: Some(units(ENVIRONMENT, LONGEST_ENVIRONMENT)?),
        directory: units(DIRECTORY, DIRECTORY_ROOM as u64 / 2)?,
        title: units(TITLE, LONGEST_LINE)?,
        desktop: units(DESKTOP, LONGEST_LINE)?,
        runtime: text(r[RUNTIME], r[RUNTIME + 1], 0xFFFF)?,
        numbers,
    };
    let standard = [r[STANDARD], r[STANDARD + 1], r[STANDARD + 2]];
    unsafe {
        crate::user::spawn_process_on(&image, start, standard, r[FLAGS] & INHERIT != 0, crate::thread::another_core())
    }
}

/// Error 8, for the places that start programs.
pub const NO_MEMORY: u32 = ERROR_NOT_ENOUGH_MEMORY;
