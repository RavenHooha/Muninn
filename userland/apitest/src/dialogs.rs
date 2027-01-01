//! The file dialogs, as far as they can be asked without one coming up:
//! what `GetOpenFileName` refuses before it shows anything, and what the
//! `IFileOpenDialog` and `IFileSaveDialog` objects say of themselves
//! before `Show` - their interfaces, what they ask for when a program
//! says nothing, what comes back of what was set, and the answers to
//! calls made too early.
//!
//! Every value here is what Windows 11 answered on the build machine
//! (`apitest only dialogs nowrite`, run on a desktop of its own that is
//! never shown, in case one of these did bring a dialog up - none does).
//! What a dialog answers once a person has chosen is `PICKT.EXE`'s to
//! check, with the kernel playing the person.

use core::ffi::c_void;
use core::mem::transmute;

use crate::common::{Guid, IID_IUNKNOWN, guid, ole, query, release, slot};
use crate::shell::{free, in_apartment};
use crate::{check, check_val, section, w, wide_eq};

type Pointer = *mut c_void;

#[repr(C)]
struct OpenFileName {
    size: u32,
    owner: Pointer,
    instance: Pointer,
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
struct FilterSpec {
    name: *const u16,
    spec: *const u16,
}

#[link(name = "comdlg32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
    fn GetSaveFileNameW(ofn: *mut OpenFileName) -> i32;
    fn CommDlgExtendedError() -> u32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoCreateInstance(class: *const Guid, outer: Pointer, context: u32, iid: *const Guid, out: *mut Pointer) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(name: *const u16, context: Pointer, iid: *const Guid, out: *mut Pointer) -> i32;
    fn SHCreateShellItemArrayFromShellItem(item: Pointer, iid: *const Guid, out: *mut Pointer) -> i32;
}

const CLSID_FILE_OPEN_DIALOG: Guid = guid(0xDC1C_5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
const CLSID_FILE_SAVE_DIALOG: Guid = guid(0xC0B4_E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
const IID_IMODALWINDOW: Guid = guid(0xB4DB_1657, 0x70D7, 0x485E, [0x8E, 0x3E, 0x6F, 0xCB, 0x5A, 0x5C, 0x18, 0x02]);
const IID_IFILEDIALOG: Guid = guid(0x42F8_5136, 0xDB7E, 0x439C, [0x85, 0xF1, 0xE4, 0x07, 0x5D, 0x13, 0x5F, 0xC8]);
const IID_IFILEOPENDIALOG: Guid = guid(0xD57C_7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
const IID_IFILESAVEDIALOG: Guid = guid(0x84BC_CD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
const IID_IFILEDIALOGEVENTS: Guid = guid(0x9735_10DB, 0x7D7F, 0x452B, [0x89, 0x75, 0x74, 0xA8, 0x58, 0x28, 0xD3, 0x54]);
const IID_IOLEWINDOW: Guid = ole(0x114);
const IID_ISHELLITEM: Guid = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
const IID_ISHELLITEMARRAY: Guid = guid(0xB63E_A76D, 0x1F85, 0x456F, [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B]);

const S_OK: i32 = 0;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;

const SHOW: usize = 3;
const SET_FILE_TYPES: usize = 4;
const SET_FILE_TYPE_INDEX: usize = 5;
const GET_FILE_TYPE_INDEX: usize = 6;
const ADVISE: usize = 7;
const UNADVISE: usize = 8;
const SET_OPTIONS: usize = 9;
const GET_OPTIONS: usize = 10;
const SET_FOLDER: usize = 12;
const GET_FOLDER: usize = 13;
const GET_CURRENT_SELECTION: usize = 14;
const SET_FILE_NAME: usize = 15;
const GET_FILE_NAME: usize = 16;
const SET_TITLE: usize = 17;
const GET_RESULT: usize = 20;
const SET_DEFAULT_EXTENSION: usize = 22;
const CLOSE: usize = 23;
const GET_RESULTS: usize = 27;

unsafe fn call1(object: Pointer, index: usize, a: usize) -> i32 {
    type F = unsafe extern "system" fn(Pointer, usize) -> i32;
    unsafe { transmute::<*const c_void, F>(slot(object, index))(object, a) }
}

unsafe fn call2(object: Pointer, index: usize, a: usize, b: usize) -> i32 {
    type F = unsafe extern "system" fn(Pointer, usize, usize) -> i32;
    unsafe { transmute::<*const c_void, F>(slot(object, index))(object, a, b) }
}

fn has(object: Pointer, iid: &Guid) -> i32 {
    let mut out = core::ptr::null_mut();
    let r = unsafe { query(object, iid, &mut out) };
    if !out.is_null() {
        unsafe { release(out) };
    }
    r
}

/// A listener that does nothing, for `Advise`.
#[repr(C)]
struct Listener {
    table: *const [*const c_void; 10],
}

unsafe extern "system" fn l_query(this: Pointer, iid: *const Guid, out: *mut Pointer) -> i32 {
    unsafe {
        let iid = iid.read_unaligned();
        if iid == IID_IUNKNOWN || iid == IID_IFILEDIALOGEVENTS {
            out.write(this);
            return S_OK;
        }
        out.write(core::ptr::null_mut());
        E_NOINTERFACE
    }
}

unsafe extern "system" fn l_count(_this: Pointer) -> u32 {
    1
}

unsafe extern "system" fn l_nothing() -> i32 {
    S_OK
}

struct Table([*const c_void; 10]);
unsafe impl Sync for Table {}

static LISTENER: Table = Table([
    l_query as *const c_void,
    l_count as *const c_void,
    l_count as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
    l_nothing as *const c_void,
]);

fn old() {
    const CDERR_STRUCTSIZE: u32 = 1;
    unsafe {
        let mut file = [0u16; 260];
        let mut o: OpenFileName = core::mem::zeroed();
        o.file = file.as_mut_ptr();
        o.file_room = 260;
        let r = GetOpenFileNameW(&mut o);
        check_val(r == 0 && CommDlgExtendedError() == CDERR_STRUCTSIZE,
            b"GetOpenFileName with no size in its structure gives nothing, and says CDERR_STRUCTSIZE", CommDlgExtendedError() as u64);
        o.size = 76;
        let r = GetSaveFileNameW(&mut o);
        check_val(r == 0 && CommDlgExtendedError() == CDERR_STRUCTSIZE,
            b"GetSaveFileName with the 32-bit structure's size says the same", CommDlgExtendedError() as u64);
    }
}

/// Last of all here: were Windows ever to put its dialog up for this
/// instead of refusing, nothing after it would be asked.
fn bad_name() {
    const FNERR_INVALIDFILENAME: u32 = 0x3002;
    unsafe {
        let mut file = [0u16; 260];
        let mut o: OpenFileName = core::mem::zeroed();
        o.file = file.as_mut_ptr();
        o.file_room = 260;
        o.size = size_of::<OpenFileName>() as u32;
        for (to, from) in file.iter_mut().zip("a<b>c|d".encode_utf16()) {
            *to = from;
        }
        let r = GetOpenFileNameW(&mut o);
        check_val(r == 0 && CommDlgExtendedError() == FNERR_INVALIDFILENAME,
            b"a name to begin with that no file can have: nothing, and FNERR_INVALIDFILENAME", CommDlgExtendedError() as u64);
    }
}

fn object(save: bool) {
    unsafe {
        let mut d: Pointer = core::ptr::null_mut();
        let (class, iid, other) = if save {
            (&CLSID_FILE_SAVE_DIALOG, &IID_IFILESAVEDIALOG, &IID_IFILEOPENDIALOG)
        } else {
            (&CLSID_FILE_OPEN_DIALOG, &IID_IFILEOPENDIALOG, &IID_IFILESAVEDIALOG)
        };
        let r = CoCreateInstance(class, core::ptr::null_mut(), 1, iid, &mut d);
        if !check_val(r == S_OK && !d.is_null(), b"the class makes a dialog object", r as u32 as u64) {
            return;
        }
        check(has(d, &IID_IUNKNOWN) == S_OK && has(d, &IID_IMODALWINDOW) == S_OK && has(d, &IID_IFILEDIALOG) == S_OK,
            b"which is an IModalWindow and an IFileDialog");
        check_val(has(d, other) == E_NOINTERFACE, b"and not the other kind of dialog", has(d, other) as u32 as u64);
        check_val(has(d, &IID_IOLEWINDOW) == S_OK, b"it has a window to ask for (IOleWindow)", has(d, &IID_IOLEWINDOW) as u32 as u64);

        let mut options = 77u32;
        let r = call1(d, GET_OPTIONS, &raw mut options as usize);
        let wanted = if save { 0x880A } else { 0x1808 };
        check_val(r == S_OK && options == wanted,
            if save { b"a save dialog begins asking before it replaces, for a folder that is there, the program's folder left alone" as &[u8] }
            else { b"an open dialog begins asking for a file and a folder that are there, the program's folder left alone" },
            options as u64);

        let mut kind = 77u32;
        let r = call1(d, GET_FILE_TYPE_INDEX, &raw mut kind as usize);
        check_val(r == S_OK && kind == 0, b"no kind of file is chosen before any are named", (r as u32 as u64) << 32 | kind as u64);
        let r = call2(d, SET_FILE_TYPES, 0, 0);
        check_val(r == E_INVALIDARG, b"no kinds of file at all is E_INVALIDARG", r as u32 as u64);
        let specs = [
            FilterSpec { name: w!("Text").as_ptr(), spec: w!("*.txt").as_ptr() },
            FilterSpec { name: w!("Everything").as_ptr(), spec: w!("*.*").as_ptr() },
        ];
        let r = call2(d, SET_FILE_TYPES, 2, specs.as_ptr() as usize);
        check_val(r == S_OK, b"two kinds are taken", r as u32 as u64);
        let r = call2(d, SET_FILE_TYPES, 2, specs.as_ptr() as usize);
        check_val(r == E_UNEXPECTED, b"and may be given once: E_UNEXPECTED the second time", r as u32 as u64);
        let r = call1(d, SET_FILE_TYPE_INDEX, 2);
        let r2 = call1(d, GET_FILE_TYPE_INDEX, &raw mut kind as usize);
        check_val(r == S_OK && r2 == S_OK && kind == 2, b"the second kind chosen is the kind chosen", kind as u64);

        let mut name: *mut u16 = 77 as *mut u16;
        let r = call1(d, GET_FILE_NAME, &raw mut name as usize);
        check_val(r == E_FAIL && name.is_null(), b"there is no name before one is given: E_FAIL", r as u32 as u64);
        let r = call1(d, SET_FILE_NAME, w!("notes.txt").as_ptr() as usize);
        check_val(r == S_OK, b"a name is taken", r as u32 as u64);
        let mut name: *mut u16 = core::ptr::null_mut();
        let r = call1(d, GET_FILE_NAME, &raw mut name as usize);
        check_val(r == S_OK && wide_eq(name, "notes.txt"), b"and comes back", r as u32 as u64);
        if r == S_OK {
            free(name as Pointer);
        }
        check(call1(d, SET_TITLE, w!("A title").as_ptr() as usize) == S_OK
            && call1(d, SET_DEFAULT_EXTENSION, w!("txt").as_ptr() as usize) == S_OK,
            b"a title and a default extension are taken");

        let mut item: Pointer = 77 as Pointer;
        let r = call1(d, GET_RESULT, &raw mut item as usize);
        check_val(r == E_UNEXPECTED, b"there is no result before Show: E_UNEXPECTED", r as u32 as u64);
        if !save {
            let mut list: Pointer = 77 as Pointer;
            let r = call1(d, GET_RESULTS, &raw mut list as usize);
            check_val(r == E_FAIL, b"nor results: E_FAIL", r as u32 as u64);
        }
        let mut item: Pointer = 77 as Pointer;
        let r = call1(d, GET_CURRENT_SELECTION, &raw mut item as usize);
        check_val(r == E_FAIL, b"and nothing is selected in a dialog that is not up: E_FAIL", r as u32 as u64);

        // The folder set is the folder that will be shown.
        let mut root: Pointer = core::ptr::null_mut();
        let r = SHCreateItemFromParsingName(w!("C:\\").as_ptr(), core::ptr::null_mut(), &IID_ISHELLITEM, &mut root);
        if check_val(r == S_OK && !root.is_null(), b"the root of C: is a shell item", r as u32 as u64) {
            let r = call1(d, SET_FOLDER, root as usize);
            check_val(r == S_OK, b"which the dialog takes as its folder", r as u32 as u64);
            let mut folder: Pointer = core::ptr::null_mut();
            let r = call1(d, GET_FOLDER, &raw mut folder as usize);
            if check_val(r == S_OK && !folder.is_null(), b"and gives back as the folder it will show", r as u32 as u64) {
                let mut path: *mut u16 = core::ptr::null_mut();
                call2(folder, 5, 0x8005_8000, &raw mut path as usize);
                check(wide_eq(path, "C:\\"), b"by the same path");
                free(path as Pointer);
                release(folder);
            }
            release(root);
        }
        let r = call1(d, SET_FOLDER, 0);
        check_val(r == S_OK, b"no item for a folder is taken too, and means none was said", r as u32 as u64);

        let mut cookie = 0u32;
        let r = call2(d, ADVISE, 0, &raw mut cookie as usize);
        check_val(r == E_INVALIDARG, b"nobody to tell is E_INVALIDARG", r as u32 as u64);
        let listener = Listener { table: &LISTENER.0 };
        let r = call2(d, ADVISE, &raw const listener as usize, &raw mut cookie as usize);
        check_val(r == S_OK && cookie != 0, b"a listener is taken, and given a number", r as u32 as u64);
        let r = call1(d, UNADVISE, cookie as usize);
        check_val(r == S_OK, b"and let go by it", r as u32 as u64);
        // (Let go a second time, Windows' dialog faults. Nothing is asked
        // of that.)

        let mut window_of: Pointer = core::ptr::null_mut();
        if query(d, &IID_IOLEWINDOW, &mut window_of) == S_OK {
            let mut window: Pointer = 77 as Pointer;
            let r = call1(window_of, 3, &raw mut window as usize);
            check_val(r == S_OK && window.is_null(), b"a dialog that is not up has no window, and says so without failing",
                (r as u32 as u64) << 32 | window as usize as u32 as u64);
            release(window_of);
        }
        let r = call1(d, CLOSE, 0);
        check_val(r == S_OK, b"closing one that is not up is taken", r as u32 as u64);
        // FOS_ALLOWMULTISELECT: several files may be opened, and one
        // file cannot be saved as several.
        let r = call1(d, SET_OPTIONS, (wanted | 0x200) as usize);
        let mut options = 0u32;
        call1(d, GET_OPTIONS, &raw mut options as usize);
        if save {
            check_val(r == E_INVALIDARG && options == wanted,
                b"a save dialog will not have several files chosen: E_INVALIDARG, and its options as they were",
                (r as u32 as u64) << 32 | options as u64);
        } else {
            check_val(r == S_OK && options == wanted | 0x200, b"options set are the options had", options as u64);
        }
        let _ = SHOW;
        release(d);
    }
}

fn lists() {
    unsafe {
        let mut root: Pointer = core::ptr::null_mut();
        if SHCreateItemFromParsingName(w!("C:\\").as_ptr(), core::ptr::null_mut(), &IID_ISHELLITEM, &mut root) != S_OK {
            check(false, b"the root of C: is a shell item");
            return;
        }
        let mut list: Pointer = core::ptr::null_mut();
        let r = SHCreateShellItemArrayFromShellItem(root, &IID_ISHELLITEMARRAY, &mut list);
        if check_val(r == S_OK && !list.is_null(), b"one item makes a list of items", r as u32 as u64) {
            let mut n = 77u32;
            let r = call1(list, 7, &raw mut n as usize);
            check_val(r == S_OK && n == 1, b"of one", n as u64);
            let mut item: Pointer = core::ptr::null_mut();
            let r = call2(list, 8, 0, &raw mut item as usize);
            if check_val(r == S_OK && !item.is_null(), b"whose first is an item", r as u32 as u64) {
                let mut path: *mut u16 = core::ptr::null_mut();
                call2(item, 5, 0x8005_8000, &raw mut path as usize);
                check(wide_eq(path, "C:\\"), b"with the path it was made from");
                free(path as Pointer);
                release(item);
            }
            let mut item: Pointer = 77 as Pointer;
            let r = call2(list, 8, 1, &raw mut item as usize);
            check_val(r == E_FAIL, b"and whose second is not there: E_FAIL", r as u32 as u64);
            // SFGAO_FOLDER of every item (SIATTRIBFLAGS_AND).
            type Attributes = unsafe extern "system" fn(Pointer, u32, u32, *mut u32) -> i32;
            let mut has = 0u32;
            let r = transmute::<*const c_void, Attributes>(slot(list, 6))(list, 1, 0x2000_0000, &mut has);
            check_val(r == S_OK && has == 0x2000_0000, b"every item of it is a folder", (r as u32 as u64) << 32 | has as u64);
            release(list);
        }
        release(root);
    }
}

pub fn run() {
    section(b"the file dialogs, before anything is shown");
    old();
    in_apartment(|| {
        object(false);
        object(true);
        lists();
    });
    bad_name();
}
