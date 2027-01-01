//! `GetOpenFileName` and `GetSaveFileName`: the older way of asking, one
//! structure in and the same structure out.
//!
//! What a program says in an `OPENFILENAME` is said to the picker, and
//! what the person chose is put back the way Windows puts it: the path
//! in the program's buffer, where in it the name and the extension
//! begin, the name alone if that was asked for, which filter was chosen,
//! and for several files the folder and then each name, every one ended
//! by a zero and the list by another.
//!
//! What is not here, because it is Windows' own dialog made to order and
//! this is not that dialog: a hook procedure and a dialog template of the
//! program's (`OFN_ENABLEHOOK`, `OFN_ENABLETEMPLATE` - neither is called
//! or shown), a Help button, the "open as read-only" box (`OFN_READONLY`
//! comes back clear: nobody ticked it), and a filter the person types
//! kept in `lpstrCustomFilter`.

use crate::ask::{self, Ask, Ended, Handle, Heard, Say, Want};
use crate::error::{set_extended, CDERR_DIALOGFAILURE, CDERR_INITIALIZATION, CDERR_STRUCTSIZE, FNERR_BUFFERTOOSMALL, FNERR_INVALIDFILENAME};
use crate::sync::Lock;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::AtomicBool;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn SetCurrentDirectoryW(path: *const u16) -> i32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, from: *const u16, n: i32, to: *mut u8, room: i32, default: *const u8,
        used_default: *mut i32,
    ) -> i32;
}

/// OPENFILENAMEW, and OPENFILENAMEA with the other kind of string.
#[repr(C)]
pub struct OpenFileName {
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

const _: () = assert!(size_of::<OpenFileName>() == 152);
/// The structure as Windows NT 4 had it, which is still taken.
const SIZE_VERSION_400: u32 = 136;

const OFN_READONLY: u32 = 0x1;
const OFN_OVERWRITEPROMPT: u32 = 0x2;
const OFN_NOCHANGEDIR: u32 = 0x8;
const OFN_ALLOWMULTISELECT: u32 = 0x200;
const OFN_EXTENSIONDIFFERENT: u32 = 0x400;
const OFN_PATHMUSTEXIST: u32 = 0x800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const OFN_CREATEPROMPT: u32 = 0x2000;
const OFN_FORCESHOWHIDDEN: u32 = 0x1000_0000;

const SEPARATOR: u16 = b'\\' as u16;
const MAX_PATH: usize = 260;

/// The folder the person was last in, in this program: where the next
/// dialog begins when the program names no folder, as on Windows.
static LAST_FOLDER: Lock<Vec<u16>> = Lock::new(Vec::new());

pub fn last_folder() -> Vec<u16> {
    LAST_FOLDER.with(|l| l.clone())
}

pub fn set_last_folder(folder: &[u16]) {
    LAST_FOLDER.with(|l| *l = folder.to_vec());
}

/// A string of the caller's, up to its zero; null is empty.
pub unsafe fn text(at: *const u16) -> Vec<u16> {
    let mut out = Vec::new();
    if !at.is_null() {
        let mut i = 0;
        while i < 0x8000 {
            let c = unsafe { at.add(i).read_unaligned() };
            if c == 0 {
                break;
            }
            out.push(c);
            i += 1;
        }
    }
    out
}

/// A filter as the structure has it: the words, a zero, the patterns, a
/// zero, and so on to an empty string.
unsafe fn kinds(at: *const u16) -> Vec<(Vec<u16>, Vec<u16>)> {
    let mut all = Vec::new();
    if at.is_null() {
        return all;
    }
    let mut at = at;
    // No program has a thousand kinds of file.
    while all.len() < 1000 {
        let words = unsafe { text(at) };
        if words.is_empty() {
            break;
        }
        at = unsafe { at.add(words.len() + 1) };
        let patterns = unsafe { text(at) };
        at = unsafe { at.add(patterns.len() + 1) };
        all.push((words, patterns));
    }
    all
}

fn is_folder(path: &[u16]) -> bool {
    let with_end: Vec<u16> = path.iter().copied().chain([0]).collect();
    let a = unsafe { GetFileAttributesW(with_end.as_ptr()) };
    a != u32::MAX && a & 0x10 != 0
}

/// Whether text could be a file's name or path: none of the letters no
/// name may have.
fn nameable(name: &[u16]) -> bool {
    !name.iter().enumerate().any(|(i, &c)| {
        c < 0x20 || (c < 0x80 && b"<>\"|".contains(&(c as u8))) || (c == b':' as u16 && i != 1)
    })
}

/// Where in a path its name begins, and where the name's extension does:
/// after its last dot, or 0 for a name with none - as the structure
/// says them.
fn offsets(path: &[u16]) -> (u16, u16) {
    let name = path.iter().rposition(|&c| c == SEPARATOR || c == b':' as u16).map_or(0, |at| at + 1);
    let extension = path[name..].iter().rposition(|&c| c == b'.' as u16).map_or(0, |dot| name + dot + 1);
    (name as u16, extension as u16)
}

unsafe fn open_or_save(ofn: *mut OpenFileName, save: bool) -> i32 {
    set_extended(0);
    if ofn.is_null() {
        set_extended(CDERR_INITIALIZATION);
        return 0;
    }
    let o = unsafe { &mut *ofn };
    if o.size != size_of::<OpenFileName>() as u32 && o.size != SIZE_VERSION_400 {
        set_extended(CDERR_STRUCTSIZE);
        return 0;
    }
    let flags = o.flags;
    let many = !save && flags & OFN_ALLOWMULTISELECT != 0;
    let given = if o.file.is_null() || o.file_room == 0 { Vec::new() } else { unsafe { text(o.file) } };
    if !nameable(&given) {
        set_extended(FNERR_INVALIDFILENAME);
        return 0;
    }
    // Where to begin: the folder of the name given, if it has one that
    // is there; else the folder named; else where the person last was.
    let (given_folder, given_name) = match given.iter().rposition(|&c| c == SEPARATOR || c == b'/' as u16) {
        // A root keeps its `\`: `\name` is in `\`, `C:\name` in `C:\`.
        Some(at) if at == 0 || (at == 2 && given[1] == b':' as u16) => (given[..=at].to_vec(), given[at + 1..].to_vec()),
        Some(at) => (given[..at].to_vec(), given[at + 1..].to_vec()),
        None => (Vec::new(), given.clone()),
    };
    let initial = unsafe { text(o.initial_dir) };
    let folder = if !given_folder.is_empty() && is_folder(&given_folder) {
        given_folder
    } else if !initial.is_empty() && is_folder(&initial) {
        initial
    } else {
        last_folder()
    };
    let default_extension = unsafe { text(o.default_extension) };
    let asking = Ask {
        want: if save { Want::Save } else if many { Want::OpenMany } else { Want::Open },
        title: unsafe { text(o.title) },
        accept: Vec::new(),
        folder,
        name: given_name,
        kinds: unsafe { kinds(o.filter) },
        kind_at: o.filter_index,
        extension: default_extension.clone(),
        must_file: flags & OFN_FILEMUSTEXIST != 0,
        must_folder: flags & (OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST) != 0,
        ask_replace: save && flags & OFN_OVERWRITEPROMPT != 0,
        ask_create: !save && flags & OFN_CREATEPROMPT != 0,
        hidden: flags & OFN_FORCESHOWHIDDEN != 0,
        owner: o.owner,
    };
    let mut kind = o.filter_index.max(1);
    let mut shown_folder = Vec::new();
    let mut too_small = 0usize;
    let room = if o.file.is_null() { 0 } else { o.file_room as usize };
    let ended = ask::run(&asking, &AtomicBool::new(false), &mut |heard| {
        match heard {
            Heard::Kind(n) => kind = n,
            Heard::Folder(f) => shown_folder = f.to_vec(),
            Heard::Chose(paths) => {
                // What does not fit the program's buffer is not an
                // answer. Windows ends the dialog and says how much room
                // there would have to be; so does this.
                let need = answer(paths).len();
                if !o.file.is_null() && need > room {
                    too_small = need;
                    return Say::Close;
                }
                return Say::Yes;
            }
            _ => {}
        }
        Say::Nothing
    });
    if !shown_folder.is_empty() {
        set_last_folder(&shown_folder);
    }
    if too_small != 0 {
        set_extended(FNERR_BUFFERTOOSMALL);
        // The room it would take, in the buffer's first two bytes.
        if room >= 1 {
            unsafe { o.file.write_unaligned(too_small.min(0xFFFF) as u16) };
        }
        return 0;
    }
    let paths = match ended {
        Ended::Chosen(paths) => paths,
        Ended::Nothing => return 0,
        Ended::Failed => {
            set_extended(CDERR_DIALOGFAILURE);
            return 0;
        }
    };
    let out = answer(&paths);
    let first = &paths[0];
    let (name_at, extension_at) = if paths.len() > 1 {
        // The folder, then the names: the first name is after the folder.
        (out.iter().position(|&c| c == 0).map_or(0, |z| z + 1) as u16, 0)
    } else {
        offsets(first)
    };
    unsafe {
        if !o.file.is_null() {
            core::ptr::copy_nonoverlapping(out.as_ptr(), o.file, out.len());
        }
        if !o.file_title.is_null() && o.file_title_room != 0 && paths.len() == 1 {
            let name = &first[name_at as usize..];
            if name.len() < o.file_title_room as usize {
                core::ptr::copy_nonoverlapping(name.as_ptr(), o.file_title, name.len());
                o.file_title.add(name.len()).write_unaligned(0);
            }
        }
    }
    o.file_offset = name_at;
    o.file_extension = extension_at;
    if !asking.kinds.is_empty() {
        o.filter_index = kind;
    }
    // Nobody ticked "read only", and the extension is said to differ
    // from the program's when it has one and the name has another.
    let mut after = flags & !(OFN_READONLY | OFN_EXTENSIONDIFFERENT);
    if !o.default_extension.is_null() && paths.len() == 1 {
        let has: &[u16] = if extension_at == 0 { &[] } else { &first[extension_at as usize..] };
        let same = has.len() == default_extension.len()
            && has.iter().zip(&default_extension).all(|(&a, &b)| lower(a) == lower(b));
        if !same {
            after |= OFN_EXTENSIONDIFFERENT;
        }
    }
    o.flags = after;
    if flags & OFN_NOCHANGEDIR == 0 {
        // The folder chosen from is the program's current one now, as
        // Windows leaves it.
        let dir: Vec<u16> = folder_of(first).iter().copied().chain([0]).collect();
        unsafe { SetCurrentDirectoryW(dir.as_ptr()) };
    }
    1
}

fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}

/// The folder a path is in, `C:\` for what is in the root.
pub fn folder_of(path: &[u16]) -> &[u16] {
    match path.iter().rposition(|&c| c == SEPARATOR) {
        Some(at) if at <= 2 => &path[..at + 1],
        Some(at) => &path[..at],
        None => path,
    }
}

/// What goes in the program's buffer, with every zero: one path; or for
/// several the folder, then each name, and a zero after the last.
fn answer(paths: &[Vec<u16>]) -> Vec<u16> {
    let mut out = Vec::new();
    match paths {
        [] => out.push(0),
        [one] => {
            out.extend_from_slice(one);
            out.push(0);
        }
        many => {
            out.extend_from_slice(folder_of(&many[0]));
            out.push(0);
            for path in many {
                let name = path.iter().rposition(|&c| c == SEPARATOR).map_or(0, |at| at + 1);
                out.extend_from_slice(&path[name..]);
                out.push(0);
            }
            out.push(0);
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32 {
    unsafe { open_or_save(ofn, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSaveFileNameW(ofn: *mut OpenFileName) -> i32 {
    unsafe { open_or_save(ofn, true) }
}

// ---- the same, for a program whose strings are in the ANSI code page ----

const CP_ACP: u32 = 0;

/// ANSI text as wide: `n` bytes of it, zeros and all.
unsafe fn widened(at: *const u8, n: usize) -> Vec<u16> {
    if at.is_null() || n == 0 {
        return Vec::new();
    }
    let mut out = alloc::vec![0u16; n];
    let made = unsafe { MultiByteToWideChar(CP_ACP, 0, at, n as i32, out.as_mut_ptr(), n as i32) };
    out.truncate(made.max(0) as usize);
    out
}

/// How many bytes a string runs to, with its zero; with `twice`, to the
/// two zeros a list of strings ends with.
unsafe fn narrow_len(at: *const u8, twice: bool) -> usize {
    if at.is_null() {
        return 0;
    }
    let mut n = 0;
    unsafe {
        while n < 0x1_0000 {
            if *at.add(n) == 0 && (!twice || *at.add(n + 1) == 0) {
                return n + 1 + twice as usize;
            }
            n += 1;
        }
    }
    n
}

fn narrowed(wide: &[u16]) -> Vec<u8> {
    if wide.is_empty() {
        return Vec::new();
    }
    let mut out = alloc::vec![0u8; wide.len() * 3];
    let made = unsafe {
        WideCharToMultiByte(
            CP_ACP, 0, wide.as_ptr(), wide.len() as i32, out.as_mut_ptr(), out.len() as i32, core::ptr::null(),
            core::ptr::null_mut(),
        )
    };
    out.truncate(made.max(0) as usize);
    out
}

/// The wide call, with every string widened on the way in and what came
/// back narrowed on the way out. The structures are the same but for
/// their strings.
unsafe fn open_or_save_narrow(ofn: *mut OpenFileName, save: bool) -> i32 {
    set_extended(0);
    if ofn.is_null() {
        set_extended(CDERR_INITIALIZATION);
        return 0;
    }
    let o = unsafe { &mut *ofn };
    if o.size != size_of::<OpenFileName>() as u32 && o.size != SIZE_VERSION_400 {
        set_extended(CDERR_STRUCTSIZE);
        return 0;
    }
    unsafe {
        let string = |at: *const u16| widened(at as *const u8, narrow_len(at as *const u8, false));
        let filter = widened(o.filter as *const u8, narrow_len(o.filter as *const u8, true));
        let initial = string(o.initial_dir);
        let title = string(o.title);
        let extension = string(o.default_extension);
        // Room for as many letters as the program has bytes for.
        let room = if o.file.is_null() { 0 } else { o.file_room as usize };
        let mut file = alloc::vec![0u16; room.max(MAX_PATH) + 2];
        if room != 0 {
            let given = string(o.file);
            let n = given.len().min(file.len() - 1);
            file[..n].copy_from_slice(&given[..n]);
        }
        let title_room = if o.file_title.is_null() { 0 } else { o.file_title_room as usize };
        let mut file_title = alloc::vec![0u16; title_room + 1];
        let or_null = |v: &Vec<u16>, was: *const u16| if was.is_null() { core::ptr::null() } else { v.as_ptr() };
        let mut wide = OpenFileName {
            size: size_of::<OpenFileName>() as u32,
            owner: o.owner,
            instance: o.instance,
            filter: or_null(&filter, o.filter),
            custom_filter: core::ptr::null_mut(),
            custom_filter_room: 0,
            filter_index: o.filter_index,
            file: if o.file.is_null() { core::ptr::null_mut() } else { file.as_mut_ptr() },
            file_room: file.len() as u32 - 1,
            file_title: if o.file_title.is_null() { core::ptr::null_mut() } else { file_title.as_mut_ptr() },
            file_title_room: title_room as u32,
            initial_dir: or_null(&initial, o.initial_dir),
            title: or_null(&title, o.title),
            flags: o.flags,
            file_offset: 0,
            file_extension: 0,
            default_extension: or_null(&extension, o.default_extension),
            custom_data: o.custom_data,
            hook: core::ptr::null(),
            template_name: core::ptr::null(),
            reserved: core::ptr::null_mut(),
            reserved_too: 0,
            flags_ex: 0,
        };
        if open_or_save(&mut wide, save) == 0 {
            return 0;
        }
        // What came back, all of it: one string, or a list to two zeros.
        let mut n = 0;
        let many = wide.flags & OFN_ALLOWMULTISELECT != 0 && wide.file_extension == 0 && {
            let first = file.iter().position(|&c| c == 0).unwrap_or(0);
            file.get(first + 1).is_some_and(|&c| c != 0)
        };
        while n < file.len() && !(file[n] == 0 && (!many || file.get(n + 1).is_none_or(|&c| c == 0))) {
            n += 1;
        }
        let whole = &file[..(n + 1 + many as usize).min(file.len())];
        let bytes = narrowed(whole);
        if !o.file.is_null() {
            if bytes.len() > room {
                set_extended(FNERR_BUFFERTOOSMALL);
                if room >= 2 {
                    (o.file as *mut u16).write_unaligned(bytes.len().min(0xFFFF) as u16);
                }
                return 0;
            }
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), o.file as *mut u8, bytes.len());
        }
        // The places in the path are counted in bytes here.
        let before = |units: u16| narrowed(&file[..units as usize]).len() as u16;
        o.file_offset = before(wide.file_offset);
        o.file_extension = if wide.file_extension == 0 { 0 } else { before(wide.file_extension) };
        if title_room != 0 {
            let t = narrowed(&file_title[..file_title.iter().position(|&c| c == 0).unwrap_or(0)]);
            if t.len() < title_room {
                core::ptr::copy_nonoverlapping(t.as_ptr(), o.file_title as *mut u8, t.len());
                (o.file_title as *mut u8).add(t.len()).write(0);
            }
        }
        o.filter_index = wide.filter_index;
        o.flags = wide.flags;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetOpenFileNameA(ofn: *mut OpenFileName) -> i32 {
    unsafe { open_or_save_narrow(ofn, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSaveFileNameA(ofn: *mut OpenFileName) -> i32 {
    unsafe { open_or_save_narrow(ofn, true) }
}
