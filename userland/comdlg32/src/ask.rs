//! Asking the picker: starting it, saying what is wanted, and hearing
//! what the person chose.
//!
//! The picker is a program of the desktop's (`userland/picker`), and what
//! is said to it is Muninn's, not Windows': lines of text over two pipes,
//! with paths as the kernel spells them (ARCHITECTURE.md, "Choosing a
//! file"). This file is the Windows side's whole knowledge of it. The
//! calls a Windows program makes - `GetOpenFileName`, `IFileDialog` -
//! fill in an `Ask`, call `run`, and put what comes back where their
//! caller expects it.
//!
//! While the picker is up the calling thread does what a thread inside a
//! modal dialog does on Windows: it goes on taking its messages, so the
//! program's windows are still painted and its timers still run, and the
//! window the dialog is for is disabled, so that nothing typed or pressed
//! reaches it. A thread of this library's reads the picker's lines and
//! rings for the calling thread, which is the only one that acts on them.

use crate::sync::Lock;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering::Acquire};

pub type Handle = *mut c_void;

#[repr(C)]
struct Msg {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

/// STARTUPINFOEXW.
#[repr(C)]
struct StartupInfo {
    size: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    columns: u32,
    rows: u32,
    fill: u32,
    flags: u32,
    show: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    input: Handle,
    output: Handle,
    error: Handle,
    attributes: *mut u8,
}

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *mut c_void, size: u32) -> i32;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn CreateProcessW(
        program: *const u16, line: *mut u16, process_security: *mut c_void, thread_security: *mut c_void,
        inherit: i32, flags: u32, environment: *mut c_void, directory: *const u16, startup: *const StartupInfo,
        info: *mut ProcessInformation,
    ) -> i32;
    fn InitializeProcThreadAttributeList(list: *mut u8, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut u8, flags: u32, attribute: usize, value: *mut c_void, size: usize, previous: *mut c_void,
        returned: *mut usize,
    ) -> i32;
    fn ReadFile(file: Handle, into: *mut u8, room: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn WriteFile(file: Handle, from: *const u8, len: u32, wrote: *mut u32, overlapped: *mut c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateEventW(security: *mut c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CreateThread(
        security: *const c_void, stack: usize, start: extern "system" fn(*mut c_void) -> u32, with: *mut c_void,
        flags: u32, id: *mut u32,
    ) -> Handle;
    fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16) -> u32;
    fn GetStdHandle(which: u32) -> Handle;
    fn OutputDebugStringA(text: *const u8);
    fn GetTickCount() -> u32;
    /// The desk, asked how things are this instant (kernel/src/desk.rs).
    fn muninn_input(what: u64, a: u64, b: u64, c: u64) -> u64;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MsgWaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32, mask: u32) -> u32;
    fn PeekMessageW(msg: *mut Msg, window: Handle, first: u32, last: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(code: i32);
    fn IsWindow(window: Handle) -> i32;
    fn IsWindowVisible(window: Handle) -> i32;
    fn IsWindowEnabled(window: Handle) -> i32;
    fn EnableWindow(window: Handle, enable: i32) -> i32;
    fn GetAncestor(window: Handle, how: u32) -> Handle;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn muninn_glass_of(window: Handle) -> u64;
}

const SEPARATOR: u16 = b'\\' as u16;
const COLON: u16 = b':' as u16;

/// What is wanted of the person, in the picker's words.
#[derive(Clone, Copy, PartialEq)]
pub enum Want {
    Open,
    OpenMany,
    Save,
    Folder,
}

/// One request. Paths are Windows' here, and become the kernel's on the
/// way out.
pub struct Ask {
    pub want: Want,
    pub title: Vec<u16>,
    /// The words on the button that says yes; none for the picker's own.
    pub accept: Vec<u16>,
    /// The folder to begin in; none for the picker's choice.
    pub folder: Vec<u16>,
    pub name: Vec<u16>,
    /// Kinds of file: the words for each, and its patterns with `;`
    /// between them.
    pub kinds: Vec<(Vec<u16>, Vec<u16>)>,
    /// Which kind is chosen at first, from 1; 0 for the first.
    pub kind_at: u32,
    pub extension: Vec<u16>,
    pub must_file: bool,
    pub must_folder: bool,
    pub ask_replace: bool,
    pub ask_create: bool,
    pub hidden: bool,
    /// The window it is for, or null.
    pub owner: Handle,
}

/// What the picker said, as the calling thread is told of it.
pub enum Heard<'a> {
    /// It is on the screen.
    Shown,
    /// The folder it shows, as Windows spells it.
    Folder(&'a [u16]),
    /// The kind of file chosen, from 1.
    Kind(u32),
    /// What is lit in the list; empty for nothing.
    Marked(&'a [u16]),
    /// These are what the person chose: will they do?
    Chose(&'a [Vec<u16>]),
}

/// What the calling thread says back.
pub enum Say {
    Nothing,
    /// To `Chose`: they will do.
    Yes,
    /// To `Chose`: they will not, and these words say why, if any.
    No(Vec<u16>),
    /// Take the picker down.
    Close,
}

/// How a request ended.
pub enum Ended {
    /// With these chosen, as Windows spells them.
    Chosen(Vec<Vec<u16>>),
    /// With nothing chosen.
    Nothing,
    /// The picker could not be started, or did not understand.
    Failed,
}

/// A path of Windows' as the kernel spells it: whole, without its drive,
/// and without a `\` at the end unless it is the root.
pub fn kernel_spelling(path: &[u16]) -> Vec<u16> {
    let with_end: Vec<u16> = path.iter().copied().chain([0]).collect();
    let mut whole = alloc::vec![0u16; 1024];
    let n = unsafe { GetFullPathNameW(with_end.as_ptr(), whole.len() as u32, whole.as_mut_ptr(), core::ptr::null_mut()) }
        as usize;
    let whole = if n == 0 || n >= whole.len() { path } else { &whole[..n] };
    let mut out = if whole.len() >= 2 && whole[1] == COLON { whole[2..].to_vec() } else { whole.to_vec() };
    while out.len() > 1 && out.last() == Some(&SEPARATOR) {
        out.pop();
    }
    if out.is_empty() {
        out.push(SEPARATOR);
    }
    out
}

/// A path of the kernel's as Windows spells it: on drive C:, which is
/// the one drive there is.
pub fn windows_spelling(path: &[u16]) -> Vec<u16> {
    let mut out = alloc::vec![b'C' as u16, COLON];
    out.extend_from_slice(path);
    out
}

fn wide(bytes: &[u8]) -> Vec<u16> {
    match core::str::from_utf8(bytes) {
        Ok(s) => s.encode_utf16().collect(),
        Err(_) => bytes.iter().map(|&b| b as u16).collect(),
    }
}

/// One line for the picker: a word and, after a space, text as UTF-8.
fn line(out: &mut Vec<u8>, word: &str, text: &[u16]) {
    out.extend_from_slice(word.as_bytes());
    if !text.is_empty() {
        out.push(b' ');
        for c in char::decode_utf16(text.iter().copied()) {
            let c = c.unwrap_or('\u{FFFD}');
            // A line is a line.
            let c = if c == '\n' || c == '\r' { ' ' } else { c };
            let mut four = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut four).as_bytes());
        }
    }
    out.push(b'\n');
}

fn number(v: u64) -> Vec<u16> {
    alloc::format!("{v}").encode_utf16().collect()
}

fn write(pipe: Handle, bytes: &[u8]) -> bool {
    let mut at = 0;
    while at < bytes.len() {
        let mut wrote = 0u32;
        let ok = unsafe { WriteFile(pipe, bytes[at..].as_ptr(), (bytes.len() - at) as u32, &mut wrote, core::ptr::null_mut()) };
        if ok == 0 || wrote == 0 {
            return false;
        }
        at += wrote as usize;
    }
    true
}

/// What the reading thread and the calling thread share.
struct Shared {
    /// The picker's end of talking, to read from.
    from: Handle,
    /// Rung for each line, and at the end.
    bell: Handle,
    /// The lines not yet acted on; None after the last.
    lines: Lock<(VecDeque<Vec<u8>>, bool)>,
}

extern "system" fn reader(with: *mut c_void) -> u32 {
    let shared = unsafe { &*(with as *const Shared) };
    let mut kept: Vec<u8> = Vec::new();
    let mut block = [0u8; 1024];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(shared.from, block.as_mut_ptr(), block.len() as u32, &mut read, core::ptr::null_mut()) };
        if ok == 0 || read == 0 || kept.len() > 0x2_0000 {
            break;
        }
        kept.extend_from_slice(&block[..read as usize]);
        let mut any = false;
        while let Some(end) = kept.iter().position(|&b| b == b'\n') {
            let mut one: Vec<u8> = kept.drain(..=end).collect();
            one.pop();
            if one.last() == Some(&b'\r') {
                one.pop();
            }
            shared.lines.with(|l| l.0.push_back(one));
            any = true;
        }
        if any {
            unsafe { SetEvent(shared.bell) };
        }
    }
    shared.lines.with(|l| l.1 = true);
    unsafe { SetEvent(shared.bell) };
    0
}

/// The picker, started: its process, and the pipe to say things down.
struct Picker {
    process: Handle,
    to: Handle,
    from: Handle,
}

fn start() -> Option<Picker> {
    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STARTF_USESTDHANDLES: u32 = 0x100;
    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x8_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const HANDLE_LIST: usize = 0x2_0002;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    unsafe {
        // Two pipes: ours to it, and its to us. The picker gets the
        // reading end of the first and the writing end of the second,
        // and those two handles only.
        let (mut its_in, mut our_out, mut our_in, mut its_out) =
            (core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut());
        if CreatePipe(&mut its_in, &mut our_out, core::ptr::null_mut(), 0) == 0 {
            return None;
        }
        if CreatePipe(&mut our_in, &mut its_out, core::ptr::null_mut(), 0) == 0 {
            CloseHandle(its_in);
            CloseHandle(our_out);
            return None;
        }
        SetHandleInformation(its_in, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        SetHandleInformation(its_out, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        let mut given = [its_in, its_out];
        let mut list = [0u8; 64];
        let mut size = list.len();
        let listed = InitializeProcThreadAttributeList(list.as_mut_ptr(), 1, 0, &mut size) != 0
            && UpdateProcThreadAttribute(
                list.as_mut_ptr(), 0, HANDLE_LIST, given.as_mut_ptr() as *mut c_void, size_of_val(&given),
                core::ptr::null_mut(), core::ptr::null_mut(),
            ) != 0;
        let mut startup: StartupInfo = core::mem::zeroed();
        startup.size = size_of::<StartupInfo>() as u32;
        startup.flags = STARTF_USESTDHANDLES;
        startup.input = its_in;
        startup.output = its_out;
        startup.error = GetStdHandle(STD_ERROR_HANDLE);
        startup.attributes = list.as_mut_ptr();
        // It is where the system's own programs are.
        let mut program = alloc::vec![0u16; 300];
        let n = GetSystemDirectoryW(program.as_mut_ptr(), 260) as usize;
        program.truncate(n.min(259));
        if program.last() != Some(&SEPARATOR) {
            program.push(SEPARATOR);
        }
        program.extend("PICKER.EXE\0".encode_utf16());
        let mut command: Vec<u16> = "PICKER.EXE\0".encode_utf16().collect();
        let mut info: ProcessInformation = core::mem::zeroed();
        let started = listed
            && CreateProcessW(
                program.as_ptr(), command.as_mut_ptr(), core::ptr::null_mut(), core::ptr::null_mut(), 1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, core::ptr::null_mut(), core::ptr::null(), &startup,
                &mut info,
            ) != 0;
        CloseHandle(its_in);
        CloseHandle(its_out);
        if !started {
            CloseHandle(our_out);
            CloseHandle(our_in);
            return None;
        }
        CloseHandle(info.thread);
        Some(Picker { process: info.process, to: our_out, from: our_in })
    }
}

/// A line on the log: what was asked of the picker and what came of it,
/// which is the first thing anybody wants to know of a program whose
/// "save as" did nothing.
fn note(text: alloc::string::String) {
    let line = alloc::format!("comdlg32: {text}\0");
    unsafe { OutputDebugStringA(line.as_ptr()) };
}

fn lossy(text: &[u16]) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(text)
}

/// Whether the window in front of the machine, this instant, is this
/// program's window of that number. Asked of the desk itself: what
/// `GetForegroundWindow` says is what the window's own thread last heard,
/// and the thread that waits here may be that thread.
fn in_front(number: u64) -> bool {
    /// The keyboard and the pointer as they are, as the desk writes
    /// them (kernel/src/desk.rs, `Now`; the same in user32).
    #[repr(C)]
    struct Now {
        down: [u64; 8],
        toggles: u32,
        buttons: u32,
        x: i32,
        y: i32,
        /// The window in front plus one if it is this program's.
        front: u32,
        clipped: u32,
        clip: [i32; 4],
        mouse: u32,
    }
    let mut now: Now = unsafe { core::mem::zeroed() };
    unsafe { muninn_input(1, &raw mut now as u64, 0, 0) };
    now.front as u64 == number + 1
}

/// The desktop's number for the window a dialog is for: a window of this
/// program's that is on the screen, or the window a program that started
/// this one calls by that handle (`muninn_glass_of` in user32 says why).
fn desktop_number(owner: Handle) -> Option<u64> {
    const GA_ROOT: u32 = 2;
    unsafe {
        if owner.is_null() {
            return None;
        }
        let top = if IsWindow(owner) != 0 {
            let top = GetAncestor(owner, GA_ROOT);
            if top.is_null() || IsWindowVisible(top) == 0 {
                return None;
            }
            top
        } else {
            owner
        };
        Some(muninn_glass_of(top)).filter(|&n| n != u64::MAX)
    }
}

/// Asks, and does not return until the person has answered or the picker
/// is gone. `hear` is told what the picker says as it says it, on the
/// calling thread, and may answer. `close` is looked at whenever the
/// thread has taken its messages: set, by whatever a message led to, it
/// takes the picker down.
pub fn run(ask: &Ask, close: &AtomicBool, hear: &mut dyn FnMut(Heard) -> Say) -> Ended {
    const QS_ALLINPUT: u32 = 0x04FF;
    const PM_REMOVE: u32 = 1;
    const WM_QUIT: u32 = 0x0012;
    const INFINITE: u32 = u32::MAX;
    const WAIT_TIMEOUT: u32 = 0x102;
    let Some(picker) = start() else { return Ended::Failed };

    let mut request = Vec::new();
    line(&mut request, "muninn-picker", &number(1));
    line(&mut request, "want", &match ask.want {
        Want::Open => "open",
        Want::OpenMany => "open-many",
        Want::Save => "save",
        Want::Folder => "folder",
    }.encode_utf16().collect::<Vec<u16>>());
    if !ask.title.is_empty() {
        line(&mut request, "title", &ask.title);
    }
    if !ask.accept.is_empty() {
        line(&mut request, "accept", &ask.accept);
    }
    if !ask.folder.is_empty() {
        line(&mut request, "folder", &kernel_spelling(&ask.folder));
    }
    if !ask.name.is_empty() {
        line(&mut request, "name", &ask.name);
    }
    for (words, patterns) in &ask.kinds {
        let mut both = words.clone();
        both.push(b'\t' as u16);
        both.extend_from_slice(patterns);
        line(&mut request, "type", &both);
    }
    if ask.kind_at > 1 {
        line(&mut request, "type-at", &number(ask.kind_at as u64));
    }
    if !ask.extension.is_empty() {
        line(&mut request, "extension", &ask.extension);
    }
    for (on, word, what) in [
        (ask.must_file, "must", "file"),
        (ask.must_folder, "must", "folder"),
        (ask.ask_replace, "ask", "replace"),
        (ask.ask_create, "ask", "create"),
        (ask.hidden, "hidden", ""),
    ] {
        if on {
            line(&mut request, word, &what.encode_utf16().collect::<Vec<u16>>());
        }
    }
    if let Some(n) = desktop_number(ask.owner) {
        line(&mut request, "for", &number(n));
    }
    line(&mut request, "show", &[]);
    note(alloc::format!(
        "the picker is asked for {}: title \"{}\", folder \"{}\", name \"{}\", {} kind(s) of file, extension \"{}\"{}{}{}{}, for {}",
        match ask.want {
            Want::Open => "a file",
            Want::OpenMany => "files",
            Want::Save => "a name to save under",
            Want::Folder => "a folder",
        },
        lossy(&ask.title), lossy(&ask.folder), lossy(&ask.name), ask.kinds.len(), lossy(&ask.extension),
        if ask.must_file { ", which must be there" } else { "" },
        if ask.must_folder { ", in a folder that is" } else { "" },
        if ask.ask_replace { ", asking before one is replaced" } else { "" },
        if ask.ask_create { ", asking before one is made" } else { "" },
        match desktop_number(ask.owner) {
            Some(n) if unsafe { IsWindow(ask.owner) } != 0 => alloc::format!("window {n}"),
            Some(n) => alloc::format!("window {n}, of the program that started this one"),
            None if ask.owner.is_null() => alloc::string::String::from("no window"),
            None => alloc::string::String::from("a window nobody knows"),
        },
    ));

    // The window it is for takes nothing while it is up, as the owner of
    // a modal dialog does not; it is given back what it had afterwards.
    let owner = if !ask.owner.is_null() && unsafe { IsWindow(ask.owner) } != 0 { ask.owner } else { core::ptr::null_mut() };
    let disabled = !owner.is_null() && unsafe { IsWindowEnabled(owner) != 0 && { EnableWindow(owner, 0); true } };

    let shared = Box::new(Shared {
        from: picker.from,
        bell: unsafe { CreateEventW(core::ptr::null_mut(), 0, 0, core::ptr::null()) },
        lines: Lock::new((VecDeque::new(), false)),
    });
    let shared_at = &*shared as *const Shared as *mut c_void;
    let thread = unsafe { CreateThread(core::ptr::null(), 0, reader, shared_at, 0, core::ptr::null_mut()) };

    let mut ended = if thread.is_null() || shared.bell.is_null() || !write(picker.to, &request) {
        Some(Ended::Failed)
    } else {
        None
    };
    let mut chosen: Vec<Vec<u16>> = Vec::new();
    let mut agreed = false;
    // Whether the picker is up; the desktop's number of the window it is
    // for, if that is this program's; and when the picker was last told
    // to come forward.
    let mut shown = false;
    // (Only a window of this program's: another's is not this thread's
    // to look after, and its program sees to it itself.)
    let owner_number = if owner.is_null() { None } else { desktop_number(owner) };
    let mut told_front = unsafe { GetTickCount() }.wrapping_sub(1000);
    let mut closing = ended.is_some();
    let mut close_said = false;
    let mut over = thread.is_null();
    while !over {
        // Everything the picker has said so far.
        loop {
            let (one, last) = shared.lines.with(|l| (l.0.pop_front(), l.1));
            let Some(one) = one else {
                over = last;
                break;
            };
            let (word, rest) = match one.iter().position(|&b| b == b' ') {
                Some(space) => (&one[..space], &one[space + 1..]),
                None => (&one[..], &one[one.len()..]),
            };
            let said = match word {
                b"shown" => {
                    shown = true;
                    hear(Heard::Shown)
                }
                b"folder" => hear(Heard::Folder(&windows_spelling(&wide(rest)))),
                b"type" => hear(Heard::Kind(core::str::from_utf8(rest).ok().and_then(|t| t.parse().ok()).unwrap_or(1))),
                b"marked" if rest.is_empty() => hear(Heard::Marked(&[])),
                b"marked" => hear(Heard::Marked(&windows_spelling(&wide(rest)))),
                b"chose" => {
                    chosen.push(windows_spelling(&wide(rest)));
                    Say::Nothing
                }
                b"settle" => match hear(Heard::Chose(&chosen)) {
                    Say::No(why) => {
                        chosen.clear();
                        let mut no = Vec::new();
                        line(&mut no, "no", &why);
                        write(picker.to, &no);
                        Say::Nothing
                    }
                    Say::Close => Say::Close,
                    _ => {
                        agreed = true;
                        write(picker.to, b"yes\n");
                        Say::Nothing
                    }
                },
                b"none" => {
                    chosen.clear();
                    agreed = false;
                    Say::Nothing
                }
                b"error" => {
                    ended = Some(Ended::Failed);
                    Say::Nothing
                }
                _ => Say::Nothing,
            };
            if let Say::Close = said {
                closing = true;
            }
        }
        if over {
            break;
        }
        closing |= close.load(Acquire);
        if closing && !close_said {
            close_said = true;
            // Said, and if it cannot be said the pipe is let go, which
            // the picker takes the same way.
            if !write(picker.to, b"close\n") {
                break;
            }
        }
        // The window the picker is for, brought to the front - by its
        // program, or by a press on its frame: it is disabled and can do
        // nothing there, and on Windows it is the dialog that comes
        // forward. The picker is told, and comes forward.
        if let Some(number) = owner_number
            && shown
            && !close_said
            && in_front(number)
            && unsafe { GetTickCount() }.wrapping_sub(told_front) >= 200
        {
            // Said again if it is still so a fifth of a second on: the
            // window's own thread may take the front a moment after it
            // was given, and after the picker has taken it back.
            told_front = unsafe { GetTickCount() };
            write(picker.to, b"front\n");
        }
        // Looked at again a few times a second: which window is in
        // front is not a message in anybody's queue.
        let woke = unsafe {
            MsgWaitForMultipleObjects(1, &shared.bell, 0, if owner_number.is_none() { INFINITE } else { 50 }, QS_ALLINPUT)
        };
        if woke == 1 {
            let mut msg: Msg = unsafe { core::mem::zeroed() };
            while unsafe { PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    // The program is ending: the dialog goes, and the
                    // loop this one is inside of hears of it too.
                    unsafe { PostQuitMessage(msg.wparam as i32) };
                    closing = true;
                    break;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        } else if woke != 0 && woke != WAIT_TIMEOUT {
            // Neither the bell nor a message nor the time: the wait
            // itself failed, and there is nothing to wait with.
            break;
        }
    }
    unsafe {
        // With its pipe closed the picker ends, if it has not, and the
        // thread reading it with it.
        CloseHandle(picker.to);
        if !thread.is_null() {
            WaitForSingleObject(thread, INFINITE);
            CloseHandle(thread);
        }
        CloseHandle(picker.from);
        CloseHandle(picker.process);
        if !shared.bell.is_null() {
            CloseHandle(shared.bell);
        }
        if disabled {
            EnableWindow(owner, 1);
            SetForegroundWindow(owner);
        }
    }
    match ended {
        Some(failed) => {
            note(alloc::string::String::from("the picker could not be asked"));
            failed
        }
        None if agreed && !chosen.is_empty() => {
            let all: Vec<alloc::string::String> = chosen.iter().map(|c| lossy(c)).collect();
            note(alloc::format!("the picker gave {}", all.join(", ")));
            Ended::Chosen(chosen)
        }
        None => {
            note(alloc::string::String::from("the picker gave nothing"));
            Ended::Nothing
        }
    }
}
