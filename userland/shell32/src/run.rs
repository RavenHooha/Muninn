//! `ShellExecute`: open this, whatever it is.
//!
//! On Windows the shell looks up what the name is. A program is started;
//! a document, a folder or a web address is given to the program the
//! user has chosen for its kind. Here a program is started too, and
//! nobody has chosen anything for the rest, so those get the documented
//! answer for that: ERROR_NO_ASSOCIATION, SE_ERR_NOASSOC. No call puts
//! up a message of its own, whether or not SEE_MASK_FLAG_NO_UI asks for
//! quiet: the program has the error and knows better what to say.
//!
//! The verbs a program has are "open", which is also what no verb means,
//! and "runas". That one asks for an administrator, and everything here
//! already runs with every right there is.

use crate::Handle;
use crate::places::{self, wide, with_zero};
use alloc::vec::Vec;
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    fn GetLastError() -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, last: *mut *mut u16) -> u32;
    fn GetSystemDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn ExpandEnvironmentStringsW(from: *const u16, into: *mut u16, room: u32) -> u32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn CreateProcessW(application: *const u16, line: *mut u16, process: *mut c_void, thread: *mut c_void,
                      inherit: i32, flags: u32, environment: *mut c_void, directory: *const u16,
                      startup: *const StartupInfo, info: *mut ProcessInformation) -> i32;
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_BAD_FORMAT: u32 = 11;
const ERROR_INVALID_DRIVE: u32 = 15;
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BAD_EXE_FORMAT: u32 = 193;
const ERROR_NO_ASSOCIATION: u32 = 1155;

/// SHELLEXECUTEINFOW. `hIcon` and `hMonitor` share a field.
#[repr(C)]
pub struct Execute {
    size: u32,
    mask: u32,
    window: Handle,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: usize,
    id_list: *mut c_void,
    class: *const u16,
    class_key: Handle,
    hot_key: u32,
    icon: Handle,
    process: Handle,
}

const _: () = assert!(size_of::<Execute>() == 112);

const SEE_MASK_CLASSNAME: u32 = 0x1;
const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
const SEE_MASK_DOENVSUBST: u32 = 0x200;
const SEE_MASK_NO_CONSOLE: u32 = 0x8000;

#[repr(C)]
struct StartupInfo {
    size: u32,
    reserved: usize,
    desktop: usize,
    title: usize,
    shape: [u32; 7],
    flags: u32,
    show: u16,
    reserved2: u16,
    reserved3: usize,
    standard: [Handle; 3],
}

const _: () = assert!(size_of::<StartupInfo>() == 104);

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

fn is(text: &[u16], ascii: &str) -> bool {
    text.len() == ascii.len()
        && text.iter().zip(ascii.bytes()).all(|(&c, b)| c < 0x80 && (c as u8).eq_ignore_ascii_case(&b))
}

/// A string of the caller's, with its variables put in if it asked.
unsafe fn text(at: *const u16, expand: bool) -> Vec<u16> {
    let given = unsafe { wide(at) };
    if !expand || !given.contains(&(b'%' as u16)) {
        return given.to_vec();
    }
    let from = with_zero(given);
    let need = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), core::ptr::null_mut(), 0) };
    let mut into = alloc::vec![0u16; need as usize + 1];
    let got = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), into.as_mut_ptr(), into.len() as u32) } as usize;
    if got == 0 || got > into.len() {
        return given.to_vec();
    }
    into.truncate(got - 1);
    into
}

/// The answer of a call that writes a path and says how long it is.
fn filled(call: impl Fn(*mut u16, u32) -> u32) -> Vec<u16> {
    let mut into = alloc::vec![0u16; 260];
    for _ in 0..3 {
        let n = call(into.as_mut_ptr(), into.len() as u32) as usize;
        if n < into.len() {
            into.truncate(n);
            return into;
        }
        into.resize(n + 1, 0);
    }
    Vec::new()
}

/// What a name is, when it is there.
#[derive(Clone, Copy)]
enum Kind {
    Folder,
    File,
}

fn kind_of(path: &[u16]) -> Option<Kind> {
    let a = unsafe { GetFileAttributesW(with_zero(path).as_ptr()) };
    match a {
        u32::MAX => None,
        a if a & places::DIRECTORY != 0 => Some(Kind::Folder),
        _ => Some(Kind::File),
    }
}

/// What follows the last dot of the last part of a path.
fn extension(path: &[u16]) -> &[u16] {
    let last = path.rsplit(|&c| c == b'\\' as u16 || c == b'/' as u16).next().unwrap_or(path);
    match last.iter().rposition(|&c| c == b'.' as u16) {
        Some(dot) => &last[dot + 1..],
        None => &[],
    }
}

/// The name itself, or with `.exe` after it.
fn there(path: Vec<u16>) -> Option<(Vec<u16>, Kind)> {
    if let Some(kind) = kind_of(&path) {
        return Some((path, kind));
    }
    if !extension(&path).is_empty() {
        return None;
    }
    let mut program = path;
    program.extend(".exe".encode_utf16());
    kind_of(&program).map(|kind| (program, kind))
}

fn joined(folder: &[u16], name: &[u16]) -> Vec<u16> {
    let mut path = folder.to_vec();
    if path.last().is_some_and(|&c| c != b'\\' as u16 && c != b'/' as u16) {
        path.push(b'\\' as u16);
    }
    path.extend_from_slice(name);
    path
}

fn full(path: &[u16]) -> Vec<u16> {
    let from = with_zero(path);
    filled(|into, room| unsafe { GetFullPathNameW(from.as_ptr(), room, into, core::ptr::null_mut()) })
}

/// `scheme:` in front, and not a drive's single letter.
fn is_address(name: &[u16]) -> bool {
    match name.iter().position(|&c| c == b':' as u16) {
        Some(n) if n >= 2 => name[..n].iter().all(|&c| {
            c < 0x80 && ((c as u8).is_ascii_alphanumeric() || matches!(c as u8, b'+' | b'-' | b'.'))
        }),
        _ => false,
    }
}

/// The file a name means. One with a folder in it is taken from the
/// directory given, or from the current one; a bare one is looked for in
/// those, in the system's own directories and along PATH.
fn find(name: &[u16], directory: &[u16]) -> Result<(Vec<u16>, Kind), u32> {
    let has_drive = name.len() >= 2 && name[1] == b':' as u16;
    if has_drive && !places::has_drive(name[0]) {
        return Err(ERROR_INVALID_DRIVE);
    }
    let has_folder = has_drive || name.iter().any(|&c| c == b'\\' as u16 || c == b'/' as u16);
    let rooted = has_drive || matches!(name.first(), Some(&c) if c == b'\\' as u16 || c == b'/' as u16);
    let near = if directory.is_empty() || rooted { full(name) } else { full(&joined(directory, name)) };
    if let Some(found) = there(near) {
        return Ok(found);
    }
    if has_folder {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let path = {
        let variable = with_zero(&"PATH".encode_utf16().collect::<Vec<u16>>());
        filled(|into, room| unsafe { GetEnvironmentVariableW(variable.as_ptr(), into, room) })
    };
    let own = [
        full(&[b'.' as u16]),
        filled(|into, room| unsafe { GetSystemDirectoryW(into, room) }),
        filled(|into, room| unsafe { GetWindowsDirectoryW(into, room) }),
    ];
    own.iter().map(|d| &d[..])
        .chain(path.split(|&c| c == b';' as u16))
        .filter(|d| !d.is_empty())
        .find_map(|d| there(joined(d, name)))
        .ok_or(ERROR_FILE_NOT_FOUND)
}

/// Starts what `what` names. The process's handle, or why not.
unsafe fn start(what: &Execute) -> Result<Handle, u32> {
    let expand = what.mask & SEE_MASK_DOENVSUBST != 0;
    let (verb, mut name, parameters, directory) = unsafe {
        (wide(what.verb), text(what.file, expand), wide(what.parameters), text(what.directory, expand))
    };
    if name.len() >= 2 && name[0] == b'"' as u16 && name[name.len() - 1] == b'"' as u16 {
        name.remove(0);
        name.pop();
    }
    // A class of the caller's choosing would come out of the registry,
    // where there are none; nothing named is the folder itself.
    if what.mask & SEE_MASK_CLASSNAME != 0 || name.is_empty() || is_address(&name) {
        return Err(ERROR_NO_ASSOCIATION);
    }
    let (path, kind) = find(&name, &directory)?;
    let program = matches!(kind, Kind::File) && is(extension(&path), "exe");
    if !program || !(verb.is_empty() || is(verb, "open") || is(verb, "runas")) {
        return Err(ERROR_NO_ASSOCIATION);
    }

    let mut line = Vec::with_capacity(path.len() + parameters.len() + 4);
    line.push(b'"' as u16);
    line.extend_from_slice(&path);
    line.push(b'"' as u16);
    if !parameters.is_empty() {
        line.push(b' ' as u16);
        line.extend_from_slice(parameters);
    }
    line.push(0);

    const STARTF_USESHOWWINDOW: u32 = 1;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let startup = StartupInfo {
        size: size_of::<StartupInfo>() as u32,
        reserved: 0,
        desktop: 0,
        title: 0,
        shape: [0; 7],
        flags: STARTF_USESHOWWINDOW,
        show: what.show as u16,
        reserved2: 0,
        reserved3: 0,
        standard: [core::ptr::null_mut(); 3],
    };
    let mut info = ProcessInformation {
        process: core::ptr::null_mut(),
        thread: core::ptr::null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    let flags = if what.mask & SEE_MASK_NO_CONSOLE != 0 { 0 } else { CREATE_NEW_CONSOLE };
    let (path, directory) = (with_zero(&path), with_zero(&directory));
    let started = unsafe {
        CreateProcessW(path.as_ptr(), line.as_mut_ptr(), core::ptr::null_mut(), core::ptr::null_mut(), 0, flags,
                       core::ptr::null_mut(),
                       if directory.len() > 1 { directory.as_ptr() } else { core::ptr::null() },
                       &startup, &mut info)
    };
    if started == 0 {
        let why = unsafe { GetLastError() };
        return Err(if why == 0 { ERROR_ACCESS_DENIED } else { why });
    }
    unsafe { CloseHandle(info.thread) };
    Ok(info.process)
}

/// The old way of saying why, from when the return was a module's
/// handle and anything up to 32 was a refusal.
fn old_code(why: u32) -> usize {
    match why {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_NOT_ENOUGH_MEMORY => why as usize,
        ERROR_BAD_FORMAT | ERROR_BAD_EXE_FORMAT => ERROR_BAD_FORMAT as usize,
        ERROR_SHARING_VIOLATION => 26,
        ERROR_NO_ASSOCIATION => 31,
        _ => ERROR_ACCESS_DENIED as usize,
    }
}

/// Anything above 32 is success; this is what Windows has said since it
/// stopped being a handle.
const STARTED: usize = 42;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ShellExecuteExW(what: *mut Execute) -> i32 {
    if what.is_null() {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    unsafe {
        if (what as *const u32).read_unaligned() as usize != size_of::<Execute>() {
            (&raw mut (*what).instance).write_unaligned(old_code(ERROR_ACCESS_DENIED));
            SetLastError(ERROR_ACCESS_DENIED);
            return 0;
        }
        let given = what.read_unaligned();
        let (instance, process, answer) = match start(&given) {
            Ok(process) if given.mask & SEE_MASK_NOCLOSEPROCESS != 0 => (STARTED, process, 0),
            Ok(process) => {
                CloseHandle(process);
                (STARTED, core::ptr::null_mut(), 0)
            }
            Err(why) => (old_code(why), core::ptr::null_mut(), why),
        };
        (&raw mut (*what).instance).write_unaligned(instance);
        (&raw mut (*what).process).write_unaligned(process);
        if answer != 0 {
            SetLastError(answer);
            return 0;
        }
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ShellExecuteW(
    window: Handle, verb: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show: i32,
) -> Handle {
    let mut what = Execute {
        size: size_of::<Execute>() as u32,
        mask: 0,
        window,
        verb,
        file,
        parameters,
        directory,
        show,
        instance: 0,
        id_list: core::ptr::null_mut(),
        class: core::ptr::null(),
        class_key: core::ptr::null_mut(),
        hot_key: 0,
        icon: core::ptr::null_mut(),
        process: core::ptr::null_mut(),
    };
    unsafe { ShellExecuteExW(&mut what) };
    what.instance as Handle
}

/// An ANSI string as a wide one, or null for null.
unsafe fn widened(at: *const u8) -> Option<Vec<u16>> {
    if at.is_null() {
        return None;
    }
    let n = unsafe { MultiByteToWideChar(0, 0, at, -1, core::ptr::null_mut(), 0) };
    let mut into = alloc::vec![0u16; n.max(0) as usize + 1];
    unsafe { MultiByteToWideChar(0, 0, at, -1, into.as_mut_ptr(), n) };
    Some(into)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ShellExecuteA(
    window: Handle, verb: *const u8, file: *const u8, parameters: *const u8, directory: *const u8, show: i32,
) -> Handle {
    let [verb, file, parameters, directory] = [verb, file, parameters, directory].map(|t| unsafe { widened(t) });
    let at = |t: &Option<Vec<u16>>| t.as_ref().map_or(core::ptr::null(), |t| t.as_ptr());
    unsafe { ShellExecuteW(window, at(&verb), at(&file), at(&parameters), at(&directory), show) }
}
