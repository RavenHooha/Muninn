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
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::handles::Object;
use crate::job::Job;
use crate::life::may;

/// One program starts another: the record's address and its size. Zero, and
/// what was made in the record, or `vm::FAILED` and why not.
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
/// `INHERIT` and the rest.
const FLAGS: usize = 22;
/// The handles to pass on, four bytes each, and how many. An address of
/// zero is no list, which is not the same as an empty one.
const LIST: usize = 23;
/// A handle to the process it is to be a child of, and to have handles
/// from; zero for the caller.
const PARENT: usize = 25;
/// The jobs it is to begin in besides its parent's, eight bytes each, and
/// how many.
const JOBS: usize = 26;
/// Written back: a handle to the process, one to its first thread, and
/// the numbers of both.
const ANSWER: usize = 28;
/// How many words there are.
pub const WORDS: usize = 32;

/// bInheritHandles.
const INHERIT: u64 = 1;
/// The standard handles are ones the caller chose, by
/// STARTF_USESTDHANDLES. Without it they are the caller's own.
const CHOSEN: u64 = 2;
/// CREATE_NO_WINDOW or CREATE_NEW_CONSOLE: a console, and not the
/// caller's. There is one screen, so what is written comes out in the
/// same place; but nothing of the caller's is in the way of it.
const OWN_CONSOLE: u64 = 4;
/// DETACHED_PROCESS.
const NO_CONSOLE: u64 = 8;
/// CREATE_SUSPENDED: its first thread runs once it is resumed.
const SUSPENDED: u64 = 16;
/// The handles answered are marked for a child: the process's, and the
/// thread's.
const MARK_PROCESS: u64 = 32;
const MARK_THREAD: u64 = 64;
/// CREATE_BREAKAWAY_FROM_JOB: it is not to be in its parent's jobs.
const BREAKS_AWAY: u64 = 128;

/// The most handles a list may name.
const LONGEST_LIST: u64 = 4096;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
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

/// Which console a program is started with.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Console {
    /// Its parent's.
    #[default]
    Shared,
    Own,
    None,
}

/// What a program is given of its parent's handles.
#[derive(Default)]
pub struct Given {
    /// Whether any: bInheritHandles.
    pub inherit: bool,
    /// Which, or all that are marked for it.
    pub list: Option<Vec<u32>>,
    pub standard: [u64; 3],
    /// Whether the parent chose those, or they are its own.
    pub chosen: bool,
    pub console: Console,
    /// Whether it is to wait before its first instruction.
    pub suspended: bool,
    /// The jobs it begins in, its parent's among them.
    pub jobs: Vec<Arc<Job>>,
}

impl Given {
    /// Whether the parent has what it says it gives. Asked before the
    /// program is laid out.
    pub fn check(&self, parent: Option<&crate::process::Process>) -> Result<(), u32> {
        match (parent, &self.list) {
            (Some(p), Some(list)) if self.inherit => crate::handles::check_list(p, list),
            (_, Some(_)) => Err(ERROR_INVALID_PARAMETER),
            _ => Ok(()),
        }
    }

    /// Gives them to `child`, which has not run, and says which are to be
    /// its input, output and error. As Windows does it, by asking it:
    ///
    /// - chosen ones go by number, whether or not that handle was passed
    ///   on - but only where handles are inherited. Where they are not,
    ///   the child has the console, whatever was chosen, and a console of
    ///   its own stands in for one that is null;
    /// - where none were chosen, a child on its parent's console has its
    ///   parent's: the same numbers, or without inheriting a duplicate of
    ///   each, marked for a child or not;
    /// - and on a console of its own it has that.
    pub fn hand_over(&self, parent: Option<&crate::process::Process>, child: &crate::process::Process) -> [u64; 3] {
        let console = || {
            if self.console == Console::None {
                return [0; 3];
            }
            crate::handles::give_consoles(child);
            crate::handles::CONSOLES
        };
        let Some(parent) = parent else { return console() };
        if self.inherit {
            crate::handles::pass_on(parent, child, self.list.as_deref());
        }
        match (self.chosen, self.inherit, self.console) {
            (true, true, Console::Own) => {
                let own = console();
                core::array::from_fn(|i| if self.standard[i] == 0 { own[i] } else { self.standard[i] })
            }
            (true, true, _) | (false, true, Console::Shared) => self.standard,
            (false, false, Console::Shared) => {
                self.standard.map(|h| crate::handles::copy_to(parent, h, child).unwrap_or(0))
            }
            _ => console(),
        }
    }
}

/// The room Windows leaves for the current directory: MAX_PATH units.
const DIRECTORY_ROOM: usize = 520;

/// `len` units or bytes at `ptr` in the caller's memory.
fn text<T: Copy + Default>(ptr: u64, len: u64, most: u64) -> Result<Vec<T>, u32> {
    if len > most {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    // At most `most`, which every caller has a number for.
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
pub unsafe fn create(record: u64, size: u64) -> Result<(), u32> {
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
    let flag = |bit: u64| r[FLAGS] & bit != 0;
    let me = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let named = match r[PARENT] {
        0 => None,
        h => Some(match crate::handles::named(h)? {
            (_, access) if access & may::process::CREATE_PROCESS == 0 => return Err(ERROR_ACCESS_DENIED),
            (Object::Process(body), _) => crate::process::pin(&body).ok_or(ERROR_ACCESS_DENIED)?,
            _ => return Err(ERROR_INVALID_HANDLE),
        }),
    };
    let parent = named.as_deref().unwrap_or(me);
    let mut jobs = crate::job::inherited(&parent.body, flag(BREAKS_AWAY))?;
    for h in text::<u64>(r[JOBS], r[JOBS + 1], LONGEST_LIST)? {
        jobs.push(crate::job::to_start_in(h)?);
    }
    let given = Given {
        inherit: flag(INHERIT),
        list: match r[LIST] {
            0 => None,
            at => Some(text(at, r[LIST + 1], LONGEST_LIST)?),
        },
        standard: [r[STANDARD], r[STANDARD + 1], r[STANDARD + 2]],
        chosen: flag(CHOSEN),
        console: match (flag(NO_CONSOLE), flag(OWN_CONSOLE)) {
            (true, _) => Console::None,
            (_, true) => Console::Own,
            _ => Console::Shared,
        },
        suspended: flag(SUSPENDED),
        jobs,
    };
    // Asked before there is a program that nobody could be told of.
    let answer = record + (ANSWER * 8) as u64;
    if !crate::user::writable(answer, 32) {
        return Err(ERROR_NOACCESS);
    }
    let made = unsafe {
        crate::user::spawn_process_on(&image, start, Some(parent), given, crate::thread::another_core())
    }?;
    let (pid, tid) = (made.body.pid, made.strand.tid());
    let handles = crate::handles::add(me, Object::Process(made.body.clone()), may::ALL, flag(MARK_PROCESS))
        .and_then(|p| Ok((p, crate::handles::add(me, Object::Thread(made.strand), may::ALL, flag(MARK_THREAD))?)));
    let told = handles.and_then(|(process, thread)| {
        let words = [process as u64, thread as u64, pid as u64, tid as u64];
        let bytes = unsafe { core::slice::from_raw_parts(words.as_ptr() as *const u8, 32) };
        if crate::vm::copy_to_user(answer, bytes) { Ok(()) } else { Err(ERROR_NOACCESS) }
    });
    if told.is_err() {
        // It has no owner, so it does not stay.
        if let Some(p) = crate::process::pin(&made.body) {
            p.end(1);
        }
    }
    told
}

/// Error 8, for the places that start programs.
pub const NO_MEMORY: u32 = ERROR_NOT_ENOUGH_MEMORY;
