//! Moves, copies, renames and deletes through the shell, both ways a
//! Windows program asks - the `IFileOperation` object and
//! `SHFileOperation` - and says what came of each.
//!
//! Every step starts from the same small tree in a folder of its own
//! under the temporary folder,
//!
//! ```text
//! a.txt (3 bytes)   b.txt (4)   sub\c.txt (2)   dst\   dst2\b.txt (3, "old")
//! ```
//!
//! does one thing to it, and prints the answers and the tree afterwards
//! on one line:
//!
//! ```text
//! fileopt 1 move: perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | b.txt:4 dst/ dst/a2.txt:3 ...
//! ```
//!
//! - what `PerformOperations` answered, what the listener given with the
//! operation was last told and how many times, whether it was told the
//! whole had finished (it is not: 0x7777 is what the program put there),
//! and `GetAnyOperationsAborted` - which is held against what is
//! expected of the step. The steps that ask nobody anything
//! (FOF_NO_UI) are the same program run on Windows 11, whose lines are
//! the ones expected here: `fileoptest windows` runs only those, so that
//! no window is ever put up there and nothing goes to its recycle bin.
//! The rest are what Muninn does where Windows would ask a person -
//! nothing, said as cancelled - and what the kernel says of the laptop's
//! Windows volume, which is only read.
//!
//! Exit 7 if every line was the one expected, 46 otherwise.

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

type Handle = *mut c_void;
type Object = *mut c_void;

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

/// SHFILEOPSTRUCTW.
#[repr(C)]
struct FileOp {
    window: Handle,
    function: u32,
    from: *const u16,
    to: *const u16,
    flags: u16,
    aborted: i32,
    mappings: *mut c_void,
    progress_title: *const u16,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(file: Handle, from: *const u8, len: u32, wrote: *mut u32, overlapped: *mut c_void) -> i32;
    fn ReadFile(file: Handle, into: *mut u8, room: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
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
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn FindFirstFileW(name: *const u16, into: *mut Found) -> Handle;
    fn FindNextFileW(search: Handle, into: *mut Found) -> i32;
    fn FindClose(search: Handle) -> i32;
    fn GetLastError() -> u32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
    fn CoCreateInstance(class: *const Guid, outer: Object, context: u32, iid: *const Guid, out: *mut Object) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(name: *const u16, context: Object, iid: *const Guid, out: *mut Object) -> i32;
    fn SHFileOperationW(operation: *mut FileOp) -> i32;
}

const CLSID_FILE_OPERATION: Guid = guid(0x3AD0_5575, 0x8857, 0x4850, [0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09]);
const IID_IFILEOPERATION: Guid = guid(0x947A_AB5F, 0x0A5C, 0x4C13, [0xB4, 0xD6, 0x4B, 0xF7, 0x83, 0x6F, 0xC9, 0xF8]);
const IID_IFILEOPERATIONPROGRESSSINK: Guid = guid(0x04B0_F1A7, 0x9490, 0x44BC, [0x96, 0xE1, 0x42, 0x96, 0xA3, 0x12, 0x52, 0xE2]);
const IID_ISHELLITEM: Guid = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);

const FOF_MULTIDESTFILES: u32 = 0x1;
const FOF_RENAMEONCOLLISION: u32 = 0x8;
const FOF_ALLOWUNDO: u32 = 0x40;
/// Silent, no questions, no error windows, folders made unasked.
const FOF_NO_UI: u32 = 0x614;
/// The same, but for the question before a thing is replaced or deleted.
const ASKING: u32 = 0x604;
const FOFX_EARLYFAILURE: u32 = 0x10_0000;

const FO_MOVE: u32 = 1;
const FO_COPY: u32 = 2;
const FO_DELETE: u32 = 3;
const FO_RENAME: u32 = 4;

fn say(text: &str) {
    let mut wrote = 0u32;
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut wrote, core::ptr::null_mut()) };
}

fn narrow(wide: &[u16]) -> String {
    String::from_utf16_lossy(wide)
}

/// The test folder, without a `\` at its end.
static mut DIR: Vec<u16> = Vec::new();

/// A path in the test folder, with its end.
fn at(name: &str) -> Vec<u16> {
    let mut path = unsafe { (*(&raw const DIR)).clone() };
    if !name.is_empty() {
        path.push(b'\\' as u16);
        path.extend(name.encode_utf16());
    }
    path.push(0);
    path
}

/// Several paths in the test folder as one list: a zero after each, and
/// one more.
fn list(names: &[&str]) -> Vec<u16> {
    let mut all = Vec::new();
    for name in names {
        all.extend(at(name));
    }
    all.push(0);
    all
}

fn write(name: &str, text: &str) {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    unsafe {
        let h = CreateFileW(at(name).as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0x80, core::ptr::null_mut());
        if h as isize != -1 {
            let mut wrote = 0;
            WriteFile(h, text.as_ptr(), text.len() as u32, &mut wrote, core::ptr::null_mut());
            CloseHandle(h);
        }
    }
}

/// What a file says, for telling which of two with one name it is.
fn read(name: &str) -> String {
    const GENERIC_READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    unsafe {
        let h = CreateFileW(at(name).as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0x80, core::ptr::null_mut());
        if h as isize == -1 {
            return String::from("-");
        }
        let mut bytes = [0u8; 16];
        let mut n = 0;
        ReadFile(h, bytes.as_mut_ptr(), 16, &mut n, core::ptr::null_mut());
        CloseHandle(h);
        String::from_utf8_lossy(&bytes[..n as usize]).into_owned()
    }
}

/// Everything under a folder of the tree, in order: `name:size` for a
/// file, `name/` for a folder.
fn tree(under: &str, out: &mut Vec<String>) {
    let pattern = at(&if under.is_empty() { String::from("*") } else { format!("{under}\\*") });
    let mut found: Found = unsafe { core::mem::zeroed() };
    let search = unsafe { FindFirstFileW(pattern.as_ptr(), &mut found) };
    if search as isize == -1 {
        return;
    }
    let mut here: Vec<(String, bool, u32)> = Vec::new();
    loop {
        let n = found.name.iter().position(|&c| c == 0).unwrap_or(260);
        let name = narrow(&found.name[..n]);
        if name != "." && name != ".." {
            here.push((name, found.attributes & 0x10 != 0, found.size[1]));
        }
        if unsafe { FindNextFileW(search, &mut found) } == 0 {
            break;
        }
    }
    unsafe { FindClose(search) };
    here.sort();
    for (name, folder, size) in here {
        let path = if under.is_empty() { name.clone() } else { format!("{under}\\{name}") };
        if folder {
            out.push(format!("{}/", path.replace('\\', "/")));
            tree(&path, out);
        } else {
            out.push(format!("{}:{size}", path.replace('\\', "/")));
        }
    }
}

fn tree_line() -> String {
    let mut all = Vec::new();
    tree("", &mut all);
    all.join(" ")
}

/// Takes everything in the test folder away.
fn clear(under: &str) {
    let mut all = Vec::new();
    tree(under, &mut all);
    for entry in all.iter().rev() {
        let path = entry.replace('/', "\\");
        unsafe {
            match path.strip_suffix('\\') {
                Some(folder) => RemoveDirectoryW(at(folder).as_ptr()),
                None => DeleteFileW(at(path.rsplit_once(':').map_or(&path[..], |p| p.0)).as_ptr()),
            };
        }
    }
}

/// The tree every step begins from.
fn fresh() {
    clear("");
    unsafe {
        CreateDirectoryW(at("").as_ptr(), core::ptr::null_mut());
        for folder in ["sub", "dst", "dst2"] {
            CreateDirectoryW(at(folder).as_ptr(), core::ptr::null_mut());
        }
    }
    write("a.txt", "aaa");
    write("b.txt", "bbbb");
    write("sub\\c.txt", "cc");
    write("dst2\\b.txt", "old");
}

// ---- a listener -------------------------------------------------------------

/// An IFileOperationProgressSink that keeps the last thing it was told
/// of each kind.
#[repr(C)]
struct Sink {
    table: *const [*const c_void; 19],
    /// What the move, copy, rename, delete or new item came to.
    told: i32,
    /// What all of it came to.
    finished: i32,
    posts: u32,
}

unsafe extern "system" fn s_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    unsafe {
        let iid = iid.read_unaligned();
        if iid == IID_IUNKNOWN || iid == IID_IFILEOPERATIONPROGRESSSINK {
            out.write(this);
            return 0;
        }
        out.write(core::ptr::null_mut());
        com::E_NOINTERFACE
    }
}

unsafe extern "system" fn s_count(_this: Object) -> u32 {
    1
}

unsafe extern "system" fn s_ok() -> i32 {
    0
}

unsafe extern "system" fn s_finish(this: Object, result: i32) -> i32 {
    unsafe { (*(this as *mut Sink)).finished = result };
    0
}

unsafe extern "system" fn s_post_named(this: Object, _flags: u32, _item: Object, _name: *const u16, result: i32, _now: Object) -> i32 {
    unsafe {
        (*(this as *mut Sink)).told = result;
        (*(this as *mut Sink)).posts += 1;
    }
    0
}

unsafe extern "system" fn s_post_moved(
    this: Object, _flags: u32, _item: Object, _folder: Object, _name: *const u16, result: i32, _now: Object,
) -> i32 {
    unsafe {
        (*(this as *mut Sink)).told = result;
        (*(this as *mut Sink)).posts += 1;
    }
    0
}

unsafe extern "system" fn s_post_deleted(this: Object, _flags: u32, _item: Object, result: i32, _now: Object) -> i32 {
    unsafe {
        (*(this as *mut Sink)).told = result;
        (*(this as *mut Sink)).posts += 1;
    }
    0
}

unsafe extern "system" fn s_post_new(
    this: Object, _flags: u32, _folder: Object, _name: *const u16, _template: *const u16, _attributes: u32, result: i32,
    _now: Object,
) -> i32 {
    unsafe {
        (*(this as *mut Sink)).told = result;
        (*(this as *mut Sink)).posts += 1;
    }
    0
}

struct Table([*const c_void; 19]);
unsafe impl Sync for Table {}

static SINK: Table = Table([
    s_query as *const c_void,
    s_count as *const c_void,
    s_count as *const c_void,
    // StartOperations, FinishOperations
    s_ok as *const c_void,
    s_finish as *const c_void,
    // Rename, move, copy, delete, new: before and after each.
    s_ok as *const c_void,
    s_post_named as *const c_void,
    s_ok as *const c_void,
    s_post_moved as *const c_void,
    s_ok as *const c_void,
    s_post_moved as *const c_void,
    s_ok as *const c_void,
    s_post_deleted as *const c_void,
    s_ok as *const c_void,
    s_post_new as *const c_void,
    // UpdateProgress and the three timers.
    s_ok as *const c_void,
    s_ok as *const c_void,
    s_ok as *const c_void,
    s_ok as *const c_void,
]);

// ---- the object ----------------------------------------------------------------

unsafe fn item(name: &str) -> Object {
    let mut out = core::ptr::null_mut();
    unsafe { SHCreateItemFromParsingName(at(name).as_ptr(), core::ptr::null_mut(), &IID_ISHELLITEM, &mut out) };
    out
}

unsafe fn call0(object: Object, index: usize) -> i32 {
    type F = unsafe extern "system" fn(Object) -> i32;
    unsafe { core::mem::transmute::<*const c_void, F>(com::slot(object, index))(object) }
}

unsafe fn call1(object: Object, index: usize, a: usize) -> i32 {
    type F = unsafe extern "system" fn(Object, usize) -> i32;
    unsafe { core::mem::transmute::<*const c_void, F>(com::slot(object, index))(object, a) }
}

/// What is asked of the object in one step: each a thing to do, the
/// item it is done to, the folder it goes to and the name it is to have.
#[derive(Clone, Copy)]
enum Ask {
    Rename(&'static str, &'static str),
    Move(&'static str, &'static str, Option<&'static str>),
    Copy(&'static str, &'static str, Option<&'static str>),
    Delete(&'static str),
    New(&'static str, &'static str, bool),
}

fn z(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

/// One operation object: its flags, what is asked of it, performed.
fn object(flags: u32, asks: &[Ask]) -> String {
    const SET_FLAGS: usize = 5;
    const RENAME_ITEM: usize = 12;
    const MOVE_ITEM: usize = 14;
    const COPY_ITEM: usize = 16;
    const DELETE_ITEM: usize = 18;
    const NEW_ITEM: usize = 20;
    const PERFORM: usize = 21;
    const ABORTED: usize = 22;
    type Renames = unsafe extern "system" fn(Object, Object, *const u16, Object) -> i32;
    type Moves = unsafe extern "system" fn(Object, Object, Object, *const u16, Object) -> i32;
    type Deletes = unsafe extern "system" fn(Object, Object, Object) -> i32;
    type News = unsafe extern "system" fn(Object, Object, u32, *const u16, *const u16, Object) -> i32;
    unsafe {
        let mut o: Object = core::ptr::null_mut();
        let made = CoCreateInstance(&CLSID_FILE_OPERATION, core::ptr::null_mut(), 1, &IID_IFILEOPERATION, &mut o);
        if made < 0 || o.is_null() {
            return format!("no object: {made:#x}");
        }
        call1(o, SET_FLAGS, flags as usize);
        let mut sink = Sink { table: &SINK.0, told: 0x7777, finished: 0x7777, posts: 0 };
        let sink_at = &raw mut sink as Object;
        let mut queued = String::new();
        for ask in asks {
            let r = match *ask {
                Ask::Rename(from, name) => {
                    let it = item(from);
                    let r = core::mem::transmute::<*const c_void, Renames>(com::slot(o, RENAME_ITEM))(o, it, z(name).as_ptr(), sink_at);
                    if !it.is_null() { com::release(it); }
                    r
                }
                Ask::Move(from, to, name) | Ask::Copy(from, to, name) => {
                    let (it, folder) = (item(from), item(to));
                    let name = name.map(z);
                    let index = if matches!(ask, Ask::Move(..)) { MOVE_ITEM } else { COPY_ITEM };
                    let r = core::mem::transmute::<*const c_void, Moves>(com::slot(o, index))(
                        o, it, folder, name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()), sink_at,
                    );
                    if !it.is_null() { com::release(it); }
                    if !folder.is_null() { com::release(folder); }
                    r
                }
                Ask::Delete(from) => {
                    let it = item(from);
                    let r = core::mem::transmute::<*const c_void, Deletes>(com::slot(o, DELETE_ITEM))(o, it, sink_at);
                    if !it.is_null() { com::release(it); }
                    r
                }
                Ask::New(to, name, folder) => {
                    let into = item(to);
                    let r = core::mem::transmute::<*const c_void, News>(com::slot(o, NEW_ITEM))(
                        o, into, if folder { 0x10 } else { 0x80 }, z(name).as_ptr(), core::ptr::null(), sink_at,
                    );
                    if !into.is_null() { com::release(into); }
                    r
                }
            };
            if r != 0 {
                queued += &format!("asked={r:#x} ");
            }
        }
        let performed = call0(o, PERFORM);
        let mut aborted = 77i32;
        call1(o, ABORTED, &raw mut aborted as usize);
        com::release(o);
        format!("{queued}perform={performed:#x} told={:#x} finished={:#x} posts={} aborted={aborted}", sink.told, sink.finished, sink.posts)
    }
}

/// One `SHFileOperationW`.
fn old(function: u32, from: &[&str], to: &[&str], flags: u32) -> String {
    let (from, to) = (list(from), list(to));
    let mut op = FileOp {
        window: core::ptr::null_mut(),
        function,
        from: from.as_ptr(),
        to: if to.len() > 1 { to.as_ptr() } else { core::ptr::null() },
        flags: flags as u16,
        aborted: 77,
        mappings: core::ptr::null_mut(),
        progress_title: core::ptr::null(),
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    format!("gave={r:#x} aborted={}", op.aborted)
}

/// A folder in the root that is on the laptop's Windows volume, and a
/// file in it: what Muninn only reads. None on a machine without one.
fn read_only() -> Option<(Vec<u16>, Vec<u16>)> {
    unsafe {
        let mut found: Found = core::mem::zeroed();
        let root: Vec<u16> = "C:\\*\0".encode_utf16().collect();
        let search = FindFirstFileW(root.as_ptr(), &mut found);
        if search as isize == -1 {
            return None;
        }
        let mut answer = None;
        loop {
            let n = found.name.iter().position(|&c| c == 0).unwrap_or(260);
            // A folder, marked read-only: the kernel marks everything on
            // that volume so.
            if found.attributes & 0x11 == 0x11 && answer.is_none() {
                let mut folder: Vec<u16> = "C:\\".encode_utf16().collect();
                folder.extend_from_slice(&found.name[..n]);
                let mut pattern = folder.clone();
                pattern.extend("\\*\0".encode_utf16());
                let mut inside: Found = core::mem::zeroed();
                let within = FindFirstFileW(pattern.as_ptr(), &mut inside);
                if within as isize != -1 {
                    loop {
                        let m = inside.name.iter().position(|&c| c == 0).unwrap_or(260);
                        if inside.attributes & 0x10 == 0 && inside.size[1] < 0x10_0000 {
                            let mut file = folder.clone();
                            file.push(b'\\' as u16);
                            file.extend_from_slice(&inside.name[..m]);
                            // One that can be read: some on that volume
                            // are stored in ways the reader does not do.
                            let named: Vec<u16> = file.iter().copied().chain([0]).collect();
                            let h = CreateFileW(named.as_ptr(), 0x8000_0000, 1, core::ptr::null_mut(), 3, 0x80, core::ptr::null_mut());
                            if h as isize != -1 {
                                CloseHandle(h);
                                answer = Some((folder.clone(), file));
                                break;
                            }
                        }
                        if FindNextFileW(within, &mut inside) == 0 {
                            break;
                        }
                    }
                    FindClose(within);
                }
            }
            if FindNextFileW(search, &mut found) == 0 {
                break;
            }
        }
        FindClose(search);
        answer
    }
}

/// The steps that need the laptop's Windows volume: a file on it copied
/// off, which is reading; then moved off, deleted, and something copied
/// onto it, each of which is a change there and is refused.
fn on_read_only() -> String {
    let Some((folder, file)) = read_only() else { return String::from("no such volume here") };
    let z = |path: &[u16]| -> Vec<u16> { path.iter().copied().chain([0]).collect() };
    let mut twice = z(&file);
    twice.push(0);
    let mut folder_twice = z(&folder);
    folder_twice.push(0);
    let into = list(&["dst"]);
    let ask = |function: u32, from: &[u16], to: &[u16]| {
        let mut op = FileOp {
            window: core::ptr::null_mut(),
            function,
            from: from.as_ptr(),
            to: to.as_ptr(),
            flags: FOF_NO_UI as u16,
            aborted: 77,
            mappings: core::ptr::null_mut(),
            progress_title: core::ptr::null(),
        };
        unsafe { SHFileOperationW(&mut op) }
    };
    let copied = ask(FO_COPY, &twice, &into);
    let mut all = Vec::new();
    tree("dst", &mut all);
    let landed = all.len();
    let moved = ask(FO_MOVE, &twice, &into);
    let deleted = ask(FO_DELETE, &twice, &[0, 0]);
    let onto = ask(FO_COPY, &list(&["a.txt"]), &folder_twice);
    let still = unsafe { GetFileAttributesW(z(&file).as_ptr()) != u32::MAX };
    format!("copy-off={copied:#x} landed={landed} move-off={moved:#x} delete={deleted:#x} copy-on={onto:#x} still-there={}", still as u8)
}

/// Each step: its name, whether it is one Windows is asked too, what it
/// does, and what must come of it.
type Step = (&'static str, bool, fn() -> String, &'static str);

const STEPS: &[Step] = &[
    ("move", true, || object(FOF_NO_UI, &[Ask::Move("a.txt", "dst", Some("a2.txt"))]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | b.txt:4 dst/ dst/a2.txt:3 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("move-replace", true, || format!("{} now={}", object(FOF_NO_UI, &[Ask::Move("b.txt", "dst2", None)]), read("dst2\\b.txt")),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 now=bbbb | a.txt:3 dst/ dst2/ dst2/b.txt:4 sub/ sub/c.txt:2"),
    ("move-rename", true, || object(FOF_NO_UI | FOF_RENAMEONCOLLISION, &[Ask::Move("b.txt", "dst2", None)]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | a.txt:3 dst/ dst2/ dst2/b - Copy.txt:4 dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("copy", true, || object(FOF_NO_UI, &[Ask::Copy("a.txt", "dst", None)]),
        "perform=0x0 told=0x0 finished=0x7777 posts=1 aborted=0 | a.txt:3 b.txt:4 dst/ dst/a.txt:3 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("copy-folder", true, || object(FOF_NO_UI, &[Ask::Copy("sub", "dst", None)]),
        "perform=0x0 told=0x0 finished=0x7777 posts=2 aborted=0 | a.txt:3 b.txt:4 dst/ dst/sub/ dst/sub/c.txt:2 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("copy-beside", true, || object(FOF_NO_UI, &[Ask::Copy("a.txt", "", None)]),
        "perform=0x0 told=0x80270003 finished=0x7777 posts=1 aborted=1 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("move-folder", true, || object(FOF_NO_UI, &[Ask::Move("sub", "dst", Some("moved"))]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | a.txt:3 b.txt:4 dst/ dst/moved/ dst/moved/c.txt:2 dst2/ dst2/b.txt:3"),
    ("rename", true, || object(FOF_NO_UI, &[Ask::Rename("a.txt", "z.txt")]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2 z.txt:3"),
    ("rename-taken", true, || object(FOF_NO_UI, &[Ask::Rename("a.txt", "b.txt")]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | b.txt:3 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("delete", true, || object(FOF_NO_UI, &[Ask::Delete("b.txt")]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=0 | a.txt:3 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("delete-folder", true, || object(FOF_NO_UI, &[Ask::Delete("sub")]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=2 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3"),
    ("new", true, || object(FOF_NO_UI, &[Ask::New("dst", "made.txt", false), Ask::New("dst", "made", true)]),
        "perform=0x0 told=0x0 finished=0x7777 posts=2 aborted=0 | a.txt:3 b.txt:4 dst/ dst/made/ dst/made.txt:0 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("move-onto-itself", true, || object(FOF_NO_UI, &[Ask::Move("a.txt", "", None)]),
        "perform=0x0 told=0x7777 finished=0x7777 posts=0 aborted=1 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("move-inside-itself", true, || object(FOF_NO_UI, &[Ask::Move("sub", "sub", Some("inner"))]),
        "perform=0x0 told=0x7777 finished=0x7777 posts=0 aborted=1 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("nothing-asked", true, || object(FOF_NO_UI, &[]),
        "perform=0x8000ffff told=0x7777 finished=0x7777 posts=0 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("two-first-fails", true, || object(FOF_NO_UI, &[Ask::Move("sub", "sub", Some("inner")), Ask::Move("a.txt", "dst", None)]),
        "perform=0x0 told=0x270008 finished=0x7777 posts=1 aborted=1 | b.txt:4 dst/ dst/a.txt:3 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("two-early-failure", true, || object(FOF_NO_UI | FOFX_EARLYFAILURE, &[Ask::Move("sub", "sub", Some("inner")), Ask::Move("a.txt", "dst", None)]),
        "perform=0x80270009 told=0x7777 finished=0x7777 posts=0 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-copy", true, || old(FO_COPY, &["a.txt"], &["dst"], FOF_NO_UI),
        "gave=0x0 aborted=0 | a.txt:3 b.txt:4 dst/ dst/a.txt:3 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-move-two", true, || old(FO_MOVE, &["a.txt", "b.txt"], &["dst"], FOF_NO_UI),
        "gave=0x0 aborted=0 | dst/ dst/a.txt:3 dst/b.txt:4 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-copy-pattern", true, || old(FO_COPY, &["*.txt"], &["dst"], FOF_NO_UI),
        "gave=0x0 aborted=0 | a.txt:3 b.txt:4 dst/ dst/a.txt:3 dst/b.txt:4 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-rename", true, || old(FO_RENAME, &["a.txt"], &["r.txt"], FOF_NO_UI),
        "gave=0x0 aborted=0 | b.txt:4 dst/ dst2/ dst2/b.txt:3 r.txt:3 sub/ sub/c.txt:2"),
    ("old-delete-folder", true, || old(FO_DELETE, &["sub"], &[], FOF_NO_UI),
        "gave=0x0 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3"),
    ("old-copy-to-new-folder", true, || old(FO_COPY, &["a.txt"], &["fresh\\x.txt"], FOF_NO_UI),
        "gave=0x0 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 fresh/ fresh/x.txt:3 sub/ sub/c.txt:2"),
    ("old-copy-two-to-new-folder", true, || old(FO_COPY, &["a.txt", "b.txt"], &["fresh"], FOF_NO_UI),
        "gave=0x0 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 fresh/ fresh/a.txt:3 fresh/b.txt:4 sub/ sub/c.txt:2"),
    ("old-move-each", true, || old(FO_MOVE, &["a.txt", "b.txt"], &["dst\\one.txt", "dst\\two.txt"], FOF_NO_UI | FOF_MULTIDESTFILES),
        "gave=0x0 aborted=0 | dst/ dst/one.txt:3 dst/two.txt:4 dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-move-replace", true, || format!("{} now={}", old(FO_MOVE, &["b.txt"], &["dst2"], FOF_NO_UI), read("dst2\\b.txt")),
        "gave=0x0 aborted=0 now=bbbb | a.txt:3 dst/ dst2/ dst2/b.txt:4 sub/ sub/c.txt:2"),
    ("old-copy-missing", true, || old(FO_COPY, &["nothing.txt"], &["dst"], FOF_NO_UI),
        "gave=0x2 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-delete-missing", true, || old(FO_DELETE, &["nothing.txt"], &[], FOF_NO_UI),
        "gave=0x2 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-move-onto-itself", true, || old(FO_MOVE, &["a.txt"], &[""], FOF_NO_UI),
        "gave=0x71 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    // What follows is Muninn's own: where Windows would ask a person,
    // nothing is done and it is said to have been cancelled; what was to
    // be undoable is not deleted; and the Windows volume is only read.
    ("unasked-replace", false, || format!("{} now={}", object(ASKING, &[Ask::Move("b.txt", "dst2", None)]), read("dst2\\b.txt")),
        "perform=0x0 told=0x80270000 finished=0x7777 posts=1 aborted=1 now=old | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("unasked-delete", false, || object(ASKING, &[Ask::Delete("b.txt")]),
        "perform=0x0 told=0x80270000 finished=0x7777 posts=1 aborted=1 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("undoable-delete", false, || object(FOF_NO_UI | FOF_ALLOWUNDO, &[Ask::Delete("b.txt")]),
        "perform=0x0 told=0x80070032 finished=0x7777 posts=1 aborted=1 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-unasked-replace", false, || format!("{} now={}", old(FO_COPY, &["b.txt"], &["dst2"], ASKING), read("dst2\\b.txt")),
        "gave=0x4c7 aborted=1 now=old | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("old-undoable-delete", false, || old(FO_DELETE, &["b.txt"], &[], FOF_NO_UI | FOF_ALLOWUNDO),
        "gave=0x32 aborted=0 | a.txt:3 b.txt:4 dst/ dst2/ dst2/b.txt:3 sub/ sub/c.txt:2"),
    ("read-only-volume", false, on_read_only,
        "copy-off=0x0 landed=1 move-off=0x13 delete=0x13 copy-on=0x13 still-there=1"),
];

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

/// What the compiler calls on entering a function whose frame is more
/// than a page: each page of it is touched in turn, top down.
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn __chkstk() {
    core::arch::naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]",
        "2:",
        "cmp rax, 0x1000",
        "jb 3f",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "jmp 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    );
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let mut temp = [0u16; 260];
        let n = GetTempPathW(temp.len() as u32, temp.as_mut_ptr()) as usize;
        let mut d = temp[..n].to_vec();
        d.extend("FILEOPT".encode_utf16());
        *(&raw mut DIR) = d;
        CoInitializeEx(core::ptr::null_mut(), 2);
        let line = GetCommandLineW();
        let mut words = Vec::new();
        let mut i = 0;
        while *line.add(i) != 0 {
            words.push(*line.add(i));
            i += 1;
        }
        let words = narrow(&words);
        // On Windows: only what asks nobody, and the lines as they come.
        let windows = words.split(' ').any(|w| w == "windows");
        let _ = GetLastError();

        let mut wrong = 0;
        for (i, (name, everywhere, run, expected)) in STEPS.iter().enumerate() {
            if windows && !everywhere {
                continue;
            }
            fresh();
            let said = run();
            let got = if *name == "read-only-volume" { said } else { format!("{said} | {}", tree_line()) };
            say(&format!("fileopt {} {name}: {got}\n", i + 1));
            // A machine with no Windows volume has nothing to refuse.
            if !windows && got != *expected && got != "no such volume here" {
                say(&format!("fileopt {} {name}: WRONG, expected {expected}\n", i + 1));
                wrong += 1;
            }
        }
        clear("");
        RemoveDirectoryW(at("").as_ptr());
        if wrong == 0 {
            say("fileopt: every operation came to what was expected\n");
            ExitProcess(7);
        }
        say(&format!("fileopt: {wrong} operations did not come to what was expected\n"));
        ExitProcess(46)
    }
}
