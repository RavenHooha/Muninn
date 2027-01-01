//! `IFileOpenDialog` and `IFileSaveDialog`: the way of asking that
//! programs written since Windows Vista use, and the only one Chromium
//! has.
//!
//! The object is where a program says what it wants, a call at a time -
//! a title, the kinds of file, where to begin, what must be true of the
//! answer - and `Show` is where it is asked. Nothing is on the screen
//! before `Show` and nothing after: `Show` starts the picker (ask.rs),
//! stays inside until the person has answered, and the answer is then
//! the object's to give as shell items.
//!
//! A program that has asked to be told what happens in the dialog
//! (`Advise`) is told what the picker tells: the folder shown, what is
//! lit in it, the kind of file chosen, and - before a choice stands -
//! `OnFileOk`, whose refusal keeps the picker up. Two things it is told
//! on Windows it is not told here, because the picker has already done
//! them by then: `OnFolderChanging` comes after the folder has changed
//! and cannot stop it, and `OnOverwrite` and `OnShareViolation` never
//! come - the person has already been asked whether to replace the file.
//!
//! The window of the dialog (`IOleWindow::GetWindow`) is a window of
//! this library's that stands for the picker while it is up: it is never
//! seen, and closing it (WM_CLOSE, which is how a program takes down a
//! dialog it did not make) closes the picker. A program's own controls
//! in the dialog (`IFileDialogCustomize`) are not there, and the object
//! says it has no such interface.

use crate::ask::{self, Ask, Ended, Handle, Heard, Say, Want};
use crate::com::{self, guid, ole, Guid, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, IID_IUNKNOWN, S_OK};
use crate::ofn::{self, text};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

type Object = *mut c_void;

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
    fn CoTaskMemFree(at: *mut c_void);
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    /// An item for a path, whether or not anything is there yet.
    fn muninn_item(path: *const u16, out: *mut Object) -> i32;
    /// Several items as one list.
    fn muninn_items(items: *const Object, count: u32, out: *mut Object) -> i32;
    fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: Handle, out: *mut *mut u16) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetCurrentDirectoryW(path: *const u16) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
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

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassEx) -> u16;
    fn CreateWindowExW(
        extended: u32, class_name: *const u16, window_name: *const u16, style: u32, x: i32, y: i32, width: i32,
        height: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(window: Handle, index: i32) -> isize;
    fn IsWindow(window: Handle) -> i32;
}

pub const CLSID_FILE_OPEN_DIALOG: Guid = guid(0xDC1C_5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
pub const CLSID_FILE_SAVE_DIALOG: Guid = guid(0xC0B4_E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
const IID_IMODALWINDOW: Guid = guid(0xB4DB_1657, 0x70D7, 0x485E, [0x8E, 0x3E, 0x6F, 0xCB, 0x5A, 0x5C, 0x18, 0x02]);
const IID_IFILEDIALOG: Guid = guid(0x42F8_5136, 0xDB7E, 0x439C, [0x85, 0xF1, 0xE4, 0x07, 0x5D, 0x13, 0x5F, 0xC8]);
const IID_IFILEOPENDIALOG: Guid = guid(0xD57C_7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
const IID_IFILESAVEDIALOG: Guid = guid(0x84BC_CD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
const IID_IFILEDIALOGEVENTS: Guid = guid(0x9735_10DB, 0x7D7F, 0x452B, [0x89, 0x75, 0x74, 0xA8, 0x58, 0x28, 0xD3, 0x54]);
const IID_IOLEWINDOW: Guid = ole(0x114);
const IID_ICLASSFACTORY: Guid = ole(1);
const FOLDERID_DOCUMENTS: Guid = guid(0xFDD3_9AD0, 0x238F, 0x46AF, [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7]);

const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_CANCELLED): the person said no.
const CANCELLED: i32 = 0x8007_04C7u32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;

const FOS_OVERWRITEPROMPT: u32 = 0x2;
const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const FOS_CREATEPROMPT: u32 = 0x2000;
const FOS_NOREADONLYRETURN: u32 = 0x8000;
const FOS_FORCESHOWHIDDEN: u32 = 0x1000_0000;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
const SEPARATOR: u16 = b'\\' as u16;

/// A table of an interface's functions.
#[repr(transparent)]
struct Table<const N: usize>([*const c_void; N]);
// Never written.
unsafe impl<const N: usize> Sync for Table<N> {}

#[repr(C)]
struct Dialog {
    /// IFileOpenDialog or IFileSaveDialog, and all they are built on.
    main: *const c_void,
    /// IOleWindow.
    window_table: *const c_void,
    count: AtomicU32,
    save: bool,
    options: u32,
    kinds: Vec<(Vec<u16>, Vec<u16>)>,
    /// Whether the kinds have been given, which may be done once.
    kinds_set: bool,
    kind: u32,
    title: Vec<u16>,
    accept: Vec<u16>,
    name: Vec<u16>,
    extension: Vec<u16>,
    /// Where to begin, if the program said; and where to begin if it
    /// did not and the person has been nowhere yet.
    folder: Vec<u16>,
    default_folder: Vec<u16>,
    /// Who is told what happens, each with the number it was given.
    told: Vec<(u32, Object)>,
    next_cookie: u32,
    /// `Show` is running.
    showing: bool,
    /// What the picker last said it shows and has lit.
    folder_now: Vec<u16>,
    marked: Vec<u16>,
    /// What was chosen: while `OnFileOk` is asked, and after `Show`.
    results: Vec<Vec<u16>>,
    /// `Close` was called, or the window standing for the picker closed.
    closing: AtomicBool,
    close_with: i32,
    /// The window that stands for the picker while it is up.
    stand_in: Handle,
}

/// The object behind either of its interface pointers.
unsafe fn dialog<'a>(this: Object) -> &'a mut Dialog {
    unsafe {
        let table = *(this as *const *const c_void);
        let base = if table == &raw const WINDOW_TABLE as *const c_void { (this as *mut u8).sub(8) } else { this as *mut u8 };
        &mut *(base as *mut Dialog)
    }
}

/// A string for the caller to free with CoTaskMemFree.
fn given_away(text: &[u16]) -> *mut u16 {
    let at = unsafe { CoTaskMemAlloc((text.len() + 1) * 2) } as *mut u16;
    if !at.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), at, text.len());
            at.add(text.len()).write(0);
        }
    }
    at
}

/// A shell item for a path, as the interface asked for.
unsafe fn item_for(path: &[u16], out: *mut Object) -> i32 {
    let with_end: Vec<u16> = path.iter().copied().chain([0]).collect();
    unsafe { muninn_item(with_end.as_ptr(), out) }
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
        let path = text(at);
        CoTaskMemFree(at as *mut c_void);
        Some(path)
    }
}

// ---- IUnknown ------------------------------------------------------------

unsafe extern "system" fn query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        out.write_unaligned(core::ptr::null_mut());
        if iid.is_null() {
            return E_INVALIDARG;
        }
        let d = dialog(this);
        let iid = iid.read_unaligned();
        let main = [IID_IUNKNOWN, IID_IMODALWINDOW, IID_IFILEDIALOG, if d.save { IID_IFILESAVEDIALOG } else { IID_IFILEOPENDIALOG }];
        let at = if main.contains(&iid) {
            &raw mut d.main as Object
        } else if iid == IID_IOLEWINDOW {
            &raw mut d.window_table as Object
        } else {
            return E_NOINTERFACE;
        };
        d.count.fetch_add(1, Relaxed);
        out.write_unaligned(at);
    }
    S_OK
}

unsafe extern "system" fn add_ref(this: Object) -> u32 {
    unsafe { dialog(this) }.count.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn release(this: Object) -> u32 {
    let d = unsafe { dialog(this) };
    let left = d.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        let d = unsafe { Box::from_raw(d as *mut Dialog) };
        for (_, handler) in &d.told {
            unsafe { com::release(*handler) };
        }
    }
    left
}

// ---- IModalWindow ----------------------------------------------------------

/// Calls one of a listener's functions that take the dialog and nothing
/// else.
unsafe fn tell(handler: Object, index: usize, d: *mut Dialog) -> i32 {
    type Told = unsafe extern "system" fn(Object, Object) -> i32;
    unsafe { core::mem::transmute::<*const c_void, Told>(com::slot(handler, index))(handler, d as Object) }
}

/// Everyone listening, each held for as long as the list is.
unsafe fn listeners(d: *mut Dialog) -> Vec<Object> {
    unsafe {
        let all: Vec<Object> = (*d).told.iter().map(|t| t.1).collect();
        for &h in &all {
            com::add_ref(h);
        }
        all
    }
}

const ON_FILE_OK: usize = 3;
const ON_FOLDER_CHANGING: usize = 4;
const ON_FOLDER_CHANGE: usize = 5;
const ON_SELECTION_CHANGE: usize = 6;
const ON_TYPE_CHANGE: usize = 8;

extern "win64" fn stand_in_proc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    const WM_CLOSE: u32 = 0x0010;
    const GWLP_USERDATA: i32 = -21;
    unsafe {
        if message == WM_CLOSE {
            let d = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Dialog;
            if !d.is_null() {
                (*d).closing.store(true, Release);
            }
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

/// The window that stands for the picker: made hidden, and never shown.
unsafe fn stand_in(d: *mut Dialog, owner: Handle) -> Handle {
    const WS_POPUP: u32 = 0x8000_0000;
    const GWLP_USERDATA: i32 = -21;
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    let class_name: Vec<u16> = "MuninnPickerStandIn\0".encode_utf16().collect();
    unsafe {
        let instance = GetModuleHandleW(core::ptr::null());
        if !REGISTERED.swap(true, AcqRel) {
            let class = WndClassEx {
                size: size_of::<WndClassEx>() as u32,
                style: 0,
                proc_: stand_in_proc,
                extra_class: 0,
                extra_window: 0,
                instance,
                icon: core::ptr::null_mut(),
                cursor: core::ptr::null_mut(),
                background: core::ptr::null_mut(),
                menu_name: core::ptr::null(),
                class_name: class_name.as_ptr(),
                small_icon: core::ptr::null_mut(),
            };
            RegisterClassExW(&class);
        }
        let owner = if !owner.is_null() && IsWindow(owner) != 0 { owner } else { core::ptr::null_mut() };
        let window = CreateWindowExW(
            0, class_name.as_ptr(), class_name.as_ptr(), WS_POPUP, 0, 0, 0, 0, owner, core::ptr::null_mut(), instance,
            core::ptr::null_mut(),
        );
        if !window.is_null() {
            SetWindowLongPtrW(window, GWLP_USERDATA, d as isize);
        }
        window
    }
}

unsafe extern "system" fn show(this: Object, owner: Handle) -> i32 {
    let d: *mut Dialog = unsafe { dialog(this) };
    unsafe {
        if (*d).showing {
            return E_UNEXPECTED;
        }
        let options = (*d).options;
        let save = (*d).save;
        let folders = options & FOS_PICKFOLDERS != 0;
        let folder = if !(*d).folder.is_empty() {
            (*d).folder.clone()
        } else {
            let last = ofn::last_folder();
            if last.is_empty() { (*d).default_folder.clone() } else { last }
        };
        let asking = Ask {
            want: if folders {
                Want::Folder
            } else if save {
                Want::Save
            } else if options & FOS_ALLOWMULTISELECT != 0 {
                Want::OpenMany
            } else {
                Want::Open
            },
            title: (*d).title.clone(),
            accept: (*d).accept.clone(),
            folder,
            name: (*d).name.clone(),
            kinds: if folders { Vec::new() } else { (*d).kinds.clone() },
            kind_at: (*d).kind,
            extension: (*d).extension.clone(),
            must_file: options & FOS_FILEMUSTEXIST != 0,
            must_folder: options & (FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST) != 0,
            ask_replace: save && options & FOS_OVERWRITEPROMPT != 0,
            ask_create: !save && options & FOS_CREATEPROMPT != 0,
            hidden: options & FOS_FORCESHOWHIDDEN != 0,
            owner,
        };
        (*d).showing = true;
        (*d).results.clear();
        (*d).marked.clear();
        (*d).closing.store(false, Release);
        (*d).close_with = CANCELLED;
        (*d).stand_in = stand_in(d, owner);
        // Held for as long as it is shown, whatever a listener lets go.
        (*d).count.fetch_add(1, Relaxed);
        let ended = ask::run(&asking, &(*d).closing, &mut |heard| {
            let all = listeners(d);
            let mut say = Say::Nothing;
            match heard {
                Heard::Shown => {}
                Heard::Folder(folder) => {
                    (*d).folder_now = folder.to_vec();
                    let mut item = core::ptr::null_mut();
                    if item_for(folder, &mut item) >= 0 {
                        type Changing = unsafe extern "system" fn(Object, Object, Object) -> i32;
                        for &h in &all {
                            core::mem::transmute::<*const c_void, Changing>(com::slot(h, ON_FOLDER_CHANGING))(h, d as Object, item);
                        }
                        com::release(item);
                    }
                    for &h in &all {
                        tell(h, ON_FOLDER_CHANGE, d);
                    }
                }
                Heard::Kind(n) => {
                    (*d).kind = n;
                    for &h in &all {
                        tell(h, ON_TYPE_CHANGE, d);
                    }
                }
                Heard::Marked(path) => {
                    (*d).marked = path.to_vec();
                    for &h in &all {
                        tell(h, ON_SELECTION_CHANGE, d);
                    }
                }
                Heard::Chose(paths) => {
                    // A listener may look at the result while it is asked.
                    (*d).results = paths.to_vec();
                    say = Say::Yes;
                    for &h in &all {
                        let r = tell(h, ON_FILE_OK, d);
                        if r != S_OK && r != E_NOTIMPL {
                            (*d).results.clear();
                            say = Say::No(Vec::new());
                            break;
                        }
                    }
                }
            }
            for &h in &all {
                com::release(h);
            }
            say
        });
        (*d).showing = false;
        if !(*d).stand_in.is_null() {
            DestroyWindow((*d).stand_in);
            (*d).stand_in = core::ptr::null_mut();
        }
        if !(*d).folder_now.is_empty() {
            ofn::set_last_folder(&(*d).folder_now);
        }
        let result = match ended {
            Ended::Chosen(paths) => {
                if let Some(first) = paths.first() {
                    (*d).name = first[first.iter().rposition(|&c| c == SEPARATOR).map_or(0, |at| at + 1)..].to_vec();
                    if options & FOS_NOCHANGEDIR == 0 {
                        let dir: Vec<u16> = ofn::folder_of(first).iter().copied().chain([0]).collect();
                        SetCurrentDirectoryW(dir.as_ptr());
                    }
                }
                (*d).results = paths;
                S_OK
            }
            Ended::Nothing => {
                (*d).results.clear();
                (*d).close_with
            }
            Ended::Failed => {
                (*d).results.clear();
                E_FAIL
            }
        };
        release(d as Object);
        result
    }
}

// ---- IFileDialog -----------------------------------------------------------

/// COMDLG_FILTERSPEC.
#[repr(C)]
struct FilterSpec {
    name: *const u16,
    spec: *const u16,
}

unsafe extern "system" fn set_file_types(this: Object, count: u32, specs: *const FilterSpec) -> i32 {
    let d = unsafe { dialog(this) };
    if d.kinds_set {
        return E_UNEXPECTED;
    }
    if count == 0 || specs.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let spec = unsafe { &*specs.add(i) };
        d.kinds.push(unsafe { (text(spec.name), text(spec.spec)) });
    }
    d.kinds_set = true;
    S_OK
}

unsafe extern "system" fn set_file_type_index(this: Object, index: u32) -> i32 {
    unsafe { dialog(this) }.kind = index;
    S_OK
}

unsafe extern "system" fn get_file_type_index(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(dialog(this).kind) };
    S_OK
}

unsafe extern "system" fn advise(this: Object, handler: Object, cookie: *mut u32) -> i32 {
    if handler.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    let mut events = core::ptr::null_mut();
    let r = unsafe { com::query(handler, &IID_IFILEDIALOGEVENTS, &mut events) };
    if r < 0 || events.is_null() {
        return if r < 0 { r } else { E_NOINTERFACE };
    }
    d.next_cookie += 1;
    d.told.push((d.next_cookie, events));
    unsafe { cookie.write_unaligned(d.next_cookie) };
    S_OK
}

unsafe extern "system" fn unadvise(this: Object, cookie: u32) -> i32 {
    let d = unsafe { dialog(this) };
    match d.told.iter().position(|t| t.0 == cookie) {
        Some(at) => {
            let (_, handler) = d.told.remove(at);
            unsafe { com::release(handler) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

/// What must be true of the answer, and how it is asked for. One file
/// cannot be saved as several: a save dialog refuses
/// FOS_ALLOWMULTISELECT, and keeps the options it had.
unsafe extern "system" fn set_options(this: Object, options: u32) -> i32 {
    let d = unsafe { dialog(this) };
    if d.save && options & FOS_ALLOWMULTISELECT != 0 {
        return E_INVALIDARG;
    }
    d.options = options;
    S_OK
}

unsafe extern "system" fn get_options(this: Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(dialog(this).options) };
    S_OK
}

unsafe extern "system" fn set_default_folder(this: Object, item: Object) -> i32 {
    match unsafe { path_of(item) } {
        Some(path) => {
            unsafe { dialog(this) }.default_folder = path;
            S_OK
        }
        None => E_INVALIDARG,
    }
}

/// The folder to begin in. No item is taken too, as Windows takes it,
/// and means that none was said.
unsafe extern "system" fn set_folder(this: Object, item: Object) -> i32 {
    if item.is_null() {
        unsafe { dialog(this) }.folder.clear();
        return S_OK;
    }
    match unsafe { path_of(item) } {
        Some(path) => {
            unsafe { dialog(this) }.folder = path;
            S_OK
        }
        None => E_INVALIDARG,
    }
}

/// The folder shown, or the one that will be.
unsafe extern "system" fn get_folder(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    let folder = if !d.folder_now.is_empty() {
        d.folder_now.clone()
    } else if !d.folder.is_empty() {
        d.folder.clone()
    } else if !ofn::last_folder().is_empty() {
        ofn::last_folder()
    } else if !d.default_folder.is_empty() {
        d.default_folder.clone()
    } else {
        // Where Windows begins a program that has said nothing.
        let mut at = core::ptr::null_mut();
        if unsafe { SHGetKnownFolderPath(&FOLDERID_DOCUMENTS, 0x4000, core::ptr::null_mut(), &mut at) } < 0 {
            unsafe { out.write_unaligned(core::ptr::null_mut()) };
            return E_FAIL;
        }
        let path = unsafe { text(at) };
        unsafe { CoTaskMemFree(at as *mut c_void) };
        path
    };
    unsafe { item_for(&folder, out) }
}

/// What is lit in the picker: only while it is up.
unsafe extern "system" fn get_current_selection(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if !d.showing || d.marked.is_empty() {
        return E_FAIL;
    }
    unsafe { item_for(&d.marked, out) }
}

unsafe extern "system" fn set_file_name(this: Object, name: *const u16) -> i32 {
    unsafe { dialog(this).name = text(name) };
    S_OK
}

unsafe extern "system" fn get_file_name(this: Object, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    if d.name.is_empty() {
        unsafe { out.write_unaligned(core::ptr::null_mut()) };
        return E_FAIL;
    }
    let at = given_away(&d.name);
    unsafe { out.write_unaligned(at) };
    if at.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "system" fn set_title(this: Object, title: *const u16) -> i32 {
    unsafe { dialog(this).title = text(title) };
    S_OK
}

unsafe extern "system" fn set_ok_button_label(this: Object, label: *const u16) -> i32 {
    // An `&` in it marks the letter Alt presses, which the picker has
    // no such thing as.
    unsafe { dialog(this).accept = text(label).into_iter().filter(|&c| c != b'&' as u16).collect() };
    S_OK
}

/// The words beside the name box are the picker's own.
unsafe extern "system" fn set_file_name_label(_this: Object, _label: *const u16) -> i32 {
    S_OK
}

/// The first of what was chosen, once `Show` has said something was -
/// and while a listener is asked whether it will do.
unsafe extern "system" fn get_result(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    match d.results.first() {
        Some(path) => unsafe { item_for(path, out) },
        None => E_UNEXPECTED,
    }
}

/// A place of the program's own for the list down the side. The places
/// shown are the desktop's, the same for every program, so this one is
/// taken and not shown.
unsafe extern "system" fn add_place(_this: Object, item: Object, _where: i32) -> i32 {
    if item.is_null() { E_INVALIDARG } else { S_OK }
}

unsafe extern "system" fn set_default_extension(this: Object, extension: *const u16) -> i32 {
    let mut e = unsafe { text(extension) };
    if e.first() == Some(&(b'.' as u16)) {
        e.remove(0);
    }
    unsafe { dialog(this) }.extension = e;
    S_OK
}

/// Takes the dialog down from inside one of its own calls back, and
/// `Show` answers with what is given here.
unsafe extern "system" fn close(this: Object, with: i32) -> i32 {
    let d = unsafe { dialog(this) };
    d.close_with = with;
    d.closing.store(true, Release);
    S_OK
}

/// Windows keeps what a person did in a dialog - where they were, how
/// big it was - under a name the program gives. Here the last folder is
/// kept for the program as a whole, so there is nothing to file.
unsafe extern "system" fn set_client_guid(_this: Object, id: *const Guid) -> i32 {
    if id.is_null() { E_INVALIDARG } else { S_OK }
}

unsafe extern "system" fn clear_client_data(_this: Object) -> i32 {
    ofn::set_last_folder(&[]);
    S_OK
}

/// A filter that is the program's own code, asked about every item. Not
/// here: Windows itself no longer calls one.
unsafe extern "system" fn set_filter(_this: Object, _filter: Object) -> i32 {
    E_NOTIMPL
}

// ---- IFileOpenDialog ---------------------------------------------------------

unsafe fn items(paths: &[Vec<u16>], out: *mut Object) -> i32 {
    let mut all: Vec<Object> = Vec::new();
    let mut result = S_OK;
    for path in paths {
        let mut item = core::ptr::null_mut();
        result = unsafe { item_for(path, &mut item) };
        if result < 0 {
            break;
        }
        all.push(item);
    }
    if result >= 0 {
        result = unsafe { muninn_items(all.as_ptr(), all.len() as u32, out) };
    }
    for item in all {
        unsafe { com::release(item) };
    }
    result
}

unsafe extern "system" fn get_results(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if d.results.is_empty() {
        return E_FAIL;
    }
    unsafe { items(&d.results, out) }
}

/// What is lit, as a list; only while the picker is up.
unsafe extern "system" fn get_selected_items(this: Object, out: *mut Object) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = unsafe { dialog(this) };
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if !d.showing || d.marked.is_empty() {
        return E_FAIL;
    }
    unsafe { items(core::slice::from_ref(&d.marked), out) }
}

// ---- IFileSaveDialog ---------------------------------------------------------

/// A file that is being saved again: the dialog begins at it.
unsafe extern "system" fn set_save_as_item(this: Object, item: Object) -> i32 {
    let Some(path) = (unsafe { path_of(item) }) else { return E_INVALIDARG };
    let d = unsafe { dialog(this) };
    let name = path.iter().rposition(|&c| c == SEPARATOR).map_or(0, |at| at + 1);
    d.folder = ofn::folder_of(&path).to_vec();
    d.name = path[name..].to_vec();
    S_OK
}

/// A file's properties, asked of the person in the dialog and written
/// with the file. The picker asks for a name and nothing else.
unsafe extern "system" fn no_properties() -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn get_properties(_this: Object, out: *mut Object) -> i32 {
    if !out.is_null() {
        unsafe { out.write_unaligned(core::ptr::null_mut()) };
    }
    E_NOTIMPL
}

// ---- IOleWindow ----------------------------------------------------------------

/// The window that stands for the picker while it is up; none, and no
/// failure in that, while it is not - as Windows says of a dialog that
/// is not showing.
unsafe extern "system" fn get_window(this: Object, out: *mut Handle) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { out.write_unaligned(dialog(this).stand_in) };
    S_OK
}

unsafe extern "system" fn context_sensitive_help(_this: Object, _enter: i32) -> i32 {
    E_NOTIMPL
}

macro_rules! table {
    ($($f:expr),* $(,)?) => { Table([$($f as *const c_void),*]) };
}

static OPEN_TABLE: Table<29> = table![
    query, add_ref, release, show, set_file_types, set_file_type_index, get_file_type_index, advise, unadvise,
    set_options, get_options, set_default_folder, set_folder, get_folder, get_current_selection, set_file_name,
    get_file_name, set_title, set_ok_button_label, set_file_name_label, get_result, add_place,
    set_default_extension, close, set_client_guid, clear_client_data, set_filter, get_results, get_selected_items,
];

static SAVE_TABLE: Table<32> = table![
    query, add_ref, release, show, set_file_types, set_file_type_index, get_file_type_index, advise, unadvise,
    set_options, get_options, set_default_folder, set_folder, get_folder, get_current_selection, set_file_name,
    get_file_name, set_title, set_ok_button_label, set_file_name_label, get_result, add_place,
    set_default_extension, close, set_client_guid, clear_client_data, set_filter, set_save_as_item, no_properties,
    no_properties, get_properties, no_properties,
];

static WINDOW_TABLE: Table<5> = table![query, add_ref, release, get_window, context_sensitive_help];

fn new_dialog(save: bool) -> Object {
    Box::into_raw(Box::new(Dialog {
        main: if save { &raw const SAVE_TABLE as *const c_void } else { &raw const OPEN_TABLE as *const c_void },
        window_table: &raw const WINDOW_TABLE as *const c_void,
        count: AtomicU32::new(1),
        save,
        // What a dialog asks for when the program says nothing: a file
        // that is there, for opening; to be asked before one is
        // replaced, for saving; and the program's folder left alone.
        options: if save {
            FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR
        } else {
            FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR
        },
        kinds: Vec::new(),
        kinds_set: false,
        // None, until there are kinds to choose among: what Windows
        // says of a dialog that has been told of none.
        kind: 0,
        title: Vec::new(),
        accept: Vec::new(),
        name: Vec::new(),
        extension: Vec::new(),
        folder: Vec::new(),
        default_folder: Vec::new(),
        told: Vec::new(),
        next_cookie: 0,
        showing: false,
        folder_now: Vec::new(),
        marked: Vec::new(),
        results: Vec::new(),
        closing: AtomicBool::new(false),
        close_with: CANCELLED,
        stand_in: core::ptr::null_mut(),
    })) as Object
}

// ---- the classes -----------------------------------------------------------------

/// A class: one object that is always there, and makes dialogs.
#[repr(C)]
struct Factory {
    table: *const c_void,
    save: bool,
}
unsafe impl Sync for Factory {}

unsafe extern "system" fn factory_query(this: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        let iid = iid.read_unaligned();
        if iid != IID_IUNKNOWN && iid != IID_ICLASSFACTORY {
            out.write_unaligned(core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        out.write_unaligned(this);
    }
    S_OK
}

unsafe extern "system" fn factory_add_ref(_this: Object) -> u32 {
    2
}

unsafe extern "system" fn factory_release(_this: Object) -> u32 {
    1
}

unsafe extern "system" fn factory_create(this: Object, outer: Object, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        out.write_unaligned(core::ptr::null_mut());
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        let made = new_dialog((*(this as *const Factory)).save);
        let r = query(made, iid, out);
        release(made);
        r
    }
}

unsafe extern "system" fn factory_lock(_this: Object, _lock: i32) -> i32 {
    S_OK
}

static FACTORY_TABLE: Table<5> = table![factory_query, factory_add_ref, factory_release, factory_create, factory_lock];
static OPEN_FACTORY: Factory = Factory { table: &raw const FACTORY_TABLE as *const c_void, save: false };
static SAVE_FACTORY: Factory = Factory { table: &raw const FACTORY_TABLE as *const c_void, save: true };

/// The two classes this library has, for `CoCreateInstance`.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DllGetClassObject(class: *const Guid, iid: *const Guid, out: *mut Object) -> i32 {
    if out.is_null() || class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        out.write_unaligned(core::ptr::null_mut());
        let class = class.read_unaligned();
        let factory = if class == CLSID_FILE_OPEN_DIALOG {
            &raw const OPEN_FACTORY
        } else if class == CLSID_FILE_SAVE_DIALOG {
            &raw const SAVE_FACTORY
        } else {
            return CLASS_E_CLASSNOTAVAILABLE;
        };
        factory_query(factory as Object, iid, out)
    }
}
