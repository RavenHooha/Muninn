//! Asks for a file every way a Windows program can, and checks what
//! comes back.
//!
//! A folder of known files is made, and then one dialog after another is
//! asked for: `GetOpenFileName` and `GetSaveFileName`, wide and ANSI, and
//! the `IFileOpenDialog` and `IFileSaveDialog` objects - one file, several,
//! a folder, a name to save under, a cancel, a name that is already
//! there, a buffer too small for the answer, a listener that says no the
//! first time, a name in a folder nothing can be written in, and a dialog
//! closed by the program itself. Each answer is
//! printed as a line,
//!
//! ```text
//! pickt 1 open-pick: 1 <D>\alpha.txt off=1 ext=7 kind=1 title=alpha.txt flags=0x1808 err=0x0
//! ```
//!
//! with the test folder written as `<D>` and places in the path counted
//! from its end, so that the line is the same wherever the folder is,
//! and held against `EXPECTED` below.
//!
//! Nobody is at the keyboard. On Muninn the kernel's check plays the
//! keys and the pointer for each dialog in turn (kernel/src/pickcheck.rs,
//! which has the piece step by step, and must agree with the steps
//! here). On Windows - `pickertest windows`, on a desktop that is never
//! shown - tools/pickdrive.py gives Windows' own dialogs a name and an OK
//! by messages, and the lines Windows 11 then printed are the ones
//! expected here, for every dialog but three: a name that is not there
//! and a file to be replaced each bring up a box of Windows' own, which
//! makes a sound, so neither was asked of it; and the folder was chosen
//! there by typing its name, which answers with another folder. The program has a window of its own that every dialog is for,
//! with a timer on it: the timer running while a dialog is up shows that
//! the thread still takes its messages, and what the timer sees shows
//! that the window is disabled for as long as the dialog is there and
//! enabled again after.
//!
//! Exit 7 if every line was the one expected, 46 otherwise. `only N` on
//! the command line asks for step N alone.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/com.rs"]
mod com;
#[path = "../../common/heap.rs"]
mod heap;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use com::{guid, Guid, IID_IUNKNOWN};
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

type Handle = *mut c_void;
type Object = *mut c_void;

#[repr(C)]
struct OpenFileName {
    size: u32,
    owner: Handle,
    instance: Handle,
    filter: *const u16,
    custom_filter: *mut u16,
    custom_filter_room: u32,
    filter_index: u32,
    file: *mut u16,
    file_room: u32,
    file_title: *mut u16,
    file_title_room: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    default_extension: *const u16,
    custom_data: isize,
    hook: *const c_void,
    template_name: *const u16,
    reserved: *mut c_void,
    reserved_too: u32,
    flags_ex: u32,
}

#[repr(C)]
struct WndClassEx {
    size: u32,
    style: u32,
    proc_: extern "win64" fn(Handle, u32, usize, isize) -> isize,
    extra_class: i32,
    extra_window: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u16,
    class_name: *const u16,
    small_icon: Handle,
}

#[repr(C)]
struct FilterSpec {
    name: *const u16,
    spec: *const u16,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(file: Handle, from: *const u8, len: u32, wrote: *mut u32, overlapped: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetCommandLineW() -> *const u16;
    fn GetTempPathW(room: u32, into: *mut u16) -> u32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle,
    ) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetCurrentDirectoryW(room: u32, into: *mut u16) -> u32;
    fn FindFirstFileW(name: *const u16, into: *mut Found) -> Handle;
    fn FindNextFileW(search: Handle, into: *mut Found) -> i32;
    fn FindClose(search: Handle) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassEx) -> u16;
    fn CreateWindowExW(
        extended: u32, class_name: *const u16, window_name: *const u16, style: u32, x: i32, y: i32, width: i32,
        height: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn ShowWindow(window: Handle, how: i32) -> i32;
    fn UpdateWindow(window: Handle) -> i32;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetTimer(window: Handle, id: usize, ms: u32, proc_: *const c_void) -> usize;
    fn IsWindowEnabled(window: Handle) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
}

#[link(name = "comdlg32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
    fn GetSaveFileNameW(ofn: *mut OpenFileName) -> i32;
    fn GetOpenFileNameA(ofn: *mut OpenFileName) -> i32;
    fn CommDlgExtendedError() -> u32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
    fn CoCreateInstance(class: *const Guid, outer: Object, context: u32, iid: *const Guid, out: *mut Object) -> i32;
    fn CoTaskMemFree(at: *mut c_void);
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(name: *const u16, context: Object, iid: *const Guid, out: *mut Object) -> i32;
}

const CLSID_FILE_OPEN_DIALOG: Guid = guid(0xDC1C_5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
const CLSID_FILE_SAVE_DIALOG: Guid = guid(0xC0B4_E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
const IID_IFILEOPENDIALOG: Guid = guid(0xD57C_7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
const IID_IFILESAVEDIALOG: Guid = guid(0x84BC_CD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
const IID_IFILEDIALOGEVENTS: Guid = guid(0x9735_10DB, 0x7D7F, 0x452B, [0x89, 0x75, 0x74, 0xA8, 0x58, 0x28, 0xD3, 0x54]);
const IID_IOLEWINDOW: Guid = com::ole(0x114);
const IID_ISHELLITEM: Guid = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);

const OFN_OVERWRITEPROMPT: u32 = 0x2;
const OFN_NOCHANGEDIR: u32 = 0x8;
const OFN_ALLOWMULTISELECT: u32 = 0x200;
const OFN_PATHMUSTEXIST: u32 = 0x800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const OFN_EXPLORER: u32 = 0x8_0000;

const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_ALLOWMULTISELECT: u32 = 0x200;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const WM_CLOSE: u32 = 0x0010;
const WM_TIMER: u32 = 0x0113;

/// What each step must print after its name.
const EXPECTED: [(&str, &str); 17] = [
    ("open-pick", "1 <D>\\alpha.txt off=1 ext=7 kind=1 title=alpha.txt flags=0x81808 err=0x0"),
    ("open-cancel", "0 err=0x0"),
    ("open-typed", "1 <D>\\gamma.log off=1 ext=7 kind=1 title=gamma.log flags=0x81808 err=0x0"),
    ("open-many", "1 <D>|alpha.txt|beta.txt|| off=1 ext=0 kind=1 flags=0x81a08 err=0x0"),
    ("save-new", "1 <D>\\new.txt off=1 ext=5 kind=1 title=new.txt flags=0x8080a err=0x0"),
    ("save-over", "1 <D>\\alpha.txt off=1 ext=7 kind=1 title=alpha.txt flags=0x8080a err=0x0"),
    ("save-small", "0 err=0x3003 needs-more"),
    ("open-ansi", "1 <D>\\alpha.txt off=1 ext=7 kind=1 title=alpha.txt flags=0x81808 err=0x0"),
    ("open-mouse", "1 <D>\\beta.txt off=1 ext=6 kind=1 title=beta.txt flags=0x81808 err=0x0"),
    ("com-open", "0x0 <D>\\sub\\inner.txt kind=1 folders=2 ok=1 kinds=1"),
    ("com-many", "0x0 2: <D>\\alpha.txt <D>\\beta.txt kind=1"),
    ("com-folder", "0x0 <D>\\sub kind=0 folders=1 ok=1 kinds=0"),
    ("com-save", "0x0 <D>\\page.htm kind=1"),
    ("com-cancel", "0x800704c7 result=0x8000ffff"),
    ("com-refuse", "0x0 <D>\\alpha.txt kind=1 folders=1 ok=2 kinds=1"),
    // In a folder nothing can be written in, where the machine has one
    // (`read_only`): the name typed is refused and the dialog then
    // cancelled. Where it has none the name is taken, in the test's own
    // folder, and that is expected instead (`WRITABLE`).
    ("save-read-only", "0 err=0x0"),
    ("com-close", "0x800704c7 result=0x8000ffff"),
];

/// What `save-read-only` comes to on a machine with no read-only volume.
const WRITABLE: &str = "1 <D>\\x.txt off=1 ext=3 kind=1 title=x.txt flags=0x8080a err=0x0";

/// WIN32_FIND_DATAW.
#[repr(C)]
struct Found {
    attributes: u32,
    times: [u32; 6],
    size: [u32; 2],
    reserved: [u32; 2],
    name: [u16; 260],
    short: [u16; 14],
}

/// A folder in the root that is on the laptop's Windows volume, which
/// Muninn only reads: the kernel marks everything there read-only. None
/// on a machine without one.
fn read_only() -> Option<Vec<u16>> {
    unsafe {
        let mut found: Found = core::mem::zeroed();
        let search = FindFirstFileW(w("C:\\*").as_ptr(), &mut found);
        if search as isize == -1 {
            return None;
        }
        let mut answer = None;
        loop {
            let n = found.name.iter().position(|&c| c == 0).unwrap_or(260);
            if found.attributes & 0x11 == 0x11 && answer.is_none() {
                let mut folder: Vec<u16> = "C:\\".encode_utf16().collect();
                folder.extend_from_slice(&found.name[..n]);
                answer = Some(folder);
            }
            if FindNextFileW(search, &mut found) == 0 {
                break;
            }
        }
        FindClose(search);
        answer
    }
}

fn say(text: &str) {
    let mut wrote = 0u32;
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut wrote, core::ptr::null_mut()) };
}

fn w(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe fn text(at: *const u16) -> Vec<u16> {
    let mut out = Vec::new();
    if !at.is_null() {
        let mut i = 0;
        while unsafe { *at.add(i) } != 0 {
            out.push(unsafe { *at.add(i) });
            i += 1;
        }
    }
    out
}

fn narrow(wide: &[u16]) -> String {
    String::from_utf16_lossy(wide)
}

/// The test folder, without a `\` at its end.
static mut DIR: Vec<u16> = Vec::new();

fn dir() -> &'static [u16] {
    unsafe { &*(&raw const DIR) }
}

fn in_dir(name: &str) -> Vec<u16> {
    let mut path = dir().to_vec();
    if !name.is_empty() {
        path.push(b'\\' as u16);
        path.extend(name.encode_utf16());
    }
    path.push(0);
    path
}

/// A path with the test folder written as `<D>`.
fn shown(path: &[u16]) -> String {
    let d = dir();
    let same = path.len() >= d.len()
        && path[..d.len()].iter().zip(d).all(|(&a, &b)| {
            let low = |c: u16| if (65..=90).contains(&c) { c + 32 } else { c };
            low(a) == low(b)
        });
    if same { format!("<D>{}", narrow(&path[d.len()..])) } else { narrow(path) }
}

fn make_file(name: &str) {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    unsafe {
        let h = CreateFileW(in_dir(name).as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0x80, core::ptr::null_mut());
        if h as isize != -1 {
            let mut wrote = 0;
            WriteFile(h, name.as_ptr(), name.len() as u32, &mut wrote, core::ptr::null_mut());
            CloseHandle(h);
        }
    }
}

// ---- the window the dialogs are for ---------------------------------------

static mut OWNER: Handle = core::ptr::null_mut();
/// How many times the timer found the window disabled, and enabled.
static SEEN_DISABLED: AtomicU32 = AtomicU32::new(0);
static SEEN_ENABLED: AtomicU32 = AtomicU32::new(0);

extern "win64" fn owner_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if message == WM_TIMER {
            if IsWindowEnabled(window) != 0 { &SEEN_ENABLED } else { &SEEN_DISABLED }.fetch_add(1, Relaxed);
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

// ---- a listener -------------------------------------------------------------

/// An IFileDialogEvents that counts what it is told, and can say no to
/// the first choice or close the dialog as soon as it is up.
#[repr(C)]
struct Listener {
    table: *const [*const c_void; 10],
    folders: u32,
    oks: u32,
    kinds: u32,
    refuse_first: bool,
    close_at_once: bool,
}

unsafe extern "system" fn l_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe {
        let iid = iid.read_unaligned();
        if iid == IID_IUNKNOWN || iid == IID_IFILEDIALOGEVENTS {
            out.write(this);
            return 0;
        }
        out.write(core::ptr::null_mut());
        com::E_NOINTERFACE
    }
}

unsafe extern "system" fn l_count(_this: Object) -> u32 {
    1
}

unsafe extern "system" fn l_file_ok(this: Object, _dialog: Object) -> i32 {
    let l = unsafe { &mut *(this as *mut Listener) };
    l.oks += 1;
    if l.refuse_first && l.oks == 1 { com::S_FALSE } else { com::S_OK }
}

unsafe extern "system" fn l_folder_changing(_this: Object, _dialog: Object, _folder: Object) -> i32 {
    com::S_OK
}

unsafe extern "system" fn l_folder_change(this: Object, dialog: Object) -> i32 {
    type GetWindow = unsafe extern "system" fn(Object, *mut Handle) -> i32;
    let l = unsafe { &mut *(this as *mut Listener) };
    l.folders += 1;
    if l.close_at_once && l.folders == 1 {
        // As a program takes down a dialog it did not make: the dialog's
        // window is asked for and told to close.
        unsafe {
            let mut window_of = core::ptr::null_mut();
            if com::query(dialog, &IID_IOLEWINDOW, &mut window_of) >= 0 {
                let mut window = core::ptr::null_mut();
                core::mem::transmute::<*const c_void, GetWindow>(com::slot(window_of, 3))(window_of, &mut window);
                PostMessageW(window, WM_CLOSE, 0, 0);
                com::release(window_of);
            }
        }
    }
    com::S_OK
}

unsafe extern "system" fn l_told(_this: Object, _dialog: Object) -> i32 {
    com::S_OK
}

unsafe extern "system" fn l_kind(this: Object, _dialog: Object) -> i32 {
    unsafe { (*(this as *mut Listener)).kinds += 1 };
    com::S_OK
}

unsafe extern "system" fn l_asked(_this: Object, _dialog: Object, _item: Object, _answer: *mut i32) -> i32 {
    com::E_NOTIMPL
}

struct Table([*const c_void; 10]);
unsafe impl Sync for Table {}

static LISTENER: Table = Table([
    l_query as *const c_void,
    l_count as *const c_void,
    l_count as *const c_void,
    l_file_ok as *const c_void,
    l_folder_changing as *const c_void,
    l_folder_change as *const c_void,
    l_told as *const c_void,
    l_asked as *const c_void,
    l_kind as *const c_void,
    l_asked as *const c_void,
]);

// ---- the old calls -----------------------------------------------------------

/// Two kinds of file, as `lpstrFilter` has them.
fn filter() -> Vec<u16> {
    "Text\0*.txt\0Everything\0*.*\0\0".encode_utf16().collect()
}

struct Old {
    save: bool,
    flags: u32,
    name: &'static str,
    extension: Option<&'static str>,
    room: usize,
    /// The folder to begin in; the test's own when none is given.
    start: Option<Vec<u16>>,
}

/// One `GetOpenFileNameW` or `GetSaveFileNameW`, and what came back as a
/// line.
fn old(ask: Old) -> String {
    let filter = filter();
    let start = match &ask.start {
        Some(folder) => folder.iter().copied().chain([0]).collect(),
        None => in_dir(""),
    };
    let mut file = alloc::vec![0u16; ask.room.max(4)];
    for (to, from) in file.iter_mut().zip(ask.name.encode_utf16()) {
        *to = from;
    }
    let mut title = [0u16; 64];
    let extension = ask.extension.map(w);
    let mut o: OpenFileName = unsafe { core::mem::zeroed() };
    o.size = size_of::<OpenFileName>() as u32;
    o.owner = unsafe { OWNER };
    o.filter = filter.as_ptr();
    o.filter_index = 1;
    o.file = file.as_mut_ptr();
    o.file_room = ask.room as u32;
    o.file_title = title.as_mut_ptr();
    o.file_title_room = title.len() as u32;
    o.initial_dir = start.as_ptr();
    o.flags = ask.flags | OFN_EXPLORER | OFN_NOCHANGEDIR;
    o.default_extension = extension.as_ref().map_or(core::ptr::null(), |e| e.as_ptr());
    let gave = unsafe { if ask.save { GetSaveFileNameW(&mut o) } else { GetOpenFileNameW(&mut o) } };
    let err = unsafe { CommDlgExtendedError() };
    if gave == 0 {
        let more = if err == 0x3003 && file[0] as usize > ask.room { " needs-more" } else { "" };
        return format!("0 err={err:#x}{more}");
    }
    let from_dir = |at: u16| (at as usize).saturating_sub(dir().len());
    if ask.flags & OFN_ALLOWMULTISELECT != 0 {
        // The folder, each name, and the zeros between written as bars.
        let end = (0..file.len() - 1).find(|&i| file[i] == 0 && file[i + 1] == 0).unwrap_or(0) + 2;
        let first = file.iter().position(|&c| c == 0).unwrap_or(0);
        let list: String = narrow(&file[first..end.min(file.len())]).replace('\0', "|");
        return format!(
            "1 {}{} off={} ext={} kind={} flags={:#x} err={err:#x}",
            shown(&file[..first]), list, from_dir(o.file_offset), o.file_extension, o.filter_index, o.flags,
        );
    }
    let path = unsafe { text(file.as_ptr()) };
    format!(
        "1 {} off={} ext={} kind={} title={} flags={:#x} err={err:#x}",
        shown(&path), from_dir(o.file_offset), from_dir(o.file_extension), o.filter_index,
        narrow(&unsafe { text(title.as_ptr()) }), o.flags,
    )
}

/// The same asked in the ANSI code page.
fn old_ansi() -> String {
    let filter: Vec<u8> = b"Text\0*.txt\0Everything\0*.*\0\0".to_vec();
    let start: Vec<u8> = narrow(dir()).bytes().chain([0]).collect();
    let mut file = [0u8; 260];
    let mut title = [0u8; 64];
    let mut o: OpenFileName = unsafe { core::mem::zeroed() };
    o.size = size_of::<OpenFileName>() as u32;
    o.owner = unsafe { OWNER };
    o.filter = filter.as_ptr() as *const u16;
    o.filter_index = 1;
    o.file = file.as_mut_ptr() as *mut u16;
    o.file_room = file.len() as u32;
    o.file_title = title.as_mut_ptr() as *mut u16;
    o.file_title_room = title.len() as u32;
    o.initial_dir = start.as_ptr() as *const u16;
    o.flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR;
    let gave = unsafe { GetOpenFileNameA(&mut o) };
    let err = unsafe { CommDlgExtendedError() };
    if gave == 0 {
        return format!("0 err={err:#x}");
    }
    let wide = |bytes: &[u8]| -> Vec<u16> {
        bytes.iter().take_while(|&&b| b != 0).map(|&b| b as u16).collect()
    };
    let from_dir = |at: u16| (at as usize).saturating_sub(dir().len());
    format!(
        "1 {} off={} ext={} kind={} title={} flags={:#x} err={err:#x}",
        shown(&wide(&file)), from_dir(o.file_offset), from_dir(o.file_extension), o.filter_index,
        narrow(&wide(&title)), o.flags,
    )
}

// ---- the objects ---------------------------------------------------------------

unsafe fn call1(object: Object, index: usize, a: usize) -> i32 {
    type F = unsafe extern "system" fn(Object, usize) -> i32;
    unsafe { core::mem::transmute::<*const c_void, F>(com::slot(object, index))(object, a) }
}

unsafe fn call2(object: Object, index: usize, a: usize, b: usize) -> i32 {
    type F = unsafe extern "system" fn(Object, usize, usize) -> i32;
    unsafe { core::mem::transmute::<*const c_void, F>(com::slot(object, index))(object, a, b) }
}

/// The path of a shell item.
unsafe fn path_of(item: Object) -> Vec<u16> {
    unsafe {
        let mut at: *mut u16 = core::ptr::null_mut();
        if call2(item, 5, SIGDN_FILESYSPATH as usize, &raw mut at as usize) < 0 {
            return Vec::new();
        }
        let path = text(at);
        CoTaskMemFree(at as *mut c_void);
        path
    }
}

struct New {
    save: bool,
    options: u32,
    name: Option<&'static str>,
    extension: Option<&'static str>,
    listener: Option<(bool, bool)>,
    /// Whether what the listener was told is part of the line.
    counted: bool,
}

/// One dialog object, configured, shown, and asked what came of it.
fn new(ask: New) -> String {
    const SHOW: usize = 3;
    const SET_FILE_TYPES: usize = 4;
    const GET_FILE_TYPE_INDEX: usize = 6;
    const ADVISE: usize = 7;
    const UNADVISE: usize = 8;
    const SET_OPTIONS: usize = 9;
    const GET_OPTIONS: usize = 10;
    const SET_FOLDER: usize = 12;
    const SET_FILE_NAME: usize = 15;
    const GET_RESULT: usize = 20;
    const SET_DEFAULT_EXTENSION: usize = 22;
    const GET_RESULTS: usize = 27;
    unsafe {
        let mut d: Object = core::ptr::null_mut();
        let made = if ask.save {
            CoCreateInstance(&CLSID_FILE_SAVE_DIALOG, core::ptr::null_mut(), 1, &IID_IFILESAVEDIALOG, &mut d)
        } else {
            CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, core::ptr::null_mut(), 1, &IID_IFILEOPENDIALOG, &mut d)
        };
        if made < 0 || d.is_null() {
            return format!("no object: {made:#x}");
        }
        let mut folder: Object = core::ptr::null_mut();
        SHCreateItemFromParsingName(in_dir("").as_ptr(), core::ptr::null_mut(), &IID_ISHELLITEM, &mut folder);
        if !folder.is_null() {
            call1(d, SET_FOLDER, folder as usize);
            com::release(folder);
        }
        let folders = ask.options & FOS_PICKFOLDERS != 0;
        let (name_a, spec_a, name_b, spec_b) =
            (w(if ask.save { "Web page" } else { "Text" }), w(if ask.save { "*.htm;*.html" } else { "*.txt" }), w("Everything"), w("*.*"));
        let specs = [FilterSpec { name: name_a.as_ptr(), spec: spec_a.as_ptr() }, FilterSpec { name: name_b.as_ptr(), spec: spec_b.as_ptr() }];
        if !folders {
            call2(d, SET_FILE_TYPES, 2, specs.as_ptr() as usize);
        }
        let mut options = 0u32;
        call1(d, GET_OPTIONS, &raw mut options as usize);
        call1(d, SET_OPTIONS, (options | ask.options) as usize);
        if let Some(name) = ask.name {
            call1(d, SET_FILE_NAME, w(name).as_ptr() as usize);
        }
        if let Some(extension) = ask.extension {
            call1(d, SET_DEFAULT_EXTENSION, w(extension).as_ptr() as usize);
        }
        let mut listener = Listener {
            table: &LISTENER.0,
            folders: 0,
            oks: 0,
            kinds: 0,
            refuse_first: ask.listener.is_some_and(|l| l.0),
            close_at_once: ask.listener.is_some_and(|l| l.1),
        };
        let mut cookie = 0u32;
        if ask.listener.is_some() {
            call2(d, ADVISE, &raw mut listener as usize, &raw mut cookie as usize);
        }
        let shown_as = call1(d, SHOW, OWNER as usize);
        if cookie != 0 {
            call1(d, UNADVISE, cookie as usize);
        }
        let mut kind = 0u32;
        call1(d, GET_FILE_TYPE_INDEX, &raw mut kind as usize);
        let mut line = format!("{shown_as:#x}");
        if shown_as < 0 {
            let mut item: Object = core::ptr::null_mut();
            let r = call1(d, GET_RESULT, &raw mut item as usize);
            line += &format!(" result={r:#x}");
        } else if ask.options & FOS_ALLOWMULTISELECT != 0 {
            let mut list: Object = core::ptr::null_mut();
            call1(d, GET_RESULTS, &raw mut list as usize);
            let mut n = 0u32;
            if !list.is_null() {
                call1(list, 7, &raw mut n as usize);
            }
            line += &format!(" {n}:");
            for i in 0..n {
                let mut item: Object = core::ptr::null_mut();
                call2(list, 8, i as usize, &raw mut item as usize);
                if !item.is_null() {
                    line += &format!(" {}", shown(&path_of(item)));
                    com::release(item);
                }
            }
            if !list.is_null() {
                com::release(list);
            }
            line += &format!(" kind={kind}");
        } else {
            let mut item: Object = core::ptr::null_mut();
            call1(d, GET_RESULT, &raw mut item as usize);
            if !item.is_null() {
                line += &format!(" {}", shown(&path_of(item)));
                com::release(item);
            }
            line += &format!(" kind={kind}");
        }
        if ask.counted && shown_as >= 0 {
            line += &format!(" folders={} ok={} kinds={}", listener.folders, listener.oks, listener.kinds);
        }
        com::release(d);
        line
    }
}

fn step(n: usize) -> String {
    let must = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    let open = |flags: u32| old(Old { save: false, flags, name: "", extension: None, room: 260, start: None });
    let save = |name: &'static str, room: usize, start: Option<Vec<u16>>| {
        old(Old { save: true, flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST, name, extension: Some("txt"), room, start })
    };
    let object = |save, options, name, extension, listener: Option<(bool, bool)>| {
        new(New { save, options, name, extension, listener, counted: listener.is_some_and(|l| !l.1) })
    };
    match n {
        1 => open(must),
        2 => open(must),
        3 => open(must),
        4 => open(must | OFN_ALLOWMULTISELECT),
        5 => save("new", 260, None),
        6 => save("alpha.txt", 260, None),
        7 => save("", 8, None),
        8 => old_ansi(),
        9 => open(must),
        10 => object(false, 0, None, None, Some((false, false))),
        11 => object(false, FOS_ALLOWMULTISELECT, None, None, None),
        12 => object(false, FOS_PICKFOLDERS, None, None, Some((false, false))),
        13 => object(true, 0, Some("page"), Some("htm"), None),
        14 => object(true, 0, Some("page"), Some("htm"), None),
        15 => object(false, 0, None, None, Some((true, false))),
        16 => save("", 260, read_only()),
        _ => object(false, 0, None, None, Some((false, true))),
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile(value as u8) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    for i in 0..n {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize) <= from as usize {
        return unsafe { memcpy(to, from, n) };
    }
    for i in (0..n).rev() {
        unsafe { (to as *mut u8).add(i).write_volatile((from as *const u8).add(i).read_volatile()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

/// The handler named by the unwinding tables of Rust's own `alloc`, which
/// is built to unwind. This program stops at a panic, so nothing here
/// ever unwinds and it is never called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __CxxFrameHandler3() -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        // The folder: three files and a folder with one in it.
        let mut temp = [0u16; 260];
        let n = GetTempPathW(temp.len() as u32, temp.as_mut_ptr()) as usize;
        let mut d = temp[..n].to_vec();
        d.extend("PICKT".encode_utf16());
        *(&raw mut DIR) = d;
        CreateDirectoryW(in_dir("").as_ptr(), core::ptr::null_mut());
        CreateDirectoryW(in_dir("sub").as_ptr(), core::ptr::null_mut());
        for name in ["alpha.txt", "beta.txt", "gamma.log", "sub\\inner.txt"] {
            make_file(name);
        }
        for name in ["new.txt", "page.htm", "x.txt"] {
            DeleteFileW(in_dir(name).as_ptr());
        }

        let class_name = w("PickerTestOwner");
        let instance = GetModuleHandleW(core::ptr::null());
        let class = WndClassEx {
            size: size_of::<WndClassEx>() as u32,
            style: 0,
            proc_: owner_proc,
            extra_class: 0,
            extra_window: 0,
            instance,
            icon: core::ptr::null_mut(),
            cursor: core::ptr::null_mut(),
            background: 6 as Handle,
            menu_name: core::ptr::null(),
            class_name: class_name.as_ptr(),
            small_icon: core::ptr::null_mut(),
        };
        RegisterClassExW(&class);
        OWNER = CreateWindowExW(
            0, class_name.as_ptr(), class_name.as_ptr(), 0x00CF_0000, 40, 40, 300, 120, core::ptr::null_mut(),
            core::ptr::null_mut(), instance, core::ptr::null_mut(),
        );
        ShowWindow(OWNER, 5);
        UpdateWindow(OWNER);
        SetTimer(OWNER, 1, 20, core::ptr::null());
        CoInitializeEx(core::ptr::null_mut(), 2);

        // `only N` for one step.
        let line = text(GetCommandLineW());
        let words: Vec<String> = narrow(&line).split(' ').map(String::from).collect();
        let only: Option<usize> =
            words.iter().position(|w| w == "only").and_then(|at| words.get(at + 1)).and_then(|n| n.parse().ok());
        // On Windows, where its own dialogs come up and are worked by
        // messages: the lines as they come, nothing held against them,
        // and no dialog asked for in a folder of Windows' own.
        let windows = words.iter().any(|w| w == "windows");
        let mut before = [0u16; 260];
        let before_n = GetCurrentDirectoryW(260, before.as_mut_ptr()) as usize;

        let mut wrong = 0;
        for (i, (name, expected)) in EXPECTED.iter().enumerate() {
            let n = i + 1;
            if only.is_some_and(|o| o != n) || (windows && *name == "save-read-only") {
                continue;
            }
            let (was_disabled, was_enabled) = (SEEN_DISABLED.load(Relaxed), SEEN_ENABLED.load(Relaxed));
            let got = step(n);
            let expected = if *name == "save-read-only" && read_only().is_none() { &WRITABLE } else { expected };
            let ok = got == *expected;
            say(&format!("pickt {n} {name}: {got}\n"));
            if windows {
                continue;
            }
            if !ok {
                say(&format!("pickt {n} {name}: WRONG, expected {expected}\n"));
                wrong += 1;
            }
            // The window the dialog was for: disabled while it was up,
            // with its timer still running, and enabled again now.
            let disabled = SEEN_DISABLED.load(Relaxed) - was_disabled;
            // (The last dialog is closed as soon as it is up, which may
            // be sooner than the timer comes round.)
            if (disabled == 0 && n != EXPECTED.len()) || IsWindowEnabled(OWNER) == 0 {
                say(&format!(
                    "pickt {n} {name}: WRONG, the window it was for was seen disabled {disabled} times by its timer and is {} now\n",
                    if IsWindowEnabled(OWNER) != 0 { "enabled" } else { "disabled" }
                ));
                wrong += 1;
            }
            let _ = was_enabled;
        }
        // No dialog was asked to leave the program in another folder.
        let mut after = [0u16; 260];
        let after_n = GetCurrentDirectoryW(260, after.as_mut_ptr()) as usize;
        if before[..before_n] != after[..after_n] {
            say("pickt: WRONG, the current folder changed\n");
            wrong += 1;
        }

        DestroyWindow(OWNER);
        for name in ["alpha.txt", "beta.txt", "gamma.log", "sub\\inner.txt", "new.txt", "page.htm", "x.txt"] {
            DeleteFileW(in_dir(name).as_ptr());
        }
        RemoveDirectoryW(in_dir("sub").as_ptr());
        RemoveDirectoryW(in_dir("").as_ptr());
        if wrong == 0 {
            say("pickt: every dialog answered as expected\n");
            ExitProcess(7);
        }
        say(&format!("pickt: {wrong} answers were not the ones expected\n"));
        ExitProcess(46)
    }
}
