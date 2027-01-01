//! `IFileOperation` and `SHFileOperation`: the shell asked to move, copy,
//! rename or delete files, which is how a browser puts a finished
//! download where it belongs.
//!
//! The work is ops.rs's. What is here is the two ways a Windows program
//! asks for it - an object that collects operations and then performs
//! them, telling listeners before and after each; and one call with a
//! structure and lists of names ended by two zeros - and the shell's way
//! of saying what came of it.
//!
//! On Windows either may put up a window: progress, or a question -
//! replace this? delete that for good? make this folder? There is no
//! such window here, and nobody to answer one. So:
//!
//! - Progress is not shown, and the work is done all the same.
//! - A question the program told the shell not to ask (FOF_NOCONFIRMATION
//!   for replacing and deleting, FOF_NOCONFIRMMKDIR for a folder to be
//!   made, FOF_RENAMEONCOLLISION for a name that is taken) is answered as
//!   Windows answers it unasked: yes.
//! - A question that would have been asked is answered no, as a person
//!   pressing No would: that one thing is not done, the operation says it
//!   was cancelled, and `fAnyOperationsAborted` is true. Nothing is
//!   replaced or destroyed on a yes nobody gave.
//! - Deleting "to the recycle bin" (FOF_ALLOWUNDO, FOFX_RECYCLEONDELETE)
//!   is refused, ERROR_NOT_SUPPORTED: there is no bin, and what was asked
//!   to be undoable is not deleted for good.
//!
//! A change on the laptop's Windows volume is refused by the kernel and
//! comes back as it would from a write-protected disk
//! (ERROR_WRITE_PROTECT).

use crate::com::{self, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, Guid, IID_IUNKNOWN, S_OK, guid};
use crate::items::{IID_ISHELLITEM, muninn_item, put};
use crate::ops::{self, Clash};
use crate::places::wide;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering::*};

type Object = *mut c_void;
type Handle = *mut c_void;

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemFree(at: *mut c_void);
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle,
    ) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLastError() -> u32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, file_part: *mut *mut u16) -> u32;
}

pub const CLSID_FILE_OPERATION: Guid = guid(0x3AD0_5575, 0x8857, 0x4850, [0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09]);
const IID_IFILEOPERATION: Guid = guid(0x947A_AB5F, 0x0A5C, 0x4C13, [0xB4, 0xD6, 0x4B, 0xF7, 0x83, 0x6F, 0xC9, 0xF8]);
const IID_IFILEOPERATIONPROGRESSSINK: Guid = guid(0x04B0_F1A7, 0x9490, 0x44BC, [0x96, 0xE1, 0x42, 0x96, 0xA3, 0x12, 0x52, 0xE2]);
const IID_ISHELLITEMARRAY: Guid = guid(0xB63E_A76D, 0x1F85, 0x456F, [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B]);
const IID_ICLASSFACTORY: Guid = com::ole(1);

const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
/// The copy engine's own: the person said no; the thing and where it
/// was to go are one; a folder was to go inside itself.
const COPYENGINE_E_USER_CANCELLED: i32 = 0x8027_0000u32 as i32;
const COPYENGINE_E_SAME_FILE: i32 = 0x8027_0003u32 as i32;
const COPYENGINE_E_DEST_SUBTREE: i32 = 0x8027_0009u32 as i32;
/// And its way of saying a thing was done that was done whole, with
/// nothing inside it to be gone through: a move, a rename, a delete.
const COPYENGINE_S_DONT_PROCESS_CHILDREN: i32 = 0x0027_0008;

const FOF_MULTIDESTFILES: u32 = 0x1;
const FOF_RENAMEONCOLLISION: u32 = 0x8;
const FOF_NOCONFIRMATION: u32 = 0x10;
const FOF_ALLOWUNDO: u32 = 0x40;
const FOF_FILESONLY: u32 = 0x80;
const FOF_NOCONFIRMMKDIR: u32 = 0x200;
const FOFX_RECYCLEONDELETE: u32 = 0x8_0000;
const FOFX_EARLYFAILURE: u32 = 0x10_0000;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const SEPARATOR: u16 = b'\\' as u16;

const ERROR_CANCELLED: u32 = 1223;

/// What is to be done to one thing.
#[derive(Clone, Copy, PartialEq)]
enum What {
    Rename,
    Move,
    Copy,
    Delete,
    New,
}

/// One operation, as it waits to be performed.
struct Step {
    what: What,
    /// The thing, as it was given and as a path.
    item: Object,
    from: Vec<u16>,
    /// Where it is to go, for a move, a copy or a new thing.
    folder_item: Object,
    folder: Vec<u16>,
    /// The name it is to have; its own when none was given.
    name: Vec<u16>,
    /// For a new thing: a folder, or a file.
    new_folder: bool,
    /// Who is told of this one alone, or null.
    sink: Object,
}

/// How a thing that could not be done is said.
fn hresult(code: u32) -> i32 {
    match code {
        0 => S_OK,
        ops::SAME => COPYENGINE_E_SAME_FILE,
        ops::INSIDE_ITSELF => COPYENGINE_E_DEST_SUBTREE,
        ERROR_CANCELLED => COPYENGINE_E_USER_CANCELLED,
        code => (0x8007_0000 | (code & 0xFFFF)) as i32,
    }
}

/// What to do about a name that is taken, by the flags: the program's
/// own choice, or - where it made none and the shell would ask - no.
fn clash(flags: u32) -> Clash {
    if flags & FOF_RENAMEONCOLLISION != 0 {
        Clash::Rename
    } else if flags & FOF_NOCONFIRMATION != 0 {
        Clash::Replace
    } else {
        Clash::Keep
    }
}

/// Does one thing. Where it is afterwards, or why not. `each` is told
/// of every file and folder a copy or a delete gets to.
fn perform(
    what: What, from: &[u16], folder: &[u16], name: &[u16], new_folder: bool, flags: u32, each: ops::Teller,
) -> Result<Vec<u16>, u32> {
    let clash = clash(flags);
    // A name that is taken, and no leave to replace it: the question
    // the shell would ask, answered no.
    let unasked = |r: Result<Vec<u16>, u32>| match r {
        Err(ops::ERROR_ALREADY_EXISTS) | Err(ops::ERROR_FILE_EXISTS) if clash == Clash::Keep => Err(ERROR_CANCELLED),
        other => other,
    };
    match what {
        What::Move => unasked(ops::move_to(from, folder, name, clash)),
        What::Copy => unasked(ops::copy(from, folder, name, clash, each)),
        What::Rename => unasked(ops::rename(from, name, clash)),
        What::Delete => {
            if flags & (FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE) != 0 {
                return Err(ops::ERROR_NOT_SUPPORTED);
            }
            if ops::kind(from).is_none() {
                return Err(ops::ERROR_FILE_NOT_FOUND);
            }
            if flags & FOF_NOCONFIRMATION == 0 {
                return Err(ERROR_CANCELLED);
            }
            ops::delete(from, each).map(|()| Vec::new())
        }
        What::New => {
            let at = ops::join(folder, name);
            if ops::kind(folder) != Some(true) {
                return Err(ops::ERROR_PATH_NOT_FOUND);
            }
            if ops::kind(&at).is_some() {
                return unasked(Err(ops::ERROR_ALREADY_EXISTS));
            }
            if new_folder {
                ops::make_folder(&at)?;
            } else {
                const GENERIC_WRITE: u32 = 0x4000_0000;
                const CREATE_NEW: u32 = 1;
                let z: Vec<u16> = at.iter().copied().chain([0]).collect();
                let file = unsafe { CreateFileW(z.as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_NEW, 0x80, core::ptr::null_mut()) };
                if file as isize == -1 {
                    return Err(unsafe { GetLastError() }.max(1));
                }
                unsafe { CloseHandle(file) };
            }
            Ok(at)
        }
    }
}

// ---- IFileOperation --------------------------------------------------------

#[repr(C)]
struct Operation {
    table: *const c_void,
    count: AtomicU32,
    flags: u32,
    /// Who is told of every operation, each with the number it was given.
    sinks: Vec<(u32, Object)>,
    next_cookie: u32,
    steps: Vec<Step>,
    aborted: bool,
}

unsafe fn operation<'a>(this: Object) -> &'a mut Operation {
    unsafe { &mut *(this as *mut Operation) }
}

/// The path of a shell item, which may be any program's object.
unsafe fn path_of(item: Object) -> Option<Vec<u16>> {
    type Name = unsafe extern "system" fn(Object, u32, *mut *mut u16) -> i32;
    if item.is_null() {
        return None;
    }
    unsafe {
        let mut at = core::ptr::null_mut();
        let name = core::mem::transmute::<*const c_void, Name>(com::slot(item, 5));
        if name(item, SIGDN_FILESYSPATH, &mut at) < 0 || at.is_null() {
            return None;
        }
        let path = wide(at).to_vec();
        CoTaskMemFree(at as *mut c_void);
        Some(path)
    }
}

unsafe fn held(object: Object) -> Object {
    if !object.is_null() {
        unsafe { com::add_ref(object) };
    }
    object
}

unsafe fn let_go(object: Object) {
    if !object.is_null() {
        unsafe { com::release(object) };
    }
}

unsafe extern "system" fn op_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if iid.is_null() {
            return E_INVALIDARG;
        }
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_IFILEOPERATION {
            return E_NOINTERFACE;
        }
        operation(this).count.fetch_add(1, Relaxed);
        put(out, this);
    }
    S_OK
}

unsafe extern "system" fn op_add_ref(this: Object) -> u32 {
    unsafe { operation(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn op_release(this: Object) -> u32 {
    let left = unsafe { operation(this) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        let gone = unsafe { Box::from_raw(this as *mut Operation) };
        for (_, sink) in &gone.sinks {
            unsafe { com::release(*sink) };
        }
        for step in &gone.steps {
            unsafe {
                let_go(step.item);
                let_go(step.folder_item);
                let_go(step.sink);
            }
        }
    }
    left
}

unsafe extern "system" fn op_advise(this: Object, sink: Object, cookie: *mut u32) -> i32 {
    if sink.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    let o = unsafe { operation(this) };
    let mut as_sink = core::ptr::null_mut();
    let r = unsafe { com::query(sink, &IID_IFILEOPERATIONPROGRESSSINK, &mut as_sink) };
    if r < 0 || as_sink.is_null() {
        return if r < 0 { r } else { E_NOINTERFACE };
    }
    o.next_cookie += 1;
    o.sinks.push((o.next_cookie, as_sink));
    unsafe { put(cookie, o.next_cookie) };
    S_OK
}

unsafe extern "system" fn op_unadvise(this: Object, cookie: u32) -> i32 {
    let o = unsafe { operation(this) };
    match o.sinks.iter().position(|s| s.0 == cookie) {
        Some(at) => {
            let (_, sink) = o.sinks.remove(at);
            unsafe { com::release(sink) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "system" fn op_set_flags(this: Object, flags: u32) -> i32 {
    unsafe { operation(this) }.flags = flags;
    S_OK
}

/// Words for a progress window, a progress window of the program's own,
/// and the window it would be over: there is no progress window.
unsafe extern "system" fn op_taken(_this: Object, _what: usize) -> i32 {
    S_OK
}

/// Properties to write to the files, which nothing here keeps.
unsafe extern "system" fn op_no_properties(_this: Object, _what: usize) -> i32 {
    E_NOTIMPL
}

/// Adds one operation to those waiting.
unsafe fn add(o: &mut Operation, what: What, item: Object, folder: Object, name: *const u16, sink: Object) -> i32 {
    unsafe {
        let from = if what == What::New { Vec::new() } else {
            match path_of(item) {
                Some(path) => path,
                None => return E_INVALIDARG,
            }
        };
        let folder_path = if matches!(what, What::Move | What::Copy | What::New) {
            match path_of(folder) {
                Some(path) => path,
                None => return E_INVALIDARG,
            }
        } else {
            Vec::new()
        };
        let name = if name.is_null() { ops::name_of(&from).to_vec() } else { wide(name).to_vec() };
        if name.is_empty() {
            return E_INVALIDARG;
        }
        o.steps.push(Step {
            what,
            item: held(item),
            from,
            folder_item: held(folder),
            folder: folder_path,
            name,
            new_folder: false,
            sink: held(sink),
        });
    }
    S_OK
}

/// The items of a list given as an `IShellItemArray` or as one item.
unsafe fn each_of(list: Object, mut each: impl FnMut(Object) -> i32) -> i32 {
    type Count = unsafe extern "system" fn(Object, *mut u32) -> i32;
    type At = unsafe extern "system" fn(Object, u32, *mut Object) -> i32;
    if list.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let mut array = core::ptr::null_mut();
        if com::query(list, &IID_ISHELLITEMARRAY, &mut array) >= 0 && !array.is_null() {
            let mut n = 0u32;
            let mut r = core::mem::transmute::<*const c_void, Count>(com::slot(array, 7))(array, &mut n);
            for i in 0..if r < 0 { 0 } else { n } {
                let mut item = core::ptr::null_mut();
                r = core::mem::transmute::<*const c_void, At>(com::slot(array, 8))(array, i, &mut item);
                if r >= 0 {
                    r = each(item);
                    com::release(item);
                }
                if r < 0 {
                    break;
                }
            }
            com::release(array);
            return r;
        }
        let mut item = core::ptr::null_mut();
        if com::query(list, &IID_ISHELLITEM, &mut item) >= 0 && !item.is_null() {
            let r = each(item);
            com::release(item);
            return r;
        }
    }
    // A data object, or a list of item lists: what is dragged or copied,
    // of which there is none here.
    E_NOINTERFACE
}

unsafe extern "system" fn op_rename_item(this: Object, item: Object, name: *const u16, sink: Object) -> i32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    unsafe { add(operation(this), What::Rename, item, core::ptr::null_mut(), name, sink) }
}

unsafe extern "system" fn op_rename_items(this: Object, items: Object, name: *const u16) -> i32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    unsafe { each_of(items, |item| add(operation(this), What::Rename, item, core::ptr::null_mut(), name, core::ptr::null_mut())) }
}

unsafe extern "system" fn op_move_item(this: Object, item: Object, folder: Object, name: *const u16, sink: Object) -> i32 {
    unsafe { add(operation(this), What::Move, item, folder, name, sink) }
}

unsafe extern "system" fn op_move_items(this: Object, items: Object, folder: Object) -> i32 {
    unsafe { each_of(items, |item| add(operation(this), What::Move, item, folder, core::ptr::null(), core::ptr::null_mut())) }
}

unsafe extern "system" fn op_copy_item(this: Object, item: Object, folder: Object, name: *const u16, sink: Object) -> i32 {
    unsafe { add(operation(this), What::Copy, item, folder, name, sink) }
}

unsafe extern "system" fn op_copy_items(this: Object, items: Object, folder: Object) -> i32 {
    unsafe { each_of(items, |item| add(operation(this), What::Copy, item, folder, core::ptr::null(), core::ptr::null_mut())) }
}

unsafe extern "system" fn op_delete_item(this: Object, item: Object, sink: Object) -> i32 {
    unsafe { add(operation(this), What::Delete, item, core::ptr::null_mut(), core::ptr::null(), sink) }
}

unsafe extern "system" fn op_delete_items(this: Object, items: Object) -> i32 {
    unsafe { each_of(items, |item| add(operation(this), What::Delete, item, core::ptr::null_mut(), core::ptr::null(), core::ptr::null_mut())) }
}

/// A new file, or with FILE_ATTRIBUTE_DIRECTORY a new folder. A file
/// copied from a template is not done: the name of one is refused.
unsafe extern "system" fn op_new_item(
    this: Object, folder: Object, attributes: u32, name: *const u16, template: *const u16, sink: Object,
) -> i32 {
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    if name.is_null() {
        return E_INVALIDARG;
    }
    if !template.is_null() && unsafe { *template } != 0 {
        return E_NOTIMPL;
    }
    let o = unsafe { operation(this) };
    let r = unsafe { add(o, What::New, core::ptr::null_mut(), folder, name, sink) };
    if r >= 0 && let Some(step) = o.steps.last_mut() {
        step.new_folder = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    }
    r
}

// The listener's functions, by their places in its table.
const START: usize = 3;
const FINISH: usize = 4;
const PRE_RENAME: usize = 5;
const POST_RENAME: usize = 6;
const PRE_MOVE: usize = 7;
const POST_MOVE: usize = 8;
const PRE_COPY: usize = 9;
const POST_COPY: usize = 10;
const PRE_DELETE: usize = 11;
const POST_DELETE: usize = 12;
const PRE_NEW: usize = 13;
const POST_NEW: usize = 14;

/// One thing as a listener is told of it: what is done, the thing, the
/// folder it goes to, and the name it is to have.
struct About {
    what: What,
    item: Object,
    folder: Object,
    name: Vec<u16>,
    new_folder: bool,
}

/// Tells a listener that a thing is about to be done. What it answers.
unsafe fn before(sink: Object, of: &About) -> i32 {
    type Named = unsafe extern "system" fn(Object, u32, Object, *const u16) -> i32;
    type Moved = unsafe extern "system" fn(Object, u32, Object, Object, *const u16) -> i32;
    type Deleted = unsafe extern "system" fn(Object, u32, Object) -> i32;
    let name = of.name.as_ptr();
    unsafe {
        let f = |index: usize| com::slot(sink, index);
        match of.what {
            What::Rename => core::mem::transmute::<*const c_void, Named>(f(PRE_RENAME))(sink, 0, of.item, name),
            What::Move => core::mem::transmute::<*const c_void, Moved>(f(PRE_MOVE))(sink, 0, of.item, of.folder, name),
            What::Copy => core::mem::transmute::<*const c_void, Moved>(f(PRE_COPY))(sink, 0, of.item, of.folder, name),
            What::Delete => core::mem::transmute::<*const c_void, Deleted>(f(PRE_DELETE))(sink, 0, of.item),
            What::New => core::mem::transmute::<*const c_void, Named>(f(PRE_NEW))(sink, 0, of.folder, name),
        }
    }
}

/// Tells a listener what came of it, and the thing as it is now.
unsafe fn after(sink: Object, of: &About, result: i32, now: Object) {
    type Renamed = unsafe extern "system" fn(Object, u32, Object, *const u16, i32, Object) -> i32;
    type Moved = unsafe extern "system" fn(Object, u32, Object, Object, *const u16, i32, Object) -> i32;
    type Deleted = unsafe extern "system" fn(Object, u32, Object, i32, Object) -> i32;
    type Made = unsafe extern "system" fn(Object, u32, Object, *const u16, *const u16, u32, i32, Object) -> i32;
    let name = of.name.as_ptr();
    unsafe {
        let f = |index: usize| com::slot(sink, index);
        match of.what {
            What::Rename => {
                core::mem::transmute::<*const c_void, Renamed>(f(POST_RENAME))(sink, 0, of.item, name, result, now);
            }
            What::Move => {
                core::mem::transmute::<*const c_void, Moved>(f(POST_MOVE))(sink, 0, of.item, of.folder, name, result, now);
            }
            What::Copy => {
                core::mem::transmute::<*const c_void, Moved>(f(POST_COPY))(sink, 0, of.item, of.folder, name, result, now);
            }
            What::Delete => {
                core::mem::transmute::<*const c_void, Deleted>(f(POST_DELETE))(sink, 0, of.item, result, now);
            }
            What::New => {
                core::mem::transmute::<*const c_void, Made>(f(POST_NEW))(
                    sink, 0, of.folder, name, core::ptr::null(), if of.new_folder { 0x10 } else { 0x80 }, result, now,
                );
            }
        }
    }
}

/// An item for a path; null for none.
unsafe fn item_at(path: &[u16]) -> Object {
    let mut out = core::ptr::null_mut();
    if !path.is_empty() {
        let z: Vec<u16> = path.iter().copied().chain([0]).collect();
        unsafe { muninn_item(z.as_ptr(), &mut out) };
    }
    out
}

/// What cannot be so before anything is touched: a thing moved to where
/// it is already, or a folder put inside itself. Windows finds these
/// before it begins, and tells no listener of them.
fn impossible(step: &Step) -> Option<i32> {
    if !matches!(step.what, What::Move | What::Copy) {
        return None;
    }
    let to = ops::join(&step.folder, &step.name);
    if step.what == What::Move && ops::same_path(&step.from, &to) {
        return Some(COPYENGINE_E_SAME_FILE);
    }
    if ops::kind(&step.from) == Some(true) && ops::within(&step.from, &to) && !ops::same_path(&step.from, &to) {
        return Some(COPYENGINE_E_DEST_SUBTREE);
    }
    None
}

/// Does everything that waits, in the order it was asked for, as Windows
/// does it (`FILEOPT.EXE` has its answers):
///
/// What could never be done - a move onto itself, a folder into itself -
/// is found first. With FOFX_EARLYFAILURE one such thing is the answer
/// and nothing is done at all; without, it is left out, and nobody is
/// told of it but by `GetAnyOperationsAborted`.
///
/// Then each thing is done, its listeners told before and after. One
/// that cannot be done is told as that, and marks the whole as aborted;
/// with FOFX_EARLYFAILURE it ends the work and is the answer, and
/// without it the rest are done and the answer is S_OK all the same.
unsafe extern "system" fn op_perform(this: Object) -> i32 {
    type Plain = unsafe extern "system" fn(Object) -> i32;
    type Finish = unsafe extern "system" fn(Object, i32) -> i32;
    let o = unsafe { operation(this) };
    if o.steps.is_empty() {
        return E_UNEXPECTED;
    }
    let steps = core::mem::take(&mut o.steps);
    let flags = o.flags;
    let early = flags & FOFX_EARLYFAILURE != 0;
    // Those told of everything, held for as long as this takes.
    let everyone: Vec<Object> = o.sinks.iter().map(|s| s.1).collect();
    unsafe {
        for &sink in &everyone {
            com::add_ref(sink);
            core::mem::transmute::<*const c_void, Plain>(com::slot(sink, START))(sink);
        }
        let never: Vec<Option<i32>> = steps.iter().map(impossible).collect();
        let mut answer = if early { never.iter().flatten().next().copied().unwrap_or(S_OK) } else { S_OK };
        for (step, never) in steps.iter().zip(&never) {
            if answer < 0 {
                break;
            }
            if never.is_some() {
                o.aborted = true;
                continue;
            }
            let listeners: Vec<Object> = everyone.iter().copied().chain((!step.sink.is_null()).then_some(step.sink)).collect();
            let name: Vec<u16> = step.name.iter().copied().chain([0]).collect();
            let whole = About { what: step.what, item: step.item, folder: step.folder_item, name, new_folder: step.new_folder };
            // A listener that fails what it is told beforehand stops
            // that one thing; one with nothing to say (E_NOTIMPL) does
            // not.
            let mut result = S_OK;
            for &sink in &listeners {
                let r = before(sink, &whole);
                if r < 0 && r != E_NOTIMPL && result >= 0 {
                    result = r;
                }
            }
            let mut now = core::ptr::null_mut();
            // Whether the listeners have heard what came of the thing
            // itself, as they do from inside a copy or a delete.
            let mut heard = false;
            if result >= 0 {
                let done = if step.what == What::Copy { S_OK } else { COPYENGINE_S_DONT_PROCESS_CHILDREN };
                let mut each = |from: &[u16], to: &[u16], came: Option<Result<(), u32>>| {
                    let top = ops::same_path(from, &step.from);
                    // The thing itself was told of before it began, and
                    // is told of as the object it was given as; what is
                    // inside it, as items made for the purpose.
                    if top && came.is_none() {
                        return;
                    }
                    let about = if top {
                        About { what: step.what, item: step.item, folder: step.folder_item, name: whole.name.clone(), new_folder: false }
                    } else {
                        About {
                            what: step.what,
                            item: item_at(from),
                            folder: item_at(ops::parent(to)),
                            name: ops::name_of(if to.is_empty() { from } else { to }).iter().copied().chain([0]).collect(),
                            new_folder: false,
                        }
                    };
                    for &sink in &listeners {
                        match came {
                            None => {
                                before(sink, &about);
                            }
                            Some(came) => {
                                let made = if came.is_ok() { item_at(to) } else { core::ptr::null_mut() };
                                after(sink, &about, came.map_or_else(hresult, |()| done), made);
                                let_go(made);
                            }
                        }
                    }
                    if top {
                        heard = true;
                    } else {
                        let_go(about.item);
                        let_go(about.folder);
                    }
                };
                match perform(step.what, &step.from, &step.folder, &step.name, step.new_folder, flags, &mut each) {
                    Ok(at) => {
                        now = item_at(&at);
                        result = if matches!(step.what, What::Copy | What::New) { S_OK } else { done };
                    }
                    Err(code) => result = hresult(code),
                }
            }
            if !heard {
                for &sink in &listeners {
                    after(sink, &whole, result, now);
                }
            }
            let_go(now);
            if result < 0 {
                o.aborted = true;
                if early {
                    answer = result;
                }
            }
        }
        for &sink in &everyone {
            core::mem::transmute::<*const c_void, Finish>(com::slot(sink, FINISH))(sink, answer);
            com::release(sink);
        }
        for step in &steps {
            let_go(step.item);
            let_go(step.folder_item);
            let_go(step.sink);
        }
        answer
    }
}

unsafe extern "system" fn op_aborted(this: Object, out: *mut i32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { put(out, operation(this).aborted as i32) };
    S_OK
}

#[repr(transparent)]
struct Table<const N: usize>([*const c_void; N]);
// Never written.
unsafe impl<const N: usize> Sync for Table<N> {}

static OPERATION: Table<23> = Table([
    op_query as *const c_void,
    op_add_ref as *const c_void,
    op_release as *const c_void,
    op_advise as *const c_void,
    op_unadvise as *const c_void,
    op_set_flags as *const c_void,
    // SetProgressMessage, SetProgressDialog
    op_taken as *const c_void,
    op_taken as *const c_void,
    // SetProperties
    op_no_properties as *const c_void,
    // SetOwnerWindow
    op_taken as *const c_void,
    // ApplyPropertiesToItem, ApplyPropertiesToItems
    op_no_properties as *const c_void,
    op_no_properties as *const c_void,
    op_rename_item as *const c_void,
    op_rename_items as *const c_void,
    op_move_item as *const c_void,
    op_move_items as *const c_void,
    op_copy_item as *const c_void,
    op_copy_items as *const c_void,
    op_delete_item as *const c_void,
    op_delete_items as *const c_void,
    op_new_item as *const c_void,
    op_perform as *const c_void,
    op_aborted as *const c_void,
]);

fn new_operation() -> Object {
    Box::into_raw(Box::new(Operation {
        table: &raw const OPERATION as *const c_void,
        count: AtomicU32::new(1),
        // What an operation begins with on Windows: undoable, and folders
        // made without asking.
        flags: FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR,
        sinks: Vec::new(),
        next_cookie: 0,
        steps: Vec::new(),
        aborted: false,
    })) as Object
}

// ---- the class ---------------------------------------------------------------

#[repr(C)]
struct Factory {
    table: *const c_void,
}
unsafe impl Sync for Factory {}

unsafe extern "system" fn factory_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_ICLASSFACTORY {
            put(out, core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        put(out, this);
    }
    S_OK
}

unsafe extern "system" fn factory_add_ref(_this: Object) -> u32 {
    2
}

unsafe extern "system" fn factory_release(_this: Object) -> u32 {
    1
}

unsafe extern "system" fn factory_create(_this: Object, outer: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        let made = new_operation();
        let r = op_query(made, iid, out);
        op_release(made);
        r
    }
}

unsafe extern "system" fn factory_lock(_this: Object, _lock: i32) -> i32 {
    S_OK
}

static FACTORY_TABLE: Table<5> = Table([
    factory_query as *const c_void,
    factory_add_ref as *const c_void,
    factory_release as *const c_void,
    factory_create as *const c_void,
    factory_lock as *const c_void,
]);
static FACTORY: Factory = Factory { table: &raw const FACTORY_TABLE as *const c_void };

/// The class this library has, for `CoCreateInstance`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DllGetClassObject(class: *const Guid, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        put(out, core::ptr::null_mut());
        if class.read_unaligned() != CLSID_FILE_OPERATION {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        factory_query(&raw const FACTORY as Object, iid, out)
    }
}

// ---- SHFileOperation -----------------------------------------------------------

/// SHFILEOPSTRUCTW.
#[repr(C)]
pub struct FileOp {
    window: Handle,
    function: u32,
    from: *const u16,
    to: *const u16,
    flags: u16,
    aborted: i32,
    mappings: *mut c_void,
    progress_title: *const u16,
}

const _: () = assert!(size_of::<FileOp>() == 56);

const FO_MOVE: u32 = 1;
const FO_COPY: u32 = 2;
const FO_DELETE: u32 = 3;
const FO_RENAME: u32 = 4;

/// The names in a list: each ended by a zero, the list by another.
unsafe fn list(at: *const u16) -> Vec<Vec<u16>> {
    let mut all = Vec::new();
    if at.is_null() {
        return all;
    }
    let mut at = at;
    while all.len() < 0x1_0000 {
        let one = unsafe { wide(at) };
        if one.is_empty() {
            break;
        }
        at = unsafe { at.add(one.len() + 1) };
        all.push(one.to_vec());
    }
    all
}

/// A name as a whole path, from the current folder if it is not one.
fn whole(path: &[u16]) -> Vec<u16> {
    let z: Vec<u16> = path.iter().copied().chain([0]).collect();
    let mut out = alloc::vec![0u16; 1024];
    let n = unsafe { GetFullPathNameW(z.as_ptr(), out.len() as u32, out.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    if n == 0 || n >= out.len() {
        return path.to_vec();
    }
    out.truncate(n);
    // Without a `\` at its end, unless it is a root.
    while out.len() > 3 && out.last() == Some(&SEPARATOR) {
        out.pop();
    }
    out
}

/// Copies, moves, renames or deletes what the structure names. Zero if
/// all of it was done; otherwise why the first thing that was not done
/// was not, which is also the last error.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHFileOperationW(operation: *mut FileOp) -> i32 {
    if operation.is_null() {
        return ops::ERROR_INVALID_PARAMETER as i32;
    }
    let op = unsafe { &mut *operation };
    op.aborted = 0;
    let flags = op.flags as u32;
    let wild = |c: &u16| *c == b'*' as u16 || *c == b'?' as u16;
    let mut sources: Vec<Vec<u16>> = Vec::new();
    for given in unsafe { list(op.from) } {
        let path = whole(&given);
        if ops::name_of(&path).iter().any(wild) {
            sources.extend(ops::fitting(&path, flags & FOF_FILESONLY != 0));
        } else {
            sources.push(path);
        }
    }
    let targets: Vec<Vec<u16>> = unsafe { list(op.to) }.iter().map(|t| whole(t)).collect();
    let result = (|| -> Result<(), u32> {
        if sources.is_empty() {
            return Err(ops::ERROR_INVALID_PARAMETER);
        }
        match op.function {
            FO_DELETE => {
                for from in &sources {
                    perform(What::Delete, from, &[], &[], false, flags, &mut |_, _, _| {})?;
                }
            }
            FO_RENAME => {
                // One thing, to a name in the folder it is in already.
                let [from] = &sources[..] else { return Err(ops::ERROR_INVALID_PARAMETER) };
                let Some(to) = targets.first() else { return Err(ops::ERROR_INVALID_PARAMETER) };
                perform(What::Rename, from, &[], ops::name_of(to), false, flags, &mut |_, _, _| {})?;
            }
            FO_MOVE | FO_COPY => {
                let what = if op.function == FO_MOVE { What::Move } else { What::Copy };
                let each = flags & FOF_MULTIDESTFILES != 0;
                if targets.is_empty() || (each && targets.len() != sources.len()) {
                    return Err(ops::ERROR_INVALID_PARAMETER);
                }
                for (i, from) in sources.iter().enumerate() {
                    let to = &targets[if each { i } else { 0 }];
                    // Into a folder that is there; else, for one thing
                    // or a thing with a place of its own, to that very
                    // name; else into a folder of that name, made now.
                    let (folder, name) = if !each && ops::kind(to) == Some(true) {
                        (to.clone(), ops::name_of(from).to_vec())
                    } else if each || sources.len() == 1 {
                        (ops::parent(to).to_vec(), ops::name_of(to).to_vec())
                    } else {
                        (to.clone(), ops::name_of(from).to_vec())
                    };
                    if ops::kind(&folder) != Some(true) {
                        // A folder to be made: asked about, unless told
                        // not to ask.
                        if flags & FOF_NOCONFIRMMKDIR == 0 {
                            return Err(ERROR_CANCELLED);
                        }
                        ops::make_folder(&folder)?;
                    }
                    perform(what, from, &folder, &name, false, flags, &mut |_, _, _| {})?;
                }
            }
            _ => return Err(ops::ERROR_INVALID_PARAMETER),
        }
        Ok(())
    })();
    let code = match result {
        Ok(()) => 0,
        Err(ops::SAME) => 0x71,
        Err(ops::INSIDE_ITSELF) => 0x73,
        Err(code) => code,
    };
    // Cancelled, by the no that stands for a person's: said the way the
    // shell says it.
    if code == ERROR_CANCELLED {
        op.aborted = 1;
    }
    unsafe { crate::folders::SetLastError(code) };
    code as i32
}
