//! shell32 beyond its folders: what a dropped list names, the places
//! below the desktop as items and as folders, the pictures there are
//! not, and starting a program by name.
//!
//! Everything but the last part also runs on Windows, where what is
//! asked is what the two have in common. Starting a program is only done
//! here: on Windows this asks for nothing that could start.

use core::ffi::c_void;
use core::mem::transmute;

use crate::common::{Guid, IID_IUNKNOWN, guid, ole, query, release, slot};
use crate::libs::no_writing;
use crate::shell::{Pointer, free, in_apartment};
use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DragQueryFileW(list: Pointer, index: u32, into: *mut u16, room: u32) -> u32;
    fn DragQueryFileA(list: Pointer, index: u32, into: *mut u8, room: u32) -> u32;
    fn DragFinish(list: Pointer);
    fn DllGetVersion(info: *mut [u32; 5]) -> u32;
    fn SHCreateItemFromParsingName(name: *const u16, context: Pointer, iid: *const Guid, out: *mut Pointer) -> u32;
    fn SHGetDesktopFolder(out: *mut Pointer) -> u32;
    fn SHGetSpecialFolderPathW(window: Pointer, into: *mut u16, csidl: i32, create: i32) -> i32;
    fn SHGetStockIconInfo(which: i32, wanted: u32, info: *mut u32) -> u32;
    fn ShellExecuteExW(what: *mut Execute) -> i32;
    fn ShellExecuteW(window: Pointer, verb: *const u16, file: *const u16, parameters: *const u16,
                     directory: *const u16, show: i32) -> usize;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> Pointer;
    fn GlobalLock(block: Pointer) -> *mut u8;
    fn GlobalUnlock(block: Pointer) -> i32;
    fn GetModuleFileNameW(module: Pointer, into: *mut u16, room: u32) -> u32;
    fn GetCommandLineW() -> *const u16;
    fn WaitForSingleObject(handle: Pointer, ms: u32) -> u32;
    fn GetExitCodeProcess(process: Pointer, code: *mut u32) -> i32;
    fn CloseHandle(handle: Pointer) -> i32;
}

const NULL: Pointer = core::ptr::null_mut();
const E_INVALIDARG: u32 = 0x8007_0057;
const E_NOINTERFACE: u32 = 0x8000_4002;
const NOT_FOUND: u32 = 0x8007_0002;

const IID_ISHELLITEM: Guid = guid(0x4382_6D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
const IID_ISHELLFOLDER: Guid = ole(0x0002_14E6);
const BHID_SFOBJECT: Guid = guid(0x3981_E224, 0xF559, 0x11D3, [0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5]);
const NOBODY: Guid = guid(0x1111_1111, 0, 0, [0; 8]);

/// SHELLEXECUTEINFOW.
#[repr(C)]
#[derive(Clone, Copy)]
struct Execute {
    size: u32,
    mask: u32,
    window: Pointer,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: usize,
    id_list: Pointer,
    class: *const u16,
    class_key: Pointer,
    hot_key: u32,
    icon: Pointer,
    process: Pointer,
}

/// The copy of this program that says it was started, by its exit code.
const CHILD: &[u16] = w!("/started-by-shell");
const CHILD_CODE: u32 = 37;

pub fn child() {
    let line = wide(unsafe { GetCommandLineW() });
    let word = &CHILD[..CHILD.len() - 1];
    if line.len() > word.len() && line[line.len() - word.len()..] == *word {
        unsafe { crate::ExitProcess(CHILD_CODE) }
    }
}

fn wide<'a>(at: *const u16) -> &'a [u16] {
    if at.is_null() {
        return &[];
    }
    let mut n = 0;
    unsafe {
        while at.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(at, n)
    }
}

pub fn run() {
    in_apartment(checks);
}

fn checks() {
    let mut v = [20u32, 0, 0, 0, 0];
    let r = unsafe { DllGetVersion(&mut v) };
    check_val(r == 0 && v[1..] == [10, 0, 10586, 2], b"DllGetVersion: 10.0.10586, as every Windows 11 says", r as u64);
    v[0] = 40;
    let r = unsafe { DllGetVersion(&mut v) };
    check_val(r == 0x8007_0057, b"in the longer form: E_INVALIDARG", r as u64);
    dropped();
    folders_and_icons();
    asked_by_a_browser();
    let mut own = [0u16; 300];
    let n = unsafe { GetModuleFileNameW(NULL, own.as_mut_ptr(), 300) } as usize;
    if check(n > 3 && n < 299 && own[1] == b':' as u16, b"this program has a path to ask about") {
        items(&own, n);
        folders(&own, n);
    }
    refused();
    if !no_writing() {
        started(&own);
    }
}

// ---- dropped files -------------------------------------------------------

unsafe fn list(wide: bool, names: &[u8]) -> Pointer {
    unsafe {
        let unit = if wide { 2 } else { 1 };
        let block = GlobalAlloc(0x42, 20 + names.len() * unit);
        let at = GlobalLock(block);
        (at as *mut u32).write_unaligned(20);
        (at.add(16) as *mut u32).write_unaligned(wide as u32);
        for (i, &b) in names.iter().enumerate() {
            at.add(20 + i * unit).write(b);
        }
        GlobalUnlock(block);
        block
    }
}

fn dropped() {
    section(b"shell32: the files a dropped list names");
    unsafe {
        for (is_wide, what) in [(true, b"a wide list: two files" as &[u8]), (false, b"an ANSI list: two files")] {
            let block = list(is_wide, b"C:\\ab\0D:\\cde\0\0");
            let mut into = [0x7Au16; 16];
            check(DragQueryFileW(block, u32::MAX, core::ptr::null_mut(), 0) == 2, what);
            check(DragQueryFileW(block, 1, into.as_mut_ptr(), 16) == 6 && wide_eq(into.as_ptr(), "D:\\cde") && into[7] == 0x7A,
                  b"  the second by name, and nothing written past it");
            check(DragQueryFileW(block, 0, core::ptr::null_mut(), 0) == 5 && DragQueryFileW(block, 0, into.as_mut_ptr(), 0) == 5,
                  b"  its length alone, without the zero");
            check(DragQueryFileW(block, 0, into.as_mut_ptr(), 3) == 2 && wide_eq(into.as_ptr(), "C:"),
                  b"  cut to the room there is");
            into[0] = 0x7A;
            check(DragQueryFileW(block, 2, into.as_mut_ptr(), 16) == 0 && into[0] == 0x7A, b"  no third");
            let mut narrow = [0x7Au8; 16];
            check(DragQueryFileA(block, 1, narrow.as_mut_ptr(), 16) == 6 && narrow[..8] == *b"D:\\cde\0z", b"  and as ANSI");
            DragFinish(block);
        }
        check(DragQueryFileW(NULL, u32::MAX, core::ptr::null_mut(), 0) == 0, b"no list has no files");
    }
}

// ---- folders by number, and pictures -------------------------------------

fn folders_and_icons() {
    section(b"shell32: SHGetSpecialFolderPathW and SHGetStockIconInfo");
    unsafe {
        let mut into = [0x7Au16; 260];
        check(SHGetSpecialFolderPathW(NULL, into.as_mut_ptr(), 0x1A, 0) == 1 && into[1] == b':' as u16
              && wide(into.as_ptr()).ends_with(&w!("\\AppData\\Roaming")[..16]), b"CSIDL_APPDATA is ...\\AppData\\Roaming");
        into[0] = 0x7A;
        check(SHGetSpecialFolderPathW(NULL, into.as_mut_ptr(), 0x7F, 0) == 0 && into[0] == 0x7A, b"a number that is no folder: FALSE, nothing written");
        check(SHGetSpecialFolderPathW(NULL, core::ptr::null_mut(), 0x1A, 0) == 0, b"nowhere to write: FALSE");
        let mut info = [0u32; 136];
        for (which, size, what) in [(181, 544, b"a picture past the last: E_INVALIDARG" as &[u8]), (-1, 544, b"and one before the first"),
                                    (77, 543, b"and a structure of another size")] {
            info[0] = size;
            let r = SHGetStockIconInfo(which, 0, info.as_mut_ptr());
            check_val(r == E_INVALIDARG, what, r as u64);
        }
        check(SHGetStockIconInfo(77, 0, core::ptr::null_mut()) == E_INVALIDARG, b"and none");
        if !no_writing() {
            info[0] = 544;
            let r = SHGetStockIconInfo(77, 0, info.as_mut_ptr());
            check_val(r == NOT_FOUND && info[2..].iter().all(|&x| x == 0), b"the shield: no such file, as there are no pictures", r as u64);
        }
    }
}

// ---- IShellItem ----------------------------------------------------------

#[derive(Clone, Copy)]
struct Item(Pointer);

impl Item {
    fn parse(name: *const u16) -> (u32, Item) {
        let mut out = 5 as Pointer;
        let r = unsafe { SHCreateItemFromParsingName(name, NULL, &IID_ISHELLITEM, &mut out) };
        (r, Item(out))
    }

    /// Whether a form of the name is this.
    fn called(self, form: u32, is: &[u16]) -> bool {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, u32, *mut *mut u16) -> u32 = transmute(slot(self.0, 5));
            let mut text = core::ptr::null_mut();
            let same = ask(self.0, form, &mut text) == 0 && wide(text) == is;
            free(text as Pointer);
            same
        }
    }

    fn attributes(self, asked: u32) -> (u32, u32) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, u32, *mut u32) -> u32 = transmute(slot(self.0, 6));
            let mut has = 9;
            (ask(self.0, asked, &mut has), has)
        }
    }

    fn parent(self) -> (u32, Item) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *mut Pointer) -> u32 = transmute(slot(self.0, 4));
            let mut out = 5 as Pointer;
            (ask(self.0, &mut out), Item(out))
        }
    }

    fn compare(self, other: Item) -> (u32, i32) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, Pointer, u32, *mut i32) -> u32 = transmute(slot(self.0, 7));
            let mut order = 99;
            (ask(self.0, other.0, 0, &mut order), order)
        }
    }

    fn behind(self, handler: &Guid, iid: &Guid) -> (u32, Pointer) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, Pointer, *const Guid, *const Guid, *mut Pointer) -> u32 =
                transmute(slot(self.0, 3));
            let mut out = 5 as Pointer;
            (ask(self.0, NULL, handler, iid, &mut out), out)
        }
    }
}

const NORMAL: u32 = 0;
const PARENT_RELATIVE_PARSING: u32 = 0x8001_8001;
const DESKTOP_ABSOLUTE_PARSING: u32 = 0x8002_8000;
const FILE_SYSTEM_PATH: u32 = 0x8005_8000;
const URL: u32 = 0x8006_8000;
const FILE_SYSTEM: u32 = 0x4000_0000;
const FOLDER: u32 = 0x2000_0000;

/// The older calls about item lists, a window's properties, and the
/// desktop's furniture, which Chromium's browser asks after.
fn asked_by_a_browser() {
    #[link(name = "shell32", kind = "raw-dylib")]
    unsafe extern "system" {
        #[link_ordinal(190)]
        fn ILCreateFromPathW(path: *const u16) -> *mut u8;
        #[link_ordinal(155)]
        fn ILFree(list: *mut u8);
        #[link_ordinal(680)]
        fn IsUserAnAdmin() -> i32;
        fn SHParseDisplayName(name: *const u16, context: Pointer, list: *mut *mut u8, asked: u32, has: *mut u32) -> u32;
        fn SHGetPathFromIDListW(list: *const u8, path: *mut u16) -> i32;
        fn SHGetSpecialFolderLocation(window: Pointer, csidl: i32, list: *mut *mut u8) -> u32;
        fn SHGetSpecialFolderPathW(window: Pointer, into: *mut u16, csidl: i32, create: i32) -> i32;
        fn SHQueryUserNotificationState(state: *mut u32) -> u32;
        fn SetCurrentProcessExplicitAppUserModelID(name: *const u16) -> u32;
        fn GetCurrentProcessExplicitAppUserModelID(name: *mut *mut u16) -> u32;
        fn SHGetPropertyStoreForWindow(window: Pointer, iid: *const Guid, out: *mut Pointer) -> u32;
        fn SHGetMalloc(out: *mut Pointer) -> u32;
        fn SHGetFileInfoW(path: *const u16, attributes: u32, info: *mut u8, size: u32, flags: u32) -> usize;
        fn Shell_NotifyIconW(message: u32, data: *const u8) -> i32;
    }
    #[link(name = "advapi32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CheckTokenMembership(token: Pointer, sid: *const u8, member: *mut i32) -> i32;
    }
    #[link(name = "user32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                           parent: Pointer, menu: Pointer, instance: Pointer, param: Pointer) -> Pointer;
        fn DestroyWindow(window: Pointer) -> i32;
    }
    const WINDOWS: i32 = 0x24;
    const E_INVALIDARG: u32 = 0x8007_0057;
    const IID_IPROPERTYSTORE: Guid = guid(0x886D_8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);
    let null = core::ptr::null_mut::<c_void>();
    section(b"shell32: what a browser asks");
    unsafe {
        let mut windows = [0u16; 260];
        SHGetSpecialFolderPathW(null, windows.as_mut_ptr(), WINDOWS, 0);
        let n = windows.iter().position(|&c| c == 0).unwrap_or(0);
        let same = |path: &[u16; 260]| {
            let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
            path[..=n].iter().zip(&windows[..=n]).all(|(&a, &b)| lower(a) == lower(b))
        };
        let list = ILCreateFromPathW(windows.as_ptr());
        let mut back = [0xAAu16; 260];
        let named = !list.is_null() && SHGetPathFromIDListW(list, back.as_mut_ptr()) == 1;
        check(n > 2 && named && same(&back), b"ILCreateFromPathW, by number 190, and SHGetPathFromIDListW back to the path");
        ILFree(list);
        check(ILCreateFromPathW(w!("C:\\no-such-folder-zz\\nothing").as_ptr()).is_null(), b"  no list for a path that names nothing");
        let (mut list, mut has) = (core::ptr::null_mut(), 0x2000_0000u32);
        let r = SHParseDisplayName(windows.as_ptr(), null, &mut list, 0x2000_0000, &mut has);
        let mut back = [0xAAu16; 260];
        check_val(r == 0 && !list.is_null() && has & 0x2000_0000 != 0 && SHGetPathFromIDListW(list, back.as_mut_ptr()) == 1 && same(&back),
                  b"SHParseDisplayName: the same list, and that it is a folder", r as u64);
        ILFree(list);
        let mut list = core::ptr::null_mut();
        let r = SHGetSpecialFolderLocation(null, WINDOWS, &mut list);
        let mut back = [0xAAu16; 260];
        check_val(r == 0 && !list.is_null() && SHGetPathFromIDListW(list, back.as_mut_ptr()) == 1 && same(&back),
                  b"SHGetSpecialFolderLocation: a numbered folder as a list", r as u64);
        ILFree(list);
        let mut list = core::ptr::null_mut();
        let r = SHGetSpecialFolderLocation(null, 0, &mut list);
        check_val(r == 0 && !list.is_null() && (list as *const u16).read_unaligned() == 0, b"  the desktop's is the list of nothing", r as u64);
        ILFree(list);

        // S-1-5-32-544.
        let administrators = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
        let mut member = 7;
        CheckTokenMembership(null, administrators.as_ptr(), &mut member);
        check_val(IsUserAnAdmin() == member, b"IsUserAnAdmin, by number 680, is what the token says of Administrators", member as u64);
        let mut state = 0;
        let r = [SHQueryUserNotificationState(&mut state), SHQueryUserNotificationState(core::ptr::null_mut())];
        check_val(r == [0, E_INVALIDARG] && (1..=7).contains(&state), b"SHQueryUserNotificationState", state as u64);

        let mut called = core::ptr::null_mut();
        let r = [SetCurrentProcessExplicitAppUserModelID(w!("Muninn.Apitest").as_ptr()),
                 GetCurrentProcessExplicitAppUserModelID(&mut called), SetCurrentProcessExplicitAppUserModelID(core::ptr::null())];
        check_val(r == [0, 0, E_INVALIDARG] && wide_eq(called, "Muninn.Apitest"),
                  b"SetCurrentProcessExplicitAppUserModelID: the program's name for itself, kept", r[1] as u64);
        free(called as Pointer);

        let window = CreateWindowExW(0, w!("STATIC").as_ptr(), w!("probe").as_ptr(), 0x8000_0000, 0, 0, 50, 50, null, null, null, null);
        let (mut store, mut other) = (null, 7 as Pointer);
        let r = [SHGetPropertyStoreForWindow(window, &IID_IPROPERTYSTORE, &mut store),
                 SHGetPropertyStoreForWindow(window, &guid(1, 2, 3, [4; 8]), &mut other),
                 SHGetPropertyStoreForWindow(null, &IID_IPROPERTYSTORE, &mut other)];
        check_val(r == [0, 0x8000_4002, E_INVALIDARG] && !store.is_null(),
                  b"SHGetPropertyStoreForWindow: a store for a window; E_NOINTERFACE; and none for no window", r[1] as u64);
        if !store.is_null() {
            release(store);
        }
        DestroyWindow(window);

        let mut malloc = null;
        let r = SHGetMalloc(&mut malloc);
        let ok = r == 0 && !malloc.is_null() && {
            let alloc: unsafe extern "system" fn(Pointer, usize) -> Pointer = transmute(slot(malloc, 3));
            let size: unsafe extern "system" fn(Pointer, Pointer) -> usize = transmute(slot(malloc, 6));
            let give_back: unsafe extern "system" fn(Pointer, Pointer) = transmute(slot(malloc, 5));
            let block = alloc(malloc, 40);
            let enough = !block.is_null() && size(malloc, block) >= 40;
            give_back(malloc, block);
            enough
        };
        check_val(ok, b"SHGetMalloc: the allocator, which allocates, measures and frees", r as u64);
        let mut info = [0u8; 700];
        check(SHGetFileInfoW(w!("C:\\no-such-folder-zz\\nothing.txt").as_ptr(), 0, info.as_mut_ptr(), 692, 0x100) == 0,
              b"SHGetFileInfoW of what is not there: nothing");
        let none = [0u8; 8];
        check(Shell_NotifyIconW(2, none.as_ptr()) == 0, b"Shell_NotifyIconW with a record of no size: FALSE");
    }
}

/// Where the last part of a path starts.
fn last_part(path: &[u16]) -> usize {
    path.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1)
}

/// `path` is this program's, `n` long, and a zero follows it.
fn items(path: &[u16; 300], n: usize) {
    section(b"shell32: items");
    unsafe {
        let (r, item) = Item::parse(path.as_ptr());
        if !check_val(r == 0, b"SHCreateItemFromParsingName: this program", r as u64) {
            return;
        }
        let name = last_part(&path[..n]);
        check(item.called(FILE_SYSTEM_PATH, &path[..n]) && item.called(DESKTOP_ABSOLUTE_PARSING, &path[..n]), b"its path");
        check(item.called(PARENT_RELATIVE_PARSING, &path[name..n]), b"its name");
        check(item.attributes(FILE_SYSTEM) == (0, FILE_SYSTEM), b"it is in the file system");
        check(item.attributes(FILE_SYSTEM | FOLDER) == (1, FILE_SYSTEM), b"and no folder, so not everything asked: S_FALSE");

        // Typed with the other case, it is the same file and has the
        // disk's spelling.
        let mut other = [0u16; 300];
        for i in 0..n {
            other[i] = match path[i] {
                c @ 0x41..=0x5A => c + 0x20,
                c @ 0x61..=0x7A => c - 0x20,
                c => c,
            };
        }
        let (r, again) = Item::parse(other.as_ptr());
        check(r == 0 && again.called(PARENT_RELATIVE_PARSING, &path[name..n]), b"in the other case it is still called what the disk calls it");
        check(r == 0 && item.compare(again) == (0, 0), b"Compare: the same");

        let (r, folder) = item.parent();
        let above = if name == 3 { 3 } else { name - 1 };
        check(r == 0 && folder.called(FILE_SYSTEM_PATH, &path[..above]), b"GetParent: its folder");
        check(folder.attributes(FILE_SYSTEM | FOLDER) == (0, FILE_SYSTEM | FOLDER), b"which is one");
        check(folder.compare(item) == (1, -1) && item.compare(folder) == (1, 1), b"Compare: a folder comes before what is in it");
        let (r, object) = folder.behind(&BHID_SFOBJECT, &IID_ISHELLFOLDER);
        if check_val(r == 0, b"BindToHandler: the folder's own object", r as u64) {
            release(object);
        }
        let r = item.behind(&BHID_SFOBJECT, &IID_ISHELLFOLDER);
        check_val(r == (0x8000_4005, NULL), b"a file has none: E_FAIL", r.0 as u64);
        let r = item.behind(&NOBODY, &IID_IUNKNOWN);
        check_val(r == (0x8004_01E5, NULL), b"and nothing for a handler nobody knows: MK_E_NOOBJECT", r.0 as u64);

        let mut out = 5 as Pointer;
        check(query(item.0, &NOBODY, &mut out) as u32 == E_NOINTERFACE && out.is_null(), b"an interface it does not have: E_NOINTERFACE");
        for i in [item, again, folder] {
            release(i.0);
        }

        let drive = [path[0], b':' as u16, b'\\' as u16, 0];
        let (r, item) = Item::parse(drive.as_ptr());
        check(r == 0 && item.called(FILE_SYSTEM_PATH, &drive[..3]) && item.called(PARENT_RELATIVE_PARSING, &drive[..2]),
              b"a drive is C:\\ by path and C: by name");
        let mut url = *w!("file:///C:/");
        url[8] = path[0];
        check(item.called(URL, &url[..11]), b"and file:///C:/ as an address");
        release(item.0);
        let (r, item) = Item::parse(url.as_ptr());
        check(r == 0 && item.called(FILE_SYSTEM_PATH, &drive[..3]), b"which names it too");
        if r == 0 {
            release(item.0);
        }

        let mut inside = [0u16; 310];
        inside[..n].copy_from_slice(&path[..n]);
        inside[n..n + 2].copy_from_slice(&w!("\\x")[..2]);
        let refusals: [(*const u16, u32, &[u8]); 9] = [
            (w!("C:\\no such folder\\x").as_ptr(), NOT_FOUND, b"a file that is not there: ERROR_FILE_NOT_FOUND"),
            (w!("no such file.txt").as_ptr(), NOT_FOUND, b"a name alone is not looked for in the current directory"),
            (w!("C:/").as_ptr(), E_INVALIDARG, b"/ is no separator: E_INVALIDARG"),
            (w!("C:\\.\\x").as_ptr(), E_INVALIDARG, b"nor is . a folder"),
            (w!("C:\\\\x").as_ptr(), E_INVALIDARG, b"nor nothing"),
            (w!("C:\\*").as_ptr(), E_INVALIDARG, b"nor * a name"),
            (w!("C:x").as_ptr(), E_INVALIDARG, b"nor C:x a full path"),
            (w!("\\\\?\\C:\\").as_ptr(), E_INVALIDARG, b"nor \\\\?\\C:\\"),
            (inside.as_ptr(), E_INVALIDARG, b"nor a file a folder"),
        ];
        for (name, why, what) in refusals {
            let (r, out) = Item::parse(name);
            check_val(r == why && out.0.is_null(), what, r as u64);
        }
        check(SHCreateItemFromParsingName(core::ptr::null(), NULL, &IID_ISHELLITEM, &mut out) == E_INVALIDARG, b"no name: E_INVALIDARG");
        check(SHCreateItemFromParsingName(drive.as_ptr(), NULL, &IID_ISHELLFOLDER, &mut out) == E_NOINTERFACE && out.is_null(),
              b"an item is no IShellFolder: E_NOINTERFACE");
    }
}

// ---- IShellFolder --------------------------------------------------------

/// STRRET.
#[repr(C)]
struct Text {
    form: u32,
    wide: *mut u16,
    room: [u64; 32],
}

#[derive(Clone, Copy)]
struct Folder(Pointer);

impl Folder {
    fn parse(self, name: *const u16, attributes: *mut u32) -> (u32, *mut u8) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, Pointer, Pointer, *const u16, *mut u32, *mut *mut u8, *mut u32) -> u32 =
                transmute(slot(self.0, 3));
            let mut list = 5 as *mut u8;
            (ask(self.0, NULL, NULL, name, core::ptr::null_mut(), &mut list, attributes), list)
        }
    }

    fn bind(self, list: *const u8, iid: &Guid) -> (u32, Pointer) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *const u8, Pointer, *const Guid, *mut Pointer) -> u32 =
                transmute(slot(self.0, 5));
            let mut out = 5 as Pointer;
            (ask(self.0, list, NULL, iid, &mut out), out)
        }
    }

    fn compare(self, a: *const u8, b: *const u8) -> u32 {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, isize, *const u8, *const u8) -> u32 = transmute(slot(self.0, 7));
            ask(self.0, 0, a, b)
        }
    }

    fn attributes(self, list: *const u8, asked: u32) -> (u32, u32) {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, u32, *const *const u8, *mut u32) -> u32 = transmute(slot(self.0, 9));
            let mut has = asked;
            let r = ask(self.0, 1, &list, &mut has);
            // Windows adds what it knows without being asked.
            (r, has & asked)
        }
    }

    fn called(self, list: *const u8, form: u32, is: &[u16]) -> bool {
        unsafe {
            let ask: unsafe extern "system" fn(Pointer, *const u8, u32, *mut Text) -> u32 = transmute(slot(self.0, 11));
            let mut text = Text { form: 9, wide: core::ptr::null_mut(), room: [0; 32] };
            if ask(self.0, list, form, &mut text) != 0 || text.form != 0 {
                return false;
            }
            let same = wide(text.wide) == is;
            free(text.wide as Pointer);
            same && text.room[31] == 0
        }
    }
}

const FOR_PARSING: u32 = 0x8000;
const IN_FOLDER: u32 = 1;

fn folders(path: &[u16; 300], n: usize) {
    section(b"shell32: folders and item lists");
    unsafe {
        let (mut desktop, mut again) = (NULL, NULL);
        if !check(SHGetDesktopFolder(&mut desktop) == 0 && !desktop.is_null(), b"SHGetDesktopFolder") {
            return;
        }
        check(SHGetDesktopFolder(&mut again) == 0 && again == desktop, b"it is always the same one");
        release(again);
        let desktop = Folder(desktop);

        let mut has = FILE_SYSTEM | FOLDER;
        let (r, file) = desktop.parse(path.as_ptr(), &mut has);
        // Windows adds what it knows without being asked.
        if !check_val(r == 0 && !file.is_null() && has & (FILE_SYSTEM | FOLDER) == FILE_SYSTEM, b"ParseDisplayName: this program, a file", r as u64) {
            return;
        }
        let name = last_part(&path[..n]);
        check(desktop.called(file, FOR_PARSING, &path[..n]) && desktop.called(file, FOR_PARSING | IN_FOLDER, &path[name..n]),
              b"GetDisplayNameOf: its path and its name");
        let r = desktop.bind(file, &IID_ISHELLFOLDER);
        check_val(r == (0x8000_4005, NULL), b"BindToObject: a file is no folder: E_FAIL", r.0 as u64);
        let r = desktop.bind(core::ptr::null(), &IID_ISHELLFOLDER);
        check_val(r == (E_INVALIDARG, NULL), b"and no list: E_INVALIDARG", r.0 as u64);

        let mut above = [0u16; 300];
        above[..name].copy_from_slice(&path[..name]);
        let (r, list) = desktop.parse(above.as_ptr(), core::ptr::null_mut());
        check(r == 0 && desktop.compare(file, file) == 0 && desktop.compare(list, file) == 0xFFFF && desktop.compare(file, list) == 1,
              b"CompareIDs: equal, less and greater");
        let (r, folder) = desktop.bind(list, &IID_ISHELLFOLDER);
        if check_val(r == 0, b"BindToObject: its folder", r as u64) {
            contents(Folder(folder), path, name, n);
            release(folder);
        }
        let r = desktop.bind(list, &NOBODY);
        check_val(r == (0x8000_4001, NULL), b"as something else: E_NOTIMPL", r.0 as u64);
        free(list as Pointer);
        free(file as Pointer);

        let (r, none) = desktop.parse(w!("C:\\no such folder\\x").as_ptr(), core::ptr::null_mut());
        check_val(r == NOT_FOUND && none.is_null(), b"ParseDisplayName: a file that is not there", r as u64);

        if !no_writing() {
            // A list nobody here made. Windows' own readers trust theirs.
            let forged: [&[u8]; 5] = [b"\x05\0Mn\x01\0C\0:\0\0\0", b"\x0A\0XX\x01\0C\0:\0\0\0", b"\x0A\0Mn\x02\0C\0:\0\0\0",
                                      b"\x0A\0Mn\x01\0C\0C\0\0\0", b"\x0A\0Mn\x01\0C\0:\0\x0C\0Mn\0\0a\0\\\0b\0\0\0"];
            let refused = forged.iter().filter(|list| desktop.attributes(list.as_ptr(), 0).0 == E_INVALIDARG).count();
            check_val(refused == forged.len(), b"item lists nobody here made: E_INVALIDARG (5)", refused as u64);
        }
        release(desktop.0);
    }
}

/// The folder this program is in: it lists the program, and takes its
/// name alone.
unsafe fn contents(folder: Folder, path: &[u16; 300], name: usize, n: usize) {
    const FILES: u32 = 0x40;
    unsafe {
        let (r, own) = folder.parse(path[name..].as_ptr(), core::ptr::null_mut());
        if !check_val(r == 0, b"  takes a name from there", r as u64) {
            return;
        }
        check(folder.called(own, FOR_PARSING, &path[..n]), b"  and knows the whole path");
        check(folder.attributes(own, FILE_SYSTEM | FOLDER) == (0, FILE_SYSTEM), b"  GetAttributesOf: the same as an item's");
        let r = folder.parse(path.as_ptr(), core::ptr::null_mut());
        check_val(r == (E_INVALIDARG, core::ptr::null_mut()), b"  a full path is not from there: E_INVALIDARG", r.0 as u64);

        let begin: unsafe extern "system" fn(Pointer, Pointer, u32, *mut Pointer) -> u32 = transmute(slot(folder.0, 4));
        let mut all = NULL;
        if check(begin(folder.0, NULL, FILES, &mut all) == 0 && !all.is_null(), b"  EnumObjects") {
            let next: unsafe extern "system" fn(Pointer, u32, *mut *mut u8, *mut u32) -> u32 = transmute(slot(all, 3));
            let reset: unsafe extern "system" fn(Pointer) -> u32 = transmute(slot(all, 5));
            let (mut found, mut files, mut only_files) = (0, 0, true);
            let mut got = 0;
            let mut one = core::ptr::null_mut();
            while next(all, 1, &mut one, &mut got) == 0 && got == 1 {
                found += (folder.compare(one, own) == 0) as u32;
                only_files &= folder.attributes(one, FOLDER).1 == 0;
                files += 1;
                free(one as Pointer);
            }
            check_val(found == 1 && files >= 1, b"  finds the program there, once", files);
            check(only_files, b"  among files, when files were asked for");
            check(got == 0 && one.is_null() && next(all, 1, &mut one, &mut got) == 1, b"  and then nothing: S_FALSE");
            check(reset(all) == 0 && next(all, 1, &mut one, core::ptr::null_mut()) == 0, b"  Reset begins again");
            free(one as Pointer);
            release(all);
        }
        free(own as Pointer);
    }
}

// ---- starting programs ---------------------------------------------------

const NOCLOSEPROCESS: u32 = 0x40;
/// SEE_MASK_FLAG_NO_UI: Windows asks nobody anything.
const NO_UI: u32 = 0x400;

fn ask(verb: *const u16, file: *const u16, parameters: *const u16) -> Execute {
    Execute {
        size: size_of::<Execute>() as u32, mask: NO_UI | NOCLOSEPROCESS, window: NULL, verb, file, parameters,
        directory: core::ptr::null(), show: 0, instance: 0x77, id_list: NULL, class: core::ptr::null(), class_key: NULL,
        hot_key: 0, icon: NULL, process: 0x88 as Pointer,
    }
}

/// What comes of it: the answer, the error, the old code, the process.
unsafe fn outcome(mut what: Execute) -> (i32, u32, usize, usize) {
    set_last_error(0);
    let r = unsafe { ShellExecuteExW(&mut what) };
    (r, last_error(), what.instance, what.process as usize)
}

/// Only names that are nowhere, so that nothing can start.
fn refused() {
    section(b"shell32: ShellExecuteExW");
    unsafe {
        let none = core::ptr::null();
        for (file, what) in [(w!("C:\\no such folder\\x.exe").as_ptr(), b"a program that is not there: ERROR_FILE_NOT_FOUND, 2" as &[u8]),
                             (w!("muninn no such program").as_ptr(), b"and a name that is nowhere on the path")] {
            let r = outcome(ask(none, file, none));
            check_val(r == (0, 2, 2, 0), what, r.1 as u64);
        }
        let mut wrong = ask(none, w!("C:\\no such folder\\x.exe").as_ptr(), none);
        wrong.size -= 1;
        let r = outcome(wrong);
        check_val(r == (0, 5, 5, 0x88), b"a structure of another size: ERROR_ACCESS_DENIED, 5, nothing else touched", r.1 as u64);
    }
}

/// On Muninn only.
fn started(own: &[u16; 300]) {
    unsafe {
        let none: *const u16 = core::ptr::null();
        let mut what = ask(none, own.as_ptr(), CHILD.as_ptr());
        let r = ShellExecuteExW(&mut what);
        if check_val(r != 0 && what.instance > 32 && !what.process.is_null(), b"this program again: started, with a process to wait for", last_error() as u64) {
            let mut code = 0;
            WaitForSingleObject(what.process, 20_000);
            GetExitCodeProcess(what.process, &mut code);
            check_val(code == CHILD_CODE, b"  with the parameters it was given", code as u64);
            CloseHandle(what.process);
        }
        // By its name alone, without .exe, as a prompt would.
        let path = wide(own.as_ptr());
        let name = last_part(path);
        let mut short = [0u16; 300];
        let n = path.len() - name - 4;
        short[..n].copy_from_slice(&path[name..name + n]);
        let mut folder = [0u16; 300];
        folder[..name].copy_from_slice(&path[..name]);
        let mut what = ask(w!("open").as_ptr(), short.as_ptr(), CHILD.as_ptr());
        what.directory = folder.as_ptr();
        what.mask = NO_UI;
        let r = outcome(what);
        check_val(r.0 != 0 && r.2 > 32 && r.3 == 0, b"by name, from its directory, without .exe; no process handed over unasked", r.1 as u64);
        let r = outcome(ask(w!("print").as_ptr(), own.as_ptr(), none));
        check_val(r == (0, 1155, 31, 0), b"a verb programs do not have: ERROR_NO_ASSOCIATION, 31", r.1 as u64);
        for (file, what) in [(w!("C:\\").as_ptr(), b"a folder: no program is chosen for it" as &[u8]),
                             (w!("https://example.com/").as_ptr(), b"nor for an address")] {
            let r = outcome(ask(none, file, none));
            check_val(r == (0, 1155, 31, 0), what, r.1 as u64);
        }
        let r = ShellExecuteW(NULL, none, w!("https://example.com/").as_ptr(), none, none, 1);
        check_val(r == 31, b"ShellExecuteW: 31 for the same", r as u64);
    }
}

const _: () = assert!(size_of::<Execute>() == 112 && size_of::<*const c_void>() == 8);
