//! The clipboard: what this process has put on it, in the order it was put,
//! what that converts to, and who is told.
//!
//! It is this process's own. A program copies and pastes within itself;
//! nothing here carries it to another.
//!
//! Text in one form is text in all three (CF_TEXT, CF_OEMTEXT,
//! CF_UNICODETEXT), with CF_LOCALE beside it. As on Windows those appear
//! when the clipboard is closed, and are made when one is asked for. A
//! picture is not converted: it comes back only as what it was put there as.
//!
//! Checked by apitest/src/desk.rs against what Windows answers.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::null_mut;

use crate::wm::{self, this_thread};
use crate::{fail, queue, Handle, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
    fn GlobalFree(h: Handle) -> Handle;
    fn GlobalLock(h: Handle) -> *mut u8;
    fn GlobalUnlock(h: Handle) -> i32;
    fn GlobalSize(h: Handle) -> usize;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, from: *const u16, n: i32, into: *mut u8, room: i32, default: *const u8, used: *mut i32) -> i32;
}

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;

const WM_RENDERFORMAT: u32 = 0x0305;
const WM_RENDERALLFORMATS: u32 = 0x0306;
const WM_DESTROYCLIPBOARD: u32 = 0x0307;
const WM_DRAWCLIPBOARD: u32 = 0x0308;
const WM_CHANGECBCHAIN: u32 = 0x030D;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;

const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;
const CF_LOCALE: u32 = 16;
/// CF_OWNERDISPLAY to CF_DSPENHMETAFILE, CF_PRIVATEFIRST to its last and
/// CF_GDIOBJFIRST to its last: not blocks of memory this library may free.
fn is_block(format: u32) -> bool {
    !matches!(format, 2 | 3 | 9 | 14 | 0x80..=0x8E | 0x200..=0x3FF)
}

const US_ENGLISH: u32 = 0x0409;

#[derive(Clone, Copy, PartialEq)]
enum What {
    Here(usize),
    /// Its owner makes it when it is asked for (WM_RENDERFORMAT).
    Promised,
    /// Made from another form of the same text when it is asked for.
    Convertible,
}

struct Clip {
    /// The thread that has it open, and for which window.
    open: Option<(u32, usize)>,
    owner: usize,
    items: Vec<(u32, What)>,
    sequence: u32,
    changed: bool,
    listeners: Vec<usize>,
    /// The first window of the clipboard viewer chain, the older way of
    /// hearing of changes: it is told, and passes the word to the next
    /// itself.
    viewer: usize,
    /// The format its owner is being asked for, which it may put there
    /// though another has the clipboard open.
    rendering: Option<u32>,
}

struct Global(UnsafeCell<usize>, UnsafeCell<Clip>);
unsafe impl Sync for Global {}
static GLOBAL: Global = Global(UnsafeCell::new(0), UnsafeCell::new(Clip {
    open: None, owner: 0, items: Vec::new(), sequence: 1, changed: false, listeners: Vec::new(), viewer: 0,
    rendering: None,
}));

/// Never held while a program's code runs.
fn with<R>(f: impl FnOnce(&mut Clip) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(GLOBAL.0.get());
        let r = f(&mut *GLOBAL.1.get());
        ReleaseSRWLockExclusive(GLOBAL.0.get());
        r
    }
}

impl Clip {
    fn mine(&self) -> bool {
        self.open.is_some_and(|(t, _)| t == this_thread())
    }
    fn find(&mut self, format: u32) -> Option<&mut What> {
        self.items.iter_mut().find(|i| i.0 == format).map(|i| &mut i.1)
    }
}

fn answer(r: Result<(), u32>) -> i32 {
    match r {
        Ok(()) => 1,
        Err(code) => {
            fail(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn OpenClipboard(window: Handle) -> i32 {
    if !window.is_null() && wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let me = (this_thread(), window as usize);
    answer(with(|c| match c.open {
        Some(o) if o != me => Err(ERROR_ACCESS_DENIED),
        _ => {
            c.open = Some(me);
            Ok(())
        }
    }))
}

/// Closes it, and if anything was changed tells those who asked to hear.
#[unsafe(no_mangle)]
pub extern "win64" fn CloseClipboard() -> i32 {
    if !with(|c| c.mine()) {
        fail(ERROR_CLIPBOARD_NOT_OPEN);
        return 0;
    }
    close();
    1
}

fn close() {
    let (tell, viewer) = with(|c| {
        c.open = None;
        if !core::mem::take(&mut c.changed) {
            return (Vec::new(), 0);
        }
        if c.items.iter().any(|i| matches!(i.0, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT)) {
            for f in [CF_LOCALE, CF_TEXT, CF_OEMTEXT, CF_UNICODETEXT] {
                if c.find(f).is_none() {
                    c.items.push((f, What::Convertible));
                }
            }
        }
        (c.listeners.clone(), c.viewer)
    });
    if viewer != 0 {
        queue::send(viewer as Handle, WM_DRAWCLIPBOARD, 0, 0, true);
    }
    for w in tell {
        queue::PostMessageW(w as Handle, WM_CLIPBOARDUPDATE, 0, 0);
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn EmptyClipboard() -> i32 {
    let Some(owner) = with(|c| c.mine().then_some(c.owner)) else {
        fail(ERROR_CLIPBOARD_NOT_OPEN);
        return 0;
    };
    if owner != 0 {
        queue::send(owner as Handle, WM_DESTROYCLIPBOARD, 0, 0, true);
    }
    let old = with(|c| {
        c.owner = c.open.map_or(0, |o| o.1);
        c.sequence += 1;
        c.changed = true;
        core::mem::take(&mut c.items)
    });
    for (format, what) in old {
        discard(format, what);
    }
    1
}

fn discard(format: u32, what: What) {
    if let What::Here(h) = what {
        if is_block(format) {
            unsafe { GlobalFree(h as Handle) };
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardOwner() -> Handle {
    with(|c| c.owner) as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetOpenClipboardWindow() -> Handle {
    with(|c| c.open.map_or(0, |o| o.1)) as Handle
}

/// Puts a block there, which is the clipboard's from then on; or, with
/// none, promises it for when somebody asks.
#[unsafe(no_mangle)]
pub extern "win64" fn SetClipboardData(format: u32, data: Handle) -> Handle {
    if format == 0 {
        fail(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let what = if data.is_null() { What::Promised } else { What::Here(data as usize) };
    let old = with(|c| {
        if c.rendering == Some(format) && what != What::Promised {
            // An answer to WM_RENDERFORMAT is not a change.
            return c.find(format).map(|w| Some(core::mem::replace(w, what))).ok_or(ERROR_CLIPBOARD_NOT_OPEN);
        }
        if !c.mine() {
            return Err(ERROR_CLIPBOARD_NOT_OPEN);
        }
        c.sequence += 1;
        c.changed = true;
        // What it converted to is no longer what it says.
        if matches!(format, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT) {
            c.items.retain(|i| i.1 != What::Convertible);
        }
        if let Some(w) = c.find(format) {
            return Ok(Some(core::mem::replace(w, what)));
        }
        c.items.push((format, what));
        Ok(None)
    });
    match old {
        Ok(old) => {
            if let Some(old) = old.filter(|&o| o != what) {
                discard(format, old);
            }
            data
        }
        Err(code) => {
            fail(code);
            null_mut()
        }
    }
}

/// What is there in that form, still the clipboard's: the caller copies it.
#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardData(format: u32) -> Handle {
    if !with(|c| c.mine()) {
        fail(ERROR_CLIPBOARD_NOT_OPEN);
        return null_mut();
    }
    taken(format) as Handle
}

fn taken(format: u32) -> usize {
    let (what, owner) = with(|c| (c.find(format).copied(), c.owner));
    match what {
        Some(What::Here(h)) => h,
        Some(What::Promised) => {
            with(|c| c.rendering = Some(format));
            queue::send(owner as Handle, WM_RENDERFORMAT, format as usize, 0, true);
            with(|c| {
                c.rendering = None;
                match c.find(format) {
                    Some(What::Here(h)) => *h,
                    _ => 0,
                }
            })
        }
        Some(What::Convertible) => {
            let Some(made) = converted(format) else { return 0 };
            // Another thread cannot have made it meanwhile: only the one
            // that has the clipboard open gets here.
            with(|c| if let Some(w) = c.find(format) { *w = What::Here(made) });
            made
        }
        None => 0,
    }
}

/// A form of the text there, from one of the others.
fn converted(format: u32) -> Option<usize> {
    if format == CF_LOCALE {
        return block(&US_ENGLISH.to_le_bytes());
    }
    let from = with(|c| {
        [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT].into_iter()
            .find(|&f| f != format && c.find(f).is_some_and(|w| *w != What::Convertible))
    })?;
    let h = taken(from);
    if h == 0 {
        return None;
    }
    let bytes = unsafe {
        let p = GlobalLock(h as Handle);
        if p.is_null() {
            return None;
        }
        let v = core::slice::from_raw_parts(p, GlobalSize(h as Handle)).to_vec();
        GlobalUnlock(h as Handle);
        v
    };
    let page = |f: u32| if f == CF_OEMTEXT { 1 } else { 0 };
    let mut wide: Vec<u16> = if from == CF_UNICODETEXT {
        bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect()
    } else {
        let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let mut w = alloc::vec![0u16; n];
        let k = if n == 0 { 0 } else {
            unsafe { MultiByteToWideChar(page(from), 0, bytes.as_ptr(), n as i32, w.as_mut_ptr(), n as i32) }
        };
        w.truncate(k.max(0) as usize);
        w
    };
    wide.push(0);
    if format == CF_UNICODETEXT {
        let v: Vec<u8> = wide.iter().flat_map(|c| c.to_le_bytes()).collect();
        return block(&v);
    }
    let mut v = alloc::vec![0u8; wide.len() * 2];
    let k = unsafe {
        WideCharToMultiByte(page(format), 0, wide.as_ptr(), wide.len() as i32, v.as_mut_ptr(), v.len() as i32,
                            core::ptr::null(), null_mut())
    };
    v.truncate(k.max(0) as usize);
    block(&v)
}

fn block(bytes: &[u8]) -> Option<usize> {
    const GMEM_MOVEABLE: u32 = 2;
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        let p = if h.is_null() { null_mut() } else { GlobalLock(h) };
        if p.is_null() {
            return None;
        }
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(h);
        Some(h as usize)
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsClipboardFormatAvailable(format: u32) -> i32 {
    with(|c| c.find(format).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn CountClipboardFormats() -> i32 {
    with(|c| c.items.len() as i32)
}

/// The format after that one, or the first after nought; nought at the end,
/// with no error, which is how a caller knows the end from a failure.
#[unsafe(no_mangle)]
pub extern "win64" fn EnumClipboardFormats(format: u32) -> u32 {
    let r = with(|c| {
        if !c.mine() {
            return Err(ERROR_CLIPBOARD_NOT_OPEN);
        }
        let at = if format == 0 { 0 } else { c.items.iter().position(|i| i.0 == format).map_or(usize::MAX, |i| i + 1) };
        Ok(c.items.get(at).map_or(0, |i| i.0))
    });
    fail(r.err().unwrap_or(0));
    r.unwrap_or(0)
}

/// The first of the caller's formats that is there; 0 when the clipboard is
/// empty, -1 when it holds none of them.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPriorityClipboardFormat(formats: *const u32, n: i32) -> i32 {
    if formats.is_null() || with(|c| c.items.is_empty()) {
        return 0;
    }
    for i in 0..n.max(0) as usize {
        let f = unsafe { formats.add(i).read_unaligned() };
        if with(|c| c.find(f).is_some()) {
            return f as i32;
        }
    }
    -1
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardSequenceNumber() -> u32 {
    with(|c| c.sequence)
}

#[unsafe(no_mangle)]
pub extern "win64" fn AddClipboardFormatListener(window: Handle) -> i32 {
    if wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    answer(with(|c| {
        if c.listeners.contains(&(window as usize)) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        c.listeners.push(window as usize);
        Ok(())
    }))
}

#[unsafe(no_mangle)]
pub extern "win64" fn RemoveClipboardFormatListener(window: Handle) -> i32 {
    answer(with(|c| {
        let i = c.listeners.iter().position(|&w| w == window as usize).ok_or(ERROR_INVALID_PARAMETER)?;
        c.listeners.remove(i);
        Ok(())
    }))
}

// ---- the viewer chain ------------------------------------------------------
//
// Before there were listeners a window that wanted to hear of changes put
// itself at the head of a chain and was handed the window that had been
// there, to pass each WM_DRAWCLIPBOARD on to. Only the head is the
// system's to know; the rest of the chain is in the windows' own keeping.

#[unsafe(no_mangle)]
pub extern "win64" fn GetClipboardViewer() -> Handle {
    with(|c| c.viewer) as Handle
}

/// Puts a window at the head of the chain and hands back the one that
/// was there. The new one is told at once that there is a clipboard to
/// draw. With no window, the chain has no head.
#[unsafe(no_mangle)]
pub extern "win64" fn SetClipboardViewer(window: Handle) -> Handle {
    if !window.is_null() && wm::IsWindow(window) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    let before = with(|c| core::mem::replace(&mut c.viewer, window as usize));
    if !window.is_null() {
        queue::send(window, WM_DRAWCLIPBOARD, 0, 0, true);
    }
    before as Handle
}

/// Takes a window out of the chain, naming the one that follows it. The
/// head is simply replaced by its follower; for any other, the head is
/// told (WM_CHANGECBCHAIN) and its answer is this call's.
#[unsafe(no_mangle)]
pub extern "win64" fn ChangeClipboardChain(remove: Handle, next: Handle) -> i32 {
    if wm::IsWindow(remove) == 0 {
        fail(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let head = with(|c| {
        if c.viewer == remove as usize {
            c.viewer = next as usize;
            None
        } else {
            Some(c.viewer)
        }
    });
    match head {
        None => 1,
        Some(0) => 0,
        Some(head) => (queue::send(head as Handle, WM_CHANGECBCHAIN, remove as usize, next as isize, true) != 0) as i32,
    }
}

/// A window is about to be destroyed. If it still owes what it promised, it
/// is asked for all of it now.
pub(crate) fn window_ending(window: Handle) {
    if !with(|c| c.owner == window as usize && c.items.iter().any(|i| i.1 == What::Promised)) {
        return;
    }
    // It opens the clipboard itself to answer.
    queue::send(window, WM_RENDERALLFORMATS, 0, 0, true);
}

pub(crate) fn window_gone(window: Handle) {
    let w = window as usize;
    let shut = with(|c| {
        c.listeners.retain(|&l| l != w);
        if c.owner == w {
            c.owner = 0;
            c.items.retain(|i| i.1 != What::Promised);
        }
        c.open.is_some_and(|o| o.1 == w)
    });
    if shut {
        close();
    }
}

pub(crate) fn thread_ends() {
    if with(|c| c.mine()) {
        close();
    }
}
