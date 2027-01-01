//! What is said between the picker and the program that asked.
//!
//! The asker starts the picker with a pipe as its standard input and
//! another as its standard output, and the two talk in lines of UTF-8,
//! each a word and then, after one space, the rest of the line. A word
//! either side does not know is skipped, so more can be said later
//! without either having to change. Paths are spelled as the kernel
//! spells them: from the root, `\` between the parts, no drive.
//! ARCHITECTURE.md ("Choosing a file") has every word; this file is the
//! picker's half of it.

use crate::text::{narrow, parsed, wide};
use alloc::vec::Vec;
use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn ReadFile(file: Handle, into: *mut u8, room: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(file: Handle, from: *const u8, len: u32, wrote: *mut u32, overlapped: *mut c_void) -> i32;
}

const STD_INPUT_HANDLE: u32 = -10i32 as u32;
const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

/// The version of all this that the picker speaks.
pub const VERSION: u64 = 1;

/// What is wanted of the person.
#[derive(Clone, Copy, PartialEq)]
pub enum Want {
    /// One file that is there.
    Open,
    /// One or more.
    OpenMany,
    /// A name to write a file under.
    Save,
    /// A folder.
    Folder,
}

/// What the asker said before `show`.
pub struct Request {
    pub version: Option<u64>,
    pub want: Option<Want>,
    pub title: Vec<u16>,
    /// The words on the button that says yes.
    pub accept: Vec<u16>,
    pub folder: Vec<u16>,
    pub name: Vec<u16>,
    /// Kinds of file to show, each its words and its patterns.
    pub types: Vec<(Vec<u16>, Vec<Vec<u16>>)>,
    /// Which is chosen at first, from 0.
    pub type_at: usize,
    /// What a name typed without an ending is given, for saving.
    pub extension: Vec<u16>,
    pub must_file: bool,
    pub must_folder: bool,
    pub ask_replace: bool,
    pub ask_create: bool,
    pub hidden: bool,
    /// The desktop's number for the window this is for.
    pub for_window: Option<u64>,
}

impl Request {
    pub const fn new() -> Request {
        Request {
            version: None,
            want: None,
            title: Vec::new(),
            accept: Vec::new(),
            folder: Vec::new(),
            name: Vec::new(),
            types: Vec::new(),
            type_at: 0,
            extension: Vec::new(),
            must_file: false,
            must_folder: false,
            ask_replace: false,
            ask_create: false,
            hidden: false,
            for_window: None,
        }
    }

    /// Takes one line of the request. True for `show`, which ends it.
    pub fn take(&mut self, word: &[u8], rest: &[u8]) -> bool {
        match word {
            b"muninn-picker" => self.version = parsed(rest),
            b"want" => {
                self.want = match rest {
                    b"open" => Some(Want::Open),
                    b"open-many" => Some(Want::OpenMany),
                    b"save" => Some(Want::Save),
                    b"folder" => Some(Want::Folder),
                    _ => None,
                }
            }
            b"title" => self.title = wide(rest),
            b"accept" => self.accept = wide(rest),
            b"folder" => self.folder = wide(rest),
            b"name" => self.name = wide(rest),
            b"type" => {
                let (words, patterns) = match rest.iter().position(|&b| b == b'\t') {
                    Some(tab) => (&rest[..tab], &rest[tab + 1..]),
                    None => (rest, rest),
                };
                let patterns: Vec<Vec<u16>> = patterns
                    .split(|&b| b == b';')
                    .map(|p| wide(p.trim_ascii()))
                    .filter(|p| !p.is_empty())
                    .collect();
                self.types.push((wide(words), patterns));
            }
            b"type-at" => self.type_at = parsed(rest).map_or(0, |n| n.saturating_sub(1) as usize),
            b"extension" => self.extension = wide(rest.strip_prefix(b".").unwrap_or(rest)),
            b"must" => match rest {
                b"file" => self.must_file = true,
                b"folder" => self.must_folder = true,
                _ => {}
            },
            b"ask" => match rest {
                b"replace" => self.ask_replace = true,
                b"create" => self.ask_create = true,
                _ => {}
            },
            b"hidden" => self.hidden = true,
            b"for" => self.for_window = parsed(rest),
            b"show" => return true,
            _ => {}
        }
        false
    }
}

/// One line to the asker: a word, and text after it if there is any.
pub fn say(word: &str, text: &[u16]) {
    let mut line = Vec::with_capacity(word.len() + text.len() + 2);
    line.extend_from_slice(word.as_bytes());
    if !text.is_empty() {
        line.push(b' ');
        // A line is a line: text with an end of line in it would be two.
        line.extend(narrow(text).into_iter().map(|b| if b == b'\n' || b == b'\r' { b' ' } else { b }));
    }
    line.push(b'\n');
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let mut at = 0;
    while at < line.len() {
        let mut wrote = 0u32;
        let ok = unsafe { WriteFile(out, line[at..].as_ptr(), (line.len() - at) as u32, &mut wrote, core::ptr::null_mut()) };
        if ok == 0 || wrote == 0 {
            // Nobody is listening any more; the reading side finds that
            // out too, and that is what ends the picker.
            return;
        }
        at += wrote as usize;
    }
}

/// Reads the asker's lines until there are no more, handing each to
/// `each` as its word and the rest. Returns when the pipe is closed or
/// broken, which is the asker gone.
pub fn listen(mut each: impl FnMut(&[u8], &[u8])) {
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut kept: Vec<u8> = Vec::new();
    let mut block = [0u8; 1024];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(input, block.as_mut_ptr(), block.len() as u32, &mut read, core::ptr::null_mut()) };
        if ok == 0 || read == 0 {
            return;
        }
        kept.extend_from_slice(&block[..read as usize]);
        while let Some(end) = kept.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = kept.drain(..=end).collect();
            let line = &line[..line.len() - 1];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let (word, rest) = match line.iter().position(|&b| b == b' ') {
                Some(space) => (&line[..space], &line[space + 1..]),
                None => (line, &line[line.len()..]),
            };
            if !word.is_empty() {
                each(word, rest);
            }
        }
        // A line longer than any path or title can be is not a line of
        // this conversation.
        if kept.len() > 0x2_0000 {
            return;
        }
    }
}
