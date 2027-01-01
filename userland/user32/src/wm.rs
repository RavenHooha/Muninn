//! Windows as objects: classes, the windows made from them, who belongs
//! to whom, and what each keeps - its procedure, style, words, text and
//! properties.
//!
//! A window here is not its pixels. Most windows a large program makes
//! are never seen: they exist so that one thread can post to another, or
//! so that something with a handle can be told things. Those cost an
//! entry in a table. The kernel is asked for a window of its own - with a
//! surface, a pane on the desktop, and input - when a top-level window is
//! first shown or first drawn on, and that number is the window's
//! *glass*. A window whose parent is `HWND_MESSAGE` never has any.
//!
//! One lock guards all of it, and the threads' queues with it
//! (queue.rs). It is never held while a window procedure runs, so what is
//! taken from the table is copied out and looked up again afterwards: any
//! procedure may destroy any window of its thread, the one it was called
//! for included.
//!
//! What Windows answers, and the order it sends its messages in, is what
//! userland/apitest/src/windows.rs found it to do.

use crate::queue::{self, Queue};
use crate::{fail, Handle, Rect};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::{null, null_mut};


// ---- the lock and what it guards ---------------------------------------

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, into: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, from: *const u16, n: i32, into: *mut u8, room: i32, default: *const u8, used: *mut i32) -> i32;
}

pub(crate) struct State {
    classes: Vec<Box<Class>>,
    pub windows: Vec<Slot>,
    free: Vec<u16>,
    pub queues: Vec<Box<Queue>>,
    /// Names given a number: classes, registered messages and clipboard
    /// formats draw on one table, as they do on Windows.
    atoms: Vec<Box<[u16]>>,
    /// Which window each of the kernel's windows is for.
    glass: [u32; crate::MAX_GLASS],
    /// The top-level windows, message-only ones apart, oldest first.
    top: Vec<u32>,
    message_only: Vec<u32>,
    /// The keys and buttons as this process has been told of them going
    /// down and coming up (events.rs): where Num Lock and Shift are read
    /// to say which key a keypad key is, before any thread has it.
    pub held: crate::keyboard::Keys,
    /// Alt is down and no other key has gone down since it did.
    pub alt_alone: bool,
}

pub(crate) struct Slot {
    generation: u16,
    pub window: Option<Box<Window>>,
}

struct Global {
    lock: UnsafeCell<usize>,
    state: UnsafeCell<State>,
}
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    lock: UnsafeCell::new(0),
    state: UnsafeCell::new(State {
        classes: Vec::new(), windows: Vec::new(), free: Vec::new(), queues: Vec::new(),
        atoms: Vec::new(), glass: [0; crate::MAX_GLASS], top: Vec::new(), message_only: Vec::new(),
        held: [0; 256], alt_alone: false,
    }),
};

/// Everything above, for as long as `f` runs. `f` calls nothing of the
/// program's and nothing here that asks for the lock again.
pub(crate) fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    unsafe {
        AcquireSRWLockExclusive(GLOBAL.lock.get());
        let r = f(&mut *GLOBAL.state.get());
        ReleaseSRWLockExclusive(GLOBAL.lock.get());
        r
    }
}

pub(crate) fn this_thread() -> u32 {
    unsafe { GetCurrentThreadId() }
}

// ---- classes -----------------------------------------------------------

pub(crate) const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
const ERROR_INVALID_INDEX: u32 = 1413;

struct Class {
    atom: u16,
    name: Box<[u16]>,
    style: u32,
    proc_: usize,
    /// Registered by the wide call, so its procedure is sent wide text.
    wide: bool,
    extra: Box<[u8]>,
    extra_window: i32,
    instance: usize,
    icon: usize,
    cursor: usize,
    background: usize,
    menu: usize,
    small: usize,
    /// One Windows registers for every process.
    system: bool,
}

/// The classes Windows registers for every process before it runs, and
/// the common controls `comctl32` registers. A window of one of these is
/// made though nothing here registered it: the controls of a dialog are
/// drawn by the dialog manager, and a window of such a class anywhere
/// else does what `DefWindowProc` does.
const SYSTEM: [&str; 34] = [
    "Button", "ComboBox", "Edit", "ListBox", "MDIClient",
    "ScrollBar", "Static", "ComboLBox", "DDEMLEvent", "Message",
    "#32768", "#32769", "#32770", "#32772",
    "ToolbarWindow32", "ReBarWindow32", "tooltips_class32",
    "msctls_statusbar32", "msctls_trackbar32", "msctls_updown32",
    "msctls_progress32", "msctls_hotkey32", "SysHeader32",
    "SysListView32", "SysTreeView32", "ComboBoxEx32",
    "SysTabControl32", "SysAnimate32", "SysMonthCal32",
    "SysDateTimePick32", "SysIPAddress32", "SysPager", "SysLink", "SysShadow",
];

pub(crate) fn wide_of(s: &str) -> Box<[u16]> {
    s.encode_utf16().collect()
}

/// Upper case for comparing names. Windows folds the whole of Unicode's
/// basic plane; the letters with a single capital of one unit are those.
fn fold(c: u16) -> u16 {
    match char::from_u32(c as u32) {
        Some(ch) if c >= 0x80 => {
            let mut up = ch.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) if (u as u32) <= 0xFFFF => u as u16,
                _ => c,
            }
        }
        _ => (c as u8 as char).to_ascii_uppercase() as u16,
    }
}

pub(crate) fn same_name(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&a, &b)| a == b || fold(a) == fold(b))
}

/// A string at a program's pointer, without its end.
pub(crate) unsafe fn wide_at(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if !p.is_null() {
        unsafe {
            loop {
                // Volatile, or the compiler makes this loop a call to a C
                // library there is none of.
                let c = p.add(v.len()).read_volatile();
                if c == 0 {
                    break;
                }
                v.push(c);
            }
        }
    }
    v
}

pub(crate) unsafe fn widened(p: *const u8) -> Vec<u16> {
    unsafe {
        if p.is_null() {
            return Vec::new();
        }
        let mut n = 0;
        while p.add(n).read_volatile() != 0 {
            n += 1;
        }
        let mut v = alloc::vec![0u16; n];
        let got = if n == 0 { 0 } else { MultiByteToWideChar(0, 0, p, n as i32, v.as_mut_ptr(), n as i32) };
        v.truncate(got.max(0) as usize);
        v
    }
}

pub(crate) fn narrowed(t: &[u16]) -> Vec<u8> {
    if t.is_empty() {
        return Vec::new();
    }
    let mut v = alloc::vec![0u8; t.len() * 4];
    let got = unsafe {
        WideCharToMultiByte(0, 0, t.as_ptr(), t.len() as i32, v.as_mut_ptr(), v.len() as i32, null(), null_mut())
    };
    v.truncate(got.max(0) as usize);
    v
}

/// How a program names a class: by the number registering it gave, or by
/// its string.
pub(crate) enum Named {
    Atom(u16),
    Text(Vec<u16>),
}

pub(crate) unsafe fn named(p: *const c_void, wide: bool) -> Named {
    if (p as usize) <= 0xFFFF {
        Named::Atom(p as usize as u16)
    } else if wide {
        Named::Text(unsafe { wide_at(p as *const u16) })
    } else {
        Named::Text(unsafe { widened(p as *const u8) })
    }
}

impl State {
    /// The number for a name, the same one each time it is asked.
    fn atom(&mut self, name: &[u16]) -> u16 {
        if let Some(i) = self.atoms.iter().position(|a| same_name(a, name)) {
            return 0xC000 + i as u16;
        }
        if self.atoms.len() >= 0x3FFF {
            return 0;
        }
        self.atoms.push(name.into());
        0xC000 + (self.atoms.len() - 1) as u16
    }

    fn system_classes(&mut self) {
        if !self.classes.is_empty() {
            return;
        }
        for (i, name) in SYSTEM.iter().enumerate() {
            // The dialog class's own number is well known.
            let atom = if *name == "#32770" { 0x8002 } else { 0x8010 + i as u16 };
            self.classes.push(Box::new(Class {
                atom, name: wide_of(name), style: 0, proc_: crate::DefWindowProcW as *const () as usize,
                wide: true, extra: Box::new([]), extra_window: 30, instance: 0, icon: 0, cursor: 0,
                background: 0, menu: 0, small: 0, system: true,
            }));
        }
    }

    /// Where a class is: the calling module's own before another's, and
    /// the system's last.
    fn class(&mut self, name: &Named, instance: usize) -> Option<usize> {
        self.system_classes();
        let is = |c: &Class| match name {
            Named::Atom(a) => c.atom == *a,
            Named::Text(t) => same_name(&c.name, t),
        };
        let own = self.classes.iter().position(|c| is(c) && !c.system && c.instance == instance);
        own.or_else(|| self.classes.iter().position(|c| is(c) && !c.system))
            .or_else(|| self.classes.iter().position(|c| is(c)))
    }
}

/// `WNDCLASSEX`, either width: the two differ only in what the two
/// strings are.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WndClassEx {
    pub size: u32,
    pub style: u32,
    pub proc_: usize,
    pub extra_class: i32,
    pub extra_window: i32,
    pub instance: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu: usize,
    pub name: *const c_void,
    pub small: usize,
}

/// `WNDCLASS`: the same without its size and its small icon.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WndClass {
    pub style: u32,
    pub proc_: usize,
    pub extra_class: i32,
    pub extra_window: i32,
    pub instance: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu: usize,
    pub name: *const c_void,
}

fn own_instance(given: usize) -> usize {
    if given != 0 { given } else { unsafe { GetModuleHandleW(null()) as usize } }
}

unsafe fn register(c: WndClassEx, wide: bool) -> u16 {
    if c.proc_ == 0 || c.name.is_null() || c.extra_class < 0 || c.extra_window < 0
        || c.extra_class > 1 << 16 || c.extra_window > 1 << 16
    {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let name = unsafe { named(c.name, wide) };
    if matches!(&name, Named::Text(t) if t.is_empty() || t.len() > 256) {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let instance = own_instance(c.instance);
    let r = with(|s| {
        s.system_classes();
        let text: Box<[u16]> = match &name {
            Named::Text(t) => t.as_slice().into(),
            Named::Atom(a) => match s.atoms.get((*a as usize).wrapping_sub(0xC000)) {
                Some(t) => t.clone(),
                None => return Err(crate::ERROR_INVALID_PARAMETER),
            },
        };
        if s.classes.iter().any(|k| !k.system && k.instance == instance && same_name(&k.name, &text)) {
            return Err(ERROR_CLASS_ALREADY_EXISTS);
        }
        let atom = s.atom(&text);
        if atom == 0 {
            return Err(8);
        }
        s.classes.push(Box::new(Class {
            atom, name: text, style: c.style, proc_: c.proc_, wide,
            extra: alloc::vec![0u8; c.extra_class as usize].into(), extra_window: c.extra_window,
            instance, icon: c.icon, cursor: c.cursor, background: c.background, menu: c.menu,
            small: c.small, system: false,
        }));
        Ok(atom)
    });
    match r {
        Ok(atom) => atom,
        Err(code) => {
            fail(code);
            0
        }
    }
}

unsafe fn register_short(c: *const WndClass, wide: bool) -> u16 {
    if c.is_null() {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let c = c.read_unaligned();
        register(WndClassEx {
            size: 80, style: c.style, proc_: c.proc_, extra_class: c.extra_class, extra_window: c.extra_window,
            instance: c.instance, icon: c.icon, cursor: c.cursor, background: c.background, menu: c.menu,
            name: c.name, small: 0,
        }, wide)
    }
}

unsafe fn register_long(c: *const WndClassEx, wide: bool) -> u16 {
    unsafe {
        if c.is_null() || (*c).size != 80 {
            fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        register(c.read_unaligned(), wide)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassA(c: *const WndClass) -> u16 { unsafe { register_short(c, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassW(c: *const WndClass) -> u16 { unsafe { register_short(c, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassExA(c: *const WndClassEx) -> u16 { unsafe { register_long(c, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClassExW(c: *const WndClassEx) -> u16 { unsafe { register_long(c, true) } }

/// Takes a class out of the table. Refused while a window of it exists.
unsafe fn unregister(name: *const c_void, wide: bool, instance: Handle) -> i32 {
    let name = unsafe { named(name, wide) };
    let instance = own_instance(instance as usize);
    let r = with(|s| {
        let at = match s.class(&name, instance) {
            Some(i) if !s.classes[i].system => i,
            _ => return Err(crate::ERROR_CLASS_DOES_NOT_EXIST),
        };
        let this = &raw const *s.classes[at] as usize;
        if s.windows.iter().filter_map(|w| w.window.as_ref()).any(|w| w.class == this) {
            return Err(crate::ERROR_CLASS_HAS_WINDOWS);
        }
        s.classes.remove(at);
        Ok(())
    });
    match r {
        Ok(()) => 1,
        Err(code) => {
            fail(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterClassA(name: *const c_void, instance: Handle) -> i32 { unsafe { unregister(name, false, instance) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnregisterClassW(name: *const c_void, instance: Handle) -> i32 { unsafe { unregister(name, true, instance) } }

/// What a class was registered with. The name comes back as the pointer
/// that was asked with, as on Windows.
unsafe fn class_info(instance: Handle, name: *const c_void, wide: bool) -> Option<(u16, WndClassEx)> {
    let asked = unsafe { named(name, wide) };
    let own = own_instance(instance as usize);
    let r = with(|s| {
        let i = s.class(&asked, own)?;
        let c = &s.classes[i];
        Some((c.atom, WndClassEx {
            size: 80, style: c.style, proc_: c.proc_, extra_class: c.extra.len() as i32,
            extra_window: c.extra_window, instance: instance as usize, icon: c.icon, cursor: c.cursor,
            background: c.background, menu: c.menu, name, small: c.small,
        }))
    });
    if r.is_none() {
        fail(crate::ERROR_CLASS_DOES_NOT_EXIST);
    }
    r
}

unsafe fn class_info_long(instance: Handle, name: *const c_void, into: *mut WndClassEx, wide: bool) -> i32 {
    unsafe {
        let Some((atom, c)) = class_info(instance, name, wide) else { return 0 };
        if into.is_null() {
            fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        into.write_unaligned(c);
        atom as i32
    }
}

unsafe fn class_info_short(instance: Handle, name: *const c_void, into: *mut WndClass, wide: bool) -> i32 {
    unsafe {
        let Some((atom, c)) = class_info(instance, name, wide) else { return 0 };
        if into.is_null() {
            fail(crate::ERROR_INVALID_PARAMETER);
            return 0;
        }
        into.write_unaligned(WndClass {
            style: c.style, proc_: c.proc_, extra_class: c.extra_class, extra_window: c.extra_window,
            instance: c.instance, icon: c.icon, cursor: c.cursor, background: c.background, menu: c.menu,
            name: c.name,
        });
        atom as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassInfoExW(i: Handle, name: *const c_void, c: *mut WndClassEx) -> i32 { unsafe { class_info_long(i, name, c, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassInfoExA(i: Handle, name: *const c_void, c: *mut WndClassEx) -> i32 { unsafe { class_info_long(i, name, c, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassInfoW(i: Handle, name: *const c_void, c: *mut WndClass) -> i32 { unsafe { class_info_short(i, name, c, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassInfoA(i: Handle, name: *const c_void, c: *mut WndClass) -> i32 { unsafe { class_info_short(i, name, c, false) } }

/// Copies text out with its end, cut to fit. How many characters went.
pub(crate) unsafe fn put_wide(text: &[u16], into: *mut u16, room: i32) -> i32 {
    if into.is_null() || room <= 0 {
        return 0;
    }
    let n = text.len().min(room as usize - 1);
    unsafe {
        for (i, &c) in text[..n].iter().enumerate() {
            into.add(i).write_unaligned(c);
        }
        into.add(n).write_unaligned(0);
    }
    n as i32
}

pub(crate) unsafe fn put_narrow(text: &[u16], into: *mut u8, room: i32) -> i32 {
    if into.is_null() || room <= 0 {
        return 0;
    }
    let text = narrowed(text);
    let n = text.len().min(room as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), into, n);
        into.add(n).write(0);
    }
    n as i32
}

fn class_name(window: Handle) -> Option<Box<[u16]>> {
    let r = with(|s| {
        let class = s.window(window)?.class;
        s.classes.iter().find(|c| &raw const ***c as usize == class).map(|c| c.name.clone())
    });
    if r.is_none() {
        fail(crate::ERROR_INVALID_WINDOW_HANDLE);
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassNameW(window: Handle, into: *mut u16, room: i32) -> i32 {
    match class_name(window) {
        Some(n) => unsafe { put_wide(&n, into, room) },
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClassNameA(window: Handle, into: *mut u8, room: i32) -> i32 {
    match class_name(window) {
        Some(n) => unsafe { put_narrow(&n, into, room) },
        None => 0,
    }
}

/// A class's words, by the numbers `GetClassLongPtr` gives them; a
/// number from zero up is a place in the class's own extra bytes.
fn class_word(window: Handle, index: i32, set: Option<usize>) -> usize {
    let r = with(|s| {
        let class = s.window(window).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?.class;
        let c = s.classes.iter_mut().find(|c| &raw const ***c as usize == class)
            .ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
        let small = |v: &mut u32| {
            let was = *v as usize;
            if let Some(n) = set { *v = n as u32; }
            was
        };
        Ok(match index {
            -32 => c.atom as usize,
            -26 => small(&mut c.style),
            -18 => c.extra_window as usize,
            -20 => c.extra.len(),
            i if i >= 0 && i as usize + 8 <= c.extra.len() => {
                let at = &mut c.extra[i as usize..i as usize + 8];
                let was = usize::from_le_bytes(at.try_into().unwrap_or([0; 8]));
                if let Some(n) = set { at.copy_from_slice(&n.to_le_bytes()); }
                was
            }
            _ => {
                let v = match index {
                    -8 => &mut c.menu,
                    -10 => &mut c.background,
                    -12 => &mut c.cursor,
                    -14 => &mut c.icon,
                    -16 => &mut c.instance,
                    -24 => &mut c.proc_,
                    -34 => &mut c.small,
                    _ => return Err(ERROR_INVALID_INDEX),
                };
                let was = *v;
                if let Some(n) = set { *v = n; }
                was
            }
        })
    });
    r.unwrap_or_else(|code| {
        fail(code);
        0
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetClassLongPtrW(window: Handle, index: i32) -> usize { class_word(window, index, None) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetClassLongPtrA(window: Handle, index: i32) -> usize { class_word(window, index, None) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetClassLongW(window: Handle, index: i32) -> u32 { class_word(window, index, None) as u32 }
#[unsafe(no_mangle)]
pub extern "win64" fn GetClassLongA(window: Handle, index: i32) -> u32 { class_word(window, index, None) as u32 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetClassLongPtrW(window: Handle, index: i32, v: isize) -> usize { class_word(window, index, Some(v as usize)) }
#[unsafe(no_mangle)]
pub extern "win64" fn SetClassLongPtrA(window: Handle, index: i32, v: isize) -> usize { class_word(window, index, Some(v as usize)) }

/// A message, or a clipboard format, by name: every caller that asks for
/// the name gets the number.
fn registered(name: Vec<u16>) -> u32 {
    if name.is_empty() || name.len() > 255 {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    with(|s| s.atom(&name)) as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterWindowMessageW(name: *const u16) -> u32 { registered(unsafe { wide_at(name) }) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterWindowMessageA(name: *const u8) -> u32 { registered(unsafe { widened(name) }) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClipboardFormatW(name: *const u16) -> u32 { registered(unsafe { wide_at(name) }) }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RegisterClipboardFormatA(name: *const u8) -> u32 { registered(unsafe { widened(name) }) }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetClipboardFormatNameW(format: u32, into: *mut u16, room: i32) -> i32 {
    match with(|s| s.atoms.get((format as usize).wrapping_sub(0xC000)).cloned()) {
        Some(t) => unsafe { put_wide(&t, into, room) },
        None => {
            fail(crate::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

// ---- windows -----------------------------------------------------------

pub(crate) const WS_VISIBLE: u32 = 0x1000_0000;
pub(crate) const WS_CHILD: u32 = 0x4000_0000;
pub(crate) const WS_POPUP: u32 = 0x8000_0000;
pub(crate) const WS_DISABLED: u32 = 0x0800_0000;
pub(crate) const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
pub(crate) const WS_CAPTION: u32 = 0x00C0_0000;
const WS_EX_NOPARENTNOTIFY: u32 = 4;
/// A top-level window that a press of a button does not make the active
/// one: a tooltip, a list dropped from a box, an on-screen keyboard.
pub(crate) const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;

pub(crate) const HWND_MESSAGE: Handle = -3isize as Handle;
/// The window every message-only window is a child of.
const MESSAGE_ROOT: Handle = 0x0001_0012 as Handle;

/// Window handles all have this bit, which no other kind of handle here
/// has, then a count that changes each time a place in the table is used
/// again, then the place. So an old handle is never the new window's.
const HANDLE: u32 = 0x4000_0000;

pub(crate) struct Window {
    pub handle: u32,
    pub thread: u32,
    class: usize,
    pub proc_: usize,
    pub wide: bool,
    pub style: u32,
    pub ex: u32,
    pub id: usize,
    instance: usize,
    user: isize,
    extra: Box<[u8]>,
    /// The parent of a child, or the owner of a top-level window.
    pub parent: u32,
    pub(crate) children: Vec<u32>,
    pub message_only: bool,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub glass: Option<usize>,
    /// The kernel's number for the window that owns this one, when that
    /// is another program's window and so has no handle here.
    owned_by_glass: Option<usize>,
    /// On the glass: what the kernel was last told.
    pub shown: bool,
    /// Has been told its size and place at least once.
    pub sized: bool,
    pub dirty: bool,
    text: Vec<u16>,
    props: Vec<(Box<[u16]>, usize)>,
    /// Being taken down: a second DestroyWindow from inside WM_DESTROY
    /// finds nothing left to do.
    ending: bool,
    /// The dialog manager's (dialog.rs), which draws it and answers it.
    pub dialog: bool,
    /// On the desktop that is seen; see station.rs.
    seen: bool,
    pub scroll: [Scroll; 2],
}

impl Window {
    /// Whether it is on the desktop that is seen, and so may have a surface.
    pub fn shows(&self) -> bool {
        self.seen
    }
}

/// What a program has told a scroll bar.
#[derive(Clone, Copy, Default)]
pub(crate) struct Scroll {
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub pos: i32,
}

impl State {
    pub fn window(&mut self, h: Handle) -> Option<&mut Window> {
        let v = h as usize;
        if v > u32::MAX as usize || v as u32 & 0xC000_0000 != HANDLE {
            return None;
        }
        let v = v as u32;
        self.windows.get_mut((v & 0xFFFF) as usize)?.window.as_deref_mut().filter(|w| w.handle == v)
    }

    fn add(&mut self, mut w: Window) -> Option<u32> {
        let i = match self.free.pop() {
            Some(i) => i as usize,
            // Windows lets a process have ten thousand.
            None if self.windows.len() < 10_000 => {
                self.windows.push(Slot { generation: 0, window: None });
                self.windows.len() - 1
            }
            None => return None,
        };
        let slot = &mut self.windows[i];
        slot.generation = (slot.generation + 1) & 0x3FFF;
        w.handle = HANDLE | (slot.generation as u32) << 16 | i as u32;
        let (h, parent, child, only) = (w.handle, w.parent, w.style & WS_CHILD != 0, w.message_only);
        slot.window = Some(Box::new(w));
        self.link(h, parent, child, only);
        Some(h)
    }

    fn link(&mut self, h: u32, parent: u32, child: bool, message_only: bool) {
        if child {
            if let Some(p) = self.window(parent as usize as Handle) {
                p.children.push(h);
                return;
            }
        }
        if message_only { self.message_only.push(h) } else { self.top.push(h) }
    }

    fn unlink(&mut self, h: u32) {
        let parent = self.window(h as usize as Handle).map_or(0, |w| w.parent);
        if let Some(p) = self.window(parent as usize as Handle) {
            p.children.retain(|&c| c != h);
        }
        self.top.retain(|&c| c != h);
        self.message_only.retain(|&c| c != h);
    }

    fn drop_window(&mut self, h: u32) {
        self.unlink(h);
        let i = (h & 0xFFFF) as usize;
        self.windows[i].window = None;
        self.free.push(i as u16);
        // Used again last, so that a place rests before it is reused.
        if self.free.len() > 1 {
            self.free.rotate_right(1);
        }
        for q in self.queues.iter_mut() {
            q.forget(h as usize as Handle);
        }
    }

    pub fn is_child(&mut self, parent: Handle, mut h: Handle) -> bool {
        loop {
            match self.window(h) {
                Some(w) if w.style & WS_CHILD != 0 && w.parent != 0 => h = w.parent as usize as Handle,
                _ => return false,
            }
            if h == parent {
                return true;
            }
        }
    }

    pub fn all(&mut self) -> impl Iterator<Item = &mut Box<Window>> {
        self.windows.iter_mut().filter_map(|s| s.window.as_mut())
    }

    /// The top-level windows, the one on top first.
    pub fn top_down(&mut self) -> Vec<u32> {
        self.top.iter().rev().copied().collect()
    }

    /// Last, which is on top.
    fn raise(&mut self, h: u32) {
        let parent = self.window(as_handle(h)).map_or(0, |w| if w.style & WS_CHILD != 0 { w.parent } else { 0 });
        if let Some(p) = self.window(as_handle(parent)) {
            // A child's list is the other way about: the first is on top.
            p.children.retain(|&c| c != h);
            p.children.insert(0, h);
        } else if !self.message_only.contains(&h) {
            // With it come the window that owns it and all that one
            // owns, each owner under what it owns, as Windows orders
            // them and as the kernel orders them on the screen.
            let owners: Vec<(u32, u32)> = self.all().filter(|w| w.style & WS_CHILD == 0)
                .map(|w| (w.handle, w.parent)).collect();
            let mut top = core::mem::take(&mut self.top);
            crate::stack::raise(&mut top, h, |w| owners.iter().find(|o| o.0 == w).map(|o| o.1).filter(|p| *p != 0));
            self.top = top;
        }
    }

    /// The windows beside this one, itself among them, oldest first.
    fn beside(&mut self, h: Handle) -> Vec<u32> {
        let Some((parent, child, only)) = self.window(h).map(|w| (w.parent, w.style & WS_CHILD != 0, w.message_only))
        else { return Vec::new() };
        if child {
            if let Some(p) = self.window(parent as usize as Handle) {
                return p.children.clone();
            }
        }
        if only { self.message_only.clone() } else { self.top.clone() }
    }
}

pub(crate) fn raise(h: Handle) {
    with(|s| s.raise(h as usize as u32));
}

/// A window's children, the one on top first.
pub(crate) fn children(h: Handle) -> Vec<Handle> {
    with(|s| s.window(h).map(|w| w.children.iter().map(|&c| as_handle(c)).collect()).unwrap_or_default())
}

/// How many windows this process has, or drawing objects, which gdi32
/// counts. Of another process nothing is known.
#[unsafe(no_mangle)]
pub extern "win64" fn GetGuiResources(process: Handle, which: u32) -> u32 {
    if process.is_null() || which > 4 {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match which {
        // GR_GDIOBJECTS, GR_GDIOBJECTS_PEAK
        0 | 2 => crate::draw::objects(which == 2),
        // GR_USEROBJECTS, GR_USEROBJECTS_PEAK
        1 | 4 => with(|s| s.all().count() as u32),
        _ => 0,
    }
}

pub(crate) fn as_handle(h: u32) -> Handle {
    h as usize as Handle
}

/// The kernel's number for a window, if it has one yet.
pub(crate) fn glass(h: Handle) -> Option<usize> {
    with(|s| s.window(h)?.glass)
}

/// The window a number of the kernel's is for.
pub(crate) fn handle_of(glass: usize) -> Handle {
    with(|s| as_handle(s.glass.get(glass).copied().unwrap_or(0)))
}

/// The kernel's window for this one, made now if it has none: for a
/// top-level window that is to be seen or drawn on.
pub(crate) fn glass_made(h: Handle) -> Option<usize> {
    let (x, y, w, ht) = with(|s| {
        let v = s.window(h)?;
        if let Some(g) = v.glass {
            return Some(Err(g));
        }
        if v.message_only || !v.seen || v.style & WS_CHILD != 0 {
            return None;
        }
        Some(Ok((v.x, v.y, v.w, v.h)))
    })?.map_or_else(|g| (g as i32, 0, 0, i32::MIN), |r| r);
    if ht == i32::MIN {
        return Some(x as usize);
    }
    let made = unsafe {
        crate::muninn_window(crate::MAKE, x.max(0) as u64, y.max(0) as u64,
                             (w.max(1) as u64 & 0xFFFF) | ((ht.max(1) as u64 & 0xFFFF) << 16))
    };
    if made == crate::REFUSED || made as usize >= crate::MAX_GLASS {
        return None;
    }
    let g = made as usize;
    let kept = with(|s| match s.window(h) {
        Some(v) if v.glass.is_none() => {
            v.glass = Some(g);
            let v = v.handle;
            s.glass[g] = v;
            true
        }
        _ => false,
    });
    if !kept {
        unsafe { crate::muninn_window(crate::RELEASE, g as u64, 0, 0) };
        return glass(h);
    }
    let class = narrowed(&class_name(h).unwrap_or_default());
    crate::say(&[b"window ", b" of class ", &class, b" ", b"x"], &[g as i64, i64::MIN, i64::MIN, w as i64, ht as i64]);
    // The kernel knows nothing of this window yet: how it is to be put
    // over what is under it, and which window owns it - and that this
    // one may own others it had a number for already.
    crate::draw::composition(h, true);
    tell_owners();
    // And what this program calls it, for a program this one starts and
    // hands the handle to (`muninn_glass_of`).
    unsafe { crate::muninn_window(crate::KNOWN_AS, g as u64, h as usize as u64, 0) };
    Some(g)
}

/// Tells the kernel which window owns each of this program's top-level
/// windows that it has a number for: the nearest up the line of owners
/// that it has a number for too - or another program's window, for a
/// window that was said to be for one (`muninn_owned_by`). The kernel
/// keeps a window above the one that owns it, as Windows does
/// (kernel/src/stack.rs); it is told again whenever a window gets its
/// number or an owner changes, and nothing happens when what it is told
/// is what it knew.
pub(crate) fn tell_owners() {
    let pairs: Vec<(usize, Option<usize>)> = with(|s| {
        let tops: Vec<(usize, u32, Option<usize>)> = s.all().filter(|w| w.style & WS_CHILD == 0 && !w.message_only)
            .filter_map(|w| w.glass.map(|g| (g, w.parent, w.owned_by_glass))).collect();
        tops.into_iter().map(|(g, mut up, theirs)| {
            let mut by = theirs.filter(|t| *t != g);
            for _ in 0..if by.is_some() { 0 } else { 16 } {
                let Some(o) = s.window(as_handle(up)) else { break };
                if let Some(og) = o.glass.filter(|og| *og != g && o.style & WS_CHILD == 0) {
                    by = Some(og);
                    break;
                }
                up = o.parent;
            }
            (g, by)
        }).collect()
    });
    for (g, by) in pairs {
        unsafe { crate::muninn_window(crate::OWNER, g as u64, by.map_or(u64::MAX, |b| b as u64), 0) };
    }
}

/// Says that a top-level window of this program is for a window of
/// another program's, named by the kernel's number for it, since a handle
/// of another program's means nothing here. The kernel then keeps this
/// one above that one, as it keeps any window above the one that owns
/// it. Not a Windows function: there the owner is given to
/// `CreateWindowEx` by its handle, whoever's it is. The file picker says
/// it of the window it was asked for; `u64::MAX` takes it back.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_owned_by(window: Handle, glass: u64) -> i32 {
    let known = with(|s| match s.window(window) {
        Some(w) if w.style & WS_CHILD == 0 && !w.message_only => {
            w.owned_by_glass = (glass != u64::MAX).then_some(glass as usize);
            true
        }
        _ => false,
    });
    if known {
        tell_owners();
    } else {
        fail(crate::ERROR_INVALID_WINDOW_HANDLE);
    }
    known as i32
}

/// The kernel's number for the window a handle means, which may be a
/// window of this program or of the program that started it - or
/// started that one, and so on up: `u64::MAX` for none. Nothing is made.
///
/// Not a Windows function. A window's handle means something in its own
/// program only, and a program started to do something on another's
/// behalf is handed that one's handle all the same: Chromium asks for
/// its file dialogs from a helper process, with the browser's window as
/// the one they are for. The library that is asked names the window to
/// the picker by the kernel's number, and this is how it finds it.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_glass_of(window: Handle) -> u64 {
    if let Some(g) = glass(window) {
        return g as u64;
    }
    match unsafe { crate::muninn_window(crate::STARTED_BY, window as usize as u64, 0, 0) } {
        crate::REFUSED => u64::MAX,
        g => g,
    }
}

/// For the Vulkan driver, which draws on a window: the kernel's number for a
/// window handle, or `u64::MAX`.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_glass(window: Handle) -> u64 {
    glass_made(window).map_or(u64::MAX, |g| g as u64)
}

/// `CREATESTRUCT`, either width.
#[repr(C)]
struct CreateStruct {
    param: *mut c_void,
    instance: usize,
    menu: usize,
    parent: Handle,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: i32,
    name: *const c_void,
    class: *const c_void,
    ex: u32,
}

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_ENABLE: u32 = 0x000A;
pub(crate) const WM_SETTEXT: u32 = 0x000C;
pub(crate) const WM_GETTEXT: u32 = 0x000D;
pub(crate) const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_CANCELMODE: u32 = 0x001F;
pub(crate) const WM_NCCREATE: u32 = 0x0081;
const WM_NCDESTROY: u32 = 0x0082;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_PARENTNOTIFY: u32 = 0x0210;

/// What a window is made from.
pub(crate) struct Making {
    pub ex: u32,
    pub class: *const c_void,
    pub name: *const c_void,
    pub style: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub parent: Handle,
    pub menu: usize,
    pub instance: usize,
    pub param: *mut c_void,
    pub wide: bool,
}

/// Makes a window, telling it so in the order Windows does:
/// WM_GETMINMAXINFO for one with a frame, WM_NCCREATE, WM_NCCALCSIZE,
/// WM_CREATE, and then WM_SIZE and WM_MOVE - which a plain overlapped
/// window hears when it is first shown instead. Either of the two
/// creation messages may refuse it.
pub(crate) unsafe fn create(mut m: Making) -> Handle {
    unsafe {
        let wanted = named(m.class, m.wide);
        let instance = own_instance(m.instance);
        let mut only = m.parent == HWND_MESSAGE || m.parent == MESSAGE_ROOT;
        if only || m.parent == crate::DESKTOP {
            m.parent = null_mut();
        }
        let child = m.style & WS_CHILD != 0 && !m.parent.is_null();
        if m.style & WS_CHILD != 0 && m.parent.is_null() && !only {
            fail(1406); // ERROR_TLW_WITH_WSCHILD
            return null_mut();
        }
        let overlapped = m.style & (WS_CHILD | WS_POPUP) == 0;
        // CW_USEDEFAULT means "you decide", for an overlapped window:
        // something modest and on the screen.
        const USE_DEFAULT: i32 = i32::MIN;
        if m.x == USE_DEFAULT {
            m.x = if overlapped { 32 } else { 0 };
            m.y = if overlapped { 32 } else { 0 };
        }
        if m.w == USE_DEFAULT {
            m.w = if overlapped { 640 } else { 0 };
            m.h = if overlapped { 400 } else { 0 };
        }
        m.w = m.w.max(0);
        m.h = m.h.max(0);
        if m.w > 0xFFFF || m.h > 0xFFFF {
            fail(crate::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let mut style = m.style & !WS_VISIBLE;
        let mut ex = m.ex;
        if !child {
            style |= WS_CLIPSIBLINGS;
        }
        if overlapped {
            style |= WS_CAPTION;
        }
        if style & (0x0040_0000 | WS_THICKFRAME) != 0 {
            ex |= 0x100; // WS_EX_WINDOWEDGE
        }
        let seen = crate::station::seen(this_thread());
        queue::own();
        let made = with(|s| {
            let at = s.class(&wanted, instance).ok_or(crate::ERROR_CANNOT_FIND_WND_CLASS)?;
            if !m.parent.is_null() {
                let p = s.window(m.parent).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
                if child {
                    only |= p.message_only;
                }
            }
            let c = &s.classes[at];
            let text = c.name.clone();
            let w = Window {
                handle: 0, thread: this_thread(), class: &raw const **c as usize, proc_: c.proc_, wide: c.wide,
                style, ex, id: m.menu, instance, user: 0,
                extra: alloc::vec![0u8; c.extra_window as usize].into(),
                parent: m.parent as usize as u32, children: Vec::new(), message_only: only,
                x: m.x, y: m.y, w: m.w, h: m.h, glass: None, owned_by_glass: None, shown: false, sized: false, dirty: false,
                text: Vec::new(), props: Vec::new(), ending: false, dialog: false, seen, scroll: Default::default(),
            };
            let wide = c.wide;
            s.add(w).map(|h| (h, wide, text)).ok_or(1158) // ERROR_NO_MORE_USER_HANDLES
        });
        let (h, wide, class_text) = match made {
            Ok(v) => v,
            Err(code) => {
                fail(code);
                return null_mut();
            }
        };
        let window = as_handle(h);

        // What the procedure is shown is in its own width of text.
        let title = if m.name.is_null() { None }
            else if m.wide { Some(wide_at(m.name as *const u16)) }
            else { Some(widened(m.name as *const u8)) };
        let ended = |t: &[u16]| -> (Vec<u16>, Vec<u8>) {
            if wide {
                let mut v = t.to_vec();
                v.push(0);
                (v, Vec::new())
            } else {
                let mut v = narrowed(t);
                v.push(0);
                (Vec::new(), v)
            }
        };
        let title = title.map(|t| ended(&t));
        let class_ended = ended(&class_text);
        let pick = |t: &(Vec<u16>, Vec<u8>)| if wide { t.0.as_ptr() as *const c_void } else { t.1.as_ptr() as *const c_void };

        if overlapped || style & WS_THICKFRAME != 0 {
            let mut mm = crate::min_max_defaults();
            queue::call(window, crate::WM_GETMINMAXINFO, 0, mm.as_mut_ptr() as isize, wide);
            if !only {
                m.w = m.w.clamp(mm[6].min(mm[8]), mm[8].max(mm[6]));
                m.h = m.h.clamp(mm[7].min(mm[9]), mm[9].max(mm[7]));
                with(|s| if let Some(w) = s.window(window) { w.w = m.w; w.h = m.h; });
            }
        }
        let mut told = CreateStruct {
            param: m.param, instance: m.instance, menu: m.menu,
            parent: if only && !child { HWND_MESSAGE } else { m.parent },
            cy: m.h, cx: m.w, y: m.y, x: m.x, style: m.style as i32,
            name: title.as_ref().map_or(null(), pick),
            class: if (m.class as usize) <= 0xFFFF { m.class } else { pick(&class_ended) },
            ex: m.ex,
        };
        if queue::call(window, WM_NCCREATE, 0, &raw mut told as isize, wide) == 0 {
            take_down(window, false);
            return null_mut();
        }
        let mut frame = Rect { left: m.x, top: m.y, right: m.x + m.w, bottom: m.y + m.h };
        queue::call(window, WM_NCCALCSIZE, 0, &raw mut frame as isize, wide);
        if queue::call(window, WM_CREATE, 0, &raw mut told as isize, wide) == -1 {
            take_down(window, true);
            return null_mut();
        }
        crate::notice::window_did(crate::notice::EVENT_OBJECT_CREATE, window);
        if !overlapped {
            with(|s| if let Some(w) = s.window(window) { w.sized = true; });
            let (w, ht) = (m.w as isize, m.h as isize);
            queue::call(window, crate::WM_SIZE, 0, (ht & 0xFFFF) << 16 | (w & 0xFFFF), wide);
            let (x, y) = if child { (m.x as isize, m.y as isize) } else { (0, 0) };
            queue::call(window, crate::WM_MOVE, 0, (y & 0xFFFF) << 16 | (x & 0xFFFF), wide);
        }
        if child && m.ex & WS_EX_NOPARENTNOTIFY == 0 {
            queue::send(m.parent, WM_PARENTNOTIFY, WM_CREATE as usize | (m.menu & 0xFFFF) << 16, window as isize, true);
        }
        // Shown at once if its style says so. A child is not put in
        // front of its parent for being visible.
        if m.style & WS_VISIBLE != 0 {
            if child {
                with(|s| if let Some(w) = s.window(window) { w.style |= WS_VISIBLE; });
            } else {
                crate::ShowWindow(window, 1);
            }
        }
        if with(|s| s.window(window).is_some()) { window } else { null_mut() }
    }
}

/// The window and all below it, each before its own children.
fn family(h: Handle) -> Vec<u32> {
    with(|s| {
        let mut all = Vec::new();
        let mut todo = alloc::vec![h as usize as u32];
        while let Some(w) = todo.pop() {
            if let Some(v) = s.window(as_handle(w)) {
                all.push(w);
                todo.extend(v.children.iter().rev());
            }
        }
        all
    })
}

/// Ends a window and everything below it: WM_DESTROY from the top down
/// (unless the window was never finished), then WM_NCDESTROY from the
/// bottom up, each window going as it returns.
unsafe fn take_down(window: Handle, told: bool) {
    unsafe {
        if told {
            for h in family(window) {
                crate::clip::window_ending(as_handle(h));
            }
            for h in family(window) {
                queue::call_own(as_handle(h), WM_DESTROY, 0, 0);
            }
        }
        for h in family(window).into_iter().rev() {
            let h = as_handle(h);
            crate::input::window_gone(h);
            crate::clip::window_gone(h);
            crate::notice::window_gone(h);
            crate::notice::window_did(crate::notice::EVENT_OBJECT_DESTROY, h);
            queue::call_own(h, WM_NCDESTROY, 0, 0);
            crate::draw::window_gone(h);
            let glass = with(|s| {
                let g = s.window(h).and_then(|w| w.glass);
                if let Some(g) = g {
                    s.glass[g] = 0;
                }
                if s.window(h).is_some() {
                    s.drop_window(h as usize as u32);
                }
                g
            });
            if let Some(g) = glass {
                crate::muninn_window(crate::RELEASE, g as u64, 0, 0);
            }
        }
    }
}

/// Takes down a window of this thread's, and those it owns.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn DestroyWindow(window: Handle) -> i32 {
    unsafe {
        // A dialog's window and its controls are the dialog manager's.
        if crate::dialog::destroy_window(window) || crate::dialog::destroy_control(window) {
            return 1;
        }
        let r = with(|s| {
            let w = s.window(window).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
            if w.thread != this_thread() {
                return Err(ERROR_ACCESS_DENIED);
            }
            let again = core::mem::replace(&mut w.ending, true);
            Ok((again, w.style, w.ex, w.parent, w.id, w.shown, w.glass))
        });
        let (again, style, ex, parent, id, shown, glass) = match r {
            Ok(v) => v,
            Err(code) => {
                fail(code);
                return 0;
            }
        };
        if again {
            return 1;
        }
        if style & WS_CHILD != 0 && parent != 0 && ex & WS_EX_NOPARENTNOTIFY == 0 {
            queue::send(as_handle(parent), WM_PARENTNOTIFY, WM_DESTROY as usize | (id & 0xFFFF) << 16, window as isize, true);
        }
        if let Some(g) = glass {
            crate::say(&[b"window ", b" destroyed"], &[g as i64]);
        }
        if shown {
            crate::set_window_pos(window, 0, 0, 0, 0, crate::SWP_NOSIZE | crate::SWP_NOMOVE
                | crate::SWP_NOZORDER | crate::SWP_NOACTIVATE | crate::SWP_HIDEWINDOW);
        }
        // What it had of the keyboard and the pointer goes before it is
        // told it is ending, as on Windows.
        crate::focus::leaving(window);
        let owned: Vec<u32> = with(|s| {
            let me = window as usize as u32;
            s.all().filter(|w| w.parent == me && w.style & WS_CHILD == 0).map(|w| w.handle).collect()
        });
        for o in owned {
            DestroyWindow(as_handle(o));
        }
        take_down(window, true);
        1
    }
}

/// A thread is ending: its windows end with it.
pub(crate) unsafe fn thread_ends() {
    let me = this_thread();
    if !with(|s| s.queues.iter().any(|q| q.thread == me)) {
        return;
    }
    loop {
        let next = with(|s| s.all().find(|w| w.thread == me && !w.ending && !w.dialog).map(|w| w.handle));
        match next {
            Some(h) => { unsafe { DestroyWindow(as_handle(h)) }; }
            None => break,
        }
    }
    queue::thread_ends(me);
}

/// A window for the dialog manager, on the glass from the start. Its
/// number there, which is what dialog.rs keeps.
pub(crate) fn dialog_window(w: i32, h: i32) -> Option<usize> {
    queue::own();
    let made = with(|s| {
        let at = s.class(&Named::Atom(0x8002), 0)?;
        let c = &s.classes[at];
        let v = Window {
            handle: 0, thread: this_thread(), class: &raw const **c as usize, proc_: c.proc_, wide: c.wide,
            style: WS_POPUP | WS_CAPTION | WS_CLIPSIBLINGS | WS_VISIBLE, ex: 0x100, id: 0, instance: 0, user: 0,
            extra: alloc::vec![0u8; 30].into(), parent: 0, children: Vec::new(), message_only: false,
            x: 64, y: 64, w, h, glass: None, owned_by_glass: None, shown: true, sized: true, dirty: false,
            text: Vec::new(), props: Vec::new(), ending: false, dialog: true, seen: true, scroll: Default::default(),
        };
        s.add(v)
    })?;
    let g = glass_made(as_handle(made));
    if g.is_none() {
        with(|s| s.drop_window(made));
    }
    g
}

pub(crate) fn dialog_window_gone(glass: usize) {
    with(|s| {
        let h = core::mem::take(&mut s.glass[glass]);
        if h != 0 {
            s.drop_window(h);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsWindow(h: Handle) -> i32 {
    (crate::dialog::control_index(h).is_some() || h == crate::DESKTOP || with(|s| s.window(h).is_some())) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowUnicode(h: Handle) -> i32 {
    with(|s| s.window(h).is_some_and(|w| w.wide)) as i32
}

/// Visible, and everything it is in visible too.
#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowVisible(h: Handle) -> i32 {
    with(|s| {
        let mut h = h;
        loop {
            match s.window(h) {
                Some(w) if w.style & WS_VISIBLE == 0 => return false,
                Some(w) if w.style & WS_CHILD != 0 && w.parent != 0 => h = as_handle(w.parent),
                Some(w) => return !w.message_only,
                None => return false,
            }
        }
    }) as i32
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsWindowEnabled(h: Handle) -> i32 {
    if let Some(on) = crate::dialog::control_enabled(h) {
        return on as i32;
    }
    with(|s| s.window(h).is_some_and(|w| w.style & WS_DISABLED == 0)) as i32
}

/// Nonzero when it was disabled before, which is the question Windows
/// answers - not whether it is now.
#[unsafe(no_mangle)]
pub extern "win64" fn EnableWindow(h: Handle, enable: i32) -> i32 {
    if let Some(was) = crate::dialog::enable_control(h, enable != 0) {
        return (!was) as i32;
    }
    let was = with(|s| {
        let w = s.window(h)?;
        let was = w.style;
        w.style = if enable != 0 { was & !WS_DISABLED } else { was | WS_DISABLED };
        Some(was & WS_DISABLED != 0)
    });
    let Some(was) = was else {
        fail(crate::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    if was == (enable != 0) {
        if enable == 0 {
            queue::send(h, WM_CANCELMODE, 0, 0, true);
        }
        queue::send(h, WM_ENABLE, (enable != 0) as usize, 0, true);
    }
    was as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowThreadProcessId(h: Handle, process: *mut u32) -> u32 {
    let thread = if h == crate::DESKTOP { Some(0) } else { with(|s| s.window(h).map(|w| w.thread)) }
        .or_else(|| crate::dialog::control_index(h).map(|_| this_thread()));
    match thread {
        Some(t) => {
            if !process.is_null() {
                unsafe { process.write_unaligned(if t == 0 { 0 } else { GetCurrentProcessId() }) };
            }
            t
        }
        None => {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            0
        }
    }
}

// ---- who belongs to whom -----------------------------------------------

/// A child's parent, or a popup's owner; none for any other.
#[unsafe(no_mangle)]
pub extern "win64" fn GetParent(h: Handle) -> Handle {
    if let Some(p) = crate::dialog::control_parent(h) {
        return p;
    }
    match with(|s| s.window(h).map(|w| if w.style & (WS_CHILD | WS_POPUP) != 0 { w.parent } else { 0 })) {
        Some(p) => as_handle(p),
        None => {
            fail(crate::ERROR_INVALID_WINDOW_HANDLE);
            null_mut()
        }
    }
}

/// GA_PARENT (1), the parent though never an owner; GA_ROOT (2), the top
/// of the chain of parents; GA_ROOTOWNER (3), of parents and owners.
#[unsafe(no_mangle)]
pub extern "win64" fn GetAncestor(h: Handle, how: u32) -> Handle {
    if let Some(p) = crate::dialog::control_parent(h) {
        return if how == 1 { p } else { GetAncestor(p, how) };
    }
    with(|s| {
        let mut h = h;
        loop {
            let Some(w) = s.window(h) else { return null_mut() };
            let child = w.style & WS_CHILD != 0;
            let up = if w.parent != 0 && (child || how == 3) { as_handle(w.parent) } else { null_mut() };
            if how == 1 {
                return if !up.is_null() { up } else if w.message_only { MESSAGE_ROOT } else { crate::DESKTOP };
            }
            if up.is_null() {
                return h;
            }
            h = up;
        }
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsChild(parent: Handle, h: Handle) -> i32 {
    if crate::dialog::control_parent(h).is_some_and(|p| p == parent) {
        return 1;
    }
    with(|s| s.is_child(parent, h)) as i32
}

/// Puts a window under another, or under none. The one it was under.
#[unsafe(no_mangle)]
pub extern "win64" fn SetParent(h: Handle, parent: Handle) -> Handle {
    let only = parent == HWND_MESSAGE || parent == MESSAGE_ROOT;
    let parent = if only || parent == crate::DESKTOP { null_mut() } else { parent };
    let r = with(|s| {
        if !parent.is_null() && (parent == h || s.is_child(h, parent)) {
            return Err(crate::ERROR_INVALID_PARAMETER);
        }
        let under = match parent.is_null() {
            true => None,
            false => Some(s.window(parent).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?.message_only),
        };
        let w = s.window(h).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
        let was = if w.style & WS_CHILD != 0 && w.parent != 0 { as_handle(w.parent) }
            else if w.message_only { MESSAGE_ROOT } else { crate::DESKTOP };
        let child = w.style & WS_CHILD != 0 && !parent.is_null();
        let v = w.handle;
        s.unlink(v);
        let only = only || under == Some(true);
        if let Some(w) = s.window(h) {
            w.parent = parent as usize as u32;
            w.message_only = only;
        }
        s.link(v, parent as usize as u32, child, only);
        Ok(was)
    });
    if r.is_ok() {
        tell_owners();
    }
    r.unwrap_or_else(|code| {
        fail(code);
        null_mut()
    })
}

/// GW_HWNDFIRST 0, LAST 1, NEXT 2, PREV 3, OWNER 4, CHILD 5. Children are
/// in the order they were made; top-level windows the newest first, as a
/// new window goes on top.
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindow(h: Handle, how: u32) -> Handle {
    let r = with(|s| {
        if h == crate::DESKTOP && how == 5 {
            return Ok(s.top.last().copied().unwrap_or(0));
        }
        let (child, parent) = s.window(h).map(|w| (w.style & WS_CHILD != 0, w.parent))
            .ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
        match how {
            4 => return Ok(if child { 0 } else { parent }),
            5 => return Ok(s.window(h).and_then(|w| w.children.first().copied()).unwrap_or(0)),
            0..=3 => {}
            _ => return Err(crate::ERROR_INVALID_PARAMETER),
        }
        let mut beside = s.beside(h);
        if !child {
            beside.reverse();
        }
        let at = beside.iter().position(|&w| as_handle(w) == h).unwrap_or(0);
        Ok(match how {
            0 => beside.first(),
            1 => beside.last(),
            2 => beside.get(at + 1),
            _ => at.checked_sub(1).and_then(|i| beside.get(i)),
        }.copied().unwrap_or(0))
    });
    match r {
        Ok(v) => as_handle(v),
        Err(code) => {
            fail(code);
            null_mut()
        }
    }
}

/// The first window after `after` with a class and a title, each only if
/// asked for. With no parent, top-level windows and then message-only
/// ones. Windows of this process: the kernel tells no process about
/// another's.
fn find(parent: Handle, after: Handle, class: Option<Named>, title: Option<Vec<u16>>, only: bool) -> Handle {
    let r = with(|s| {
        let mut list: Vec<u32>;
        if parent == HWND_MESSAGE || parent == MESSAGE_ROOT {
            list = s.message_only.clone();
        } else if parent.is_null() || parent == crate::DESKTOP {
            list = s.top.iter().rev().copied().collect();
            if !only && after.is_null() && parent.is_null() {
                list.extend(s.message_only.iter());
            }
        } else {
            list = s.window(parent).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?.children.clone();
        }
        if !after.is_null() {
            let at = list.iter().position(|&w| as_handle(w) == after).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
            list.drain(..=at);
        }
        for h in list {
            let Some((of, matches)) = s.window(as_handle(h))
                .map(|w| (w.class, title.as_ref().is_none_or(|t| same_name(t, &w.text)))) else { continue };
            let class_matches = match &class {
                None => true,
                Some(want) => s.classes.iter().find(|c| &raw const ***c as usize == of).is_some_and(|c| match want {
                    Named::Atom(a) => c.atom == *a,
                    Named::Text(t) => same_name(&c.name, t),
                }),
            };
            if matches && class_matches {
                return Ok(h);
            }
        }
        Err(0)
    });
    match r {
        Ok(h) => as_handle(h),
        Err(code) => {
            if code != 0 { fail(code) }
            null_mut()
        }
    }
}

unsafe fn find_named(parent: Handle, after: Handle, class: *const c_void, title: *const c_void, wide: bool, only: bool) -> Handle {
    unsafe {
        let class = (!class.is_null()).then(|| named(class, wide));
        let title = (!title.is_null()).then(|| if wide { wide_at(title as *const u16) } else { widened(title as *const u8) });
        find(parent, after, class, title, only)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindWindowExW(p: Handle, a: Handle, c: *const c_void, t: *const c_void) -> Handle { unsafe { find_named(p, a, c, t, true, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindWindowExA(p: Handle, a: Handle, c: *const c_void, t: *const c_void) -> Handle { unsafe { find_named(p, a, c, t, false, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindWindowW(c: *const c_void, t: *const c_void) -> Handle { unsafe { find_named(null_mut(), null_mut(), c, t, true, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindWindowA(c: *const c_void, t: *const c_void) -> Handle { unsafe { find_named(null_mut(), null_mut(), c, t, false, true) } }

/// `WNDENUMPROC`: a window and the caller's value; FALSE stops.
pub type WndEnumProc = extern "win64" fn(Handle, isize) -> i32;

fn each(list: Vec<u32>, f: Option<WndEnumProc>, data: isize) -> i32 {
    let Some(f) = f else {
        fail(crate::ERROR_INVALID_PARAMETER);
        return 0;
    };
    for h in list {
        let h = as_handle(h);
        if with(|s| s.window(h).is_some()) && f(h, data) == 0 {
            return 0;
        }
    }
    1
}

/// Every top-level window, newest first: this process's own, since the
/// kernel tells no process about another's.
#[unsafe(no_mangle)]
pub extern "win64" fn EnumWindows(f: Option<WndEnumProc>, data: isize) -> i32 {
    each(with(|s| s.top.iter().rev().copied().collect()), f, data)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EnumThreadWindows(thread: u32, f: Option<WndEnumProc>, data: isize) -> i32 {
    let list = with(|s| {
        let top = s.top.clone();
        top.into_iter().rev().filter(|&h| s.window(as_handle(h)).is_some_and(|w| w.thread == thread)).collect()
    });
    each(list, f, data)
}

#[unsafe(no_mangle)]
pub extern "win64" fn EnumChildWindows(parent: Handle, f: Option<WndEnumProc>, data: isize) -> i32 {
    let mut list = if parent.is_null() || parent == crate::DESKTOP { with(|s| s.top.clone()) } else { family(parent) };
    if !parent.is_null() && parent != crate::DESKTOP && !list.is_empty() {
        list.remove(0);
    }
    each(list, f, data)
}

// ---- words -------------------------------------------------------------
//
// What a program keeps in a window and asks for back, by index: its own
// pointer (GWLP_USERDATA), the style it was made with, its id, and the
// extra bytes a class asks for, a number from zero up being a place in
// them.

const GWLP_WNDPROC: i32 = -4;
const GWLP_HINSTANCE: i32 = -6;
const GWLP_HWNDPARENT: i32 = -8;
const GWLP_ID: i32 = -12;
pub(crate) const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;
const GWLP_USERDATA: i32 = -21;

/// One of a window's words, `size` bytes of it, and what it becomes.
fn word(h: Handle, index: i32, size: usize, set: Option<isize>, wide: bool) -> isize {
    // What the kernel is told of when it changes: whether the window is
    // layered, and which window owns it.
    let mut layered = None;
    let mut owner = false;
    let r = with(|s| {
        let w = s.window(h).ok_or(crate::ERROR_INVALID_WINDOW_HANDLE)?;
        Ok(match index {
            GWLP_WNDPROC => {
                // Subclassing: the new procedure is the one messages go
                // to, in the width of the call that set it.
                let was = w.proc_ as isize;
                if let Some(v) = set {
                    if v != 0 {
                        w.proc_ = v as usize;
                        w.wide = wide;
                    }
                }
                was
            }
            GWL_STYLE => {
                let was = w.style as i32 as isize;
                if let Some(v) = set { w.style = v as u32; }
                was
            }
            GWL_EXSTYLE => {
                let was = w.ex as i32 as isize;
                if let Some(v) = set {
                    w.ex = v as u32;
                    if (was as u32 ^ w.ex) & WS_EX_LAYERED != 0 {
                        layered = Some(w.ex & WS_EX_LAYERED != 0);
                    }
                }
                was
            }
            GWLP_USERDATA => {
                let was = w.user;
                if let Some(v) = set { w.user = v; }
                was
            }
            GWLP_ID => {
                let was = w.id as isize;
                if let Some(v) = set { w.id = v as usize; }
                was
            }
            GWLP_HINSTANCE => {
                let was = w.instance as isize;
                if let Some(v) = set { w.instance = v as usize; }
                was
            }
            GWLP_HWNDPARENT => {
                let was = w.parent as isize;
                if let Some(v) = set {
                    if w.style & WS_CHILD == 0 {
                        w.parent = v as u32;
                        owner = true;
                    }
                }
                was
            }
            i if i >= 0 && i as usize + size <= w.extra.len() => {
                let at = &mut w.extra[i as usize..i as usize + size];
                let mut v = [0u8; 8];
                v[..size].copy_from_slice(at);
                if let Some(n) = set { at.copy_from_slice(&n.to_le_bytes()[..size]); }
                let v = isize::from_le_bytes(v);
                if size == 4 { v as i32 as isize } else { v }
            }
            _ => return Err(ERROR_INVALID_INDEX),
        })
    });
    if let Some(layered) = layered {
        crate::draw::layering_changed(h, layered);
    }
    if owner {
        tell_owners();
    }
    r.unwrap_or_else(|code| {
        fail(code);
        0
    })
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongPtrA(h: Handle, i: i32) -> isize { word(h, i, 8, None, false) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongPtrW(h: Handle, i: i32) -> isize { word(h, i, 8, None, true) }
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongPtrA(h: Handle, i: i32, v: isize) -> isize { word(h, i, 8, Some(v), false) }
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongPtrW(h: Handle, i: i32, v: isize) -> isize { word(h, i, 8, Some(v), true) }
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongA(h: Handle, i: i32) -> i32 { word(h, i, 4, None, false) as i32 }
#[unsafe(no_mangle)]
pub extern "win64" fn GetWindowLongW(h: Handle, i: i32) -> i32 { word(h, i, 4, None, true) as i32 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongA(h: Handle, i: i32, v: i32) -> i32 { word(h, i, 4, Some(v as isize), false) as i32 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetWindowLongW(h: Handle, i: i32, v: i32) -> i32 { word(h, i, 4, Some(v as isize), true) as i32 }

pub(crate) fn style(h: Handle) -> u32 {
    with(|s| s.window(h).map_or(0, |w| w.style))
}

// ---- properties --------------------------------------------------------

fn prop_name(s: &State, name: Named) -> Vec<u16> {
    match name {
        Named::Text(t) => t,
        // An atom's own name; one from another table keeps its number.
        Named::Atom(a) => match s.atoms.get((a as usize).wrapping_sub(0xC000)) {
            Some(t) => t.to_vec(),
            None => alloc::vec![0, a],
        },
    }
}

unsafe fn set_prop(h: Handle, name: *const c_void, wide: bool, value: Handle) -> i32 {
    let name = unsafe { named(name, wide) };
    let ok = with(|s| {
        let name = prop_name(s, name);
        let Some(w) = s.window(h) else { return false };
        match w.props.iter_mut().find(|p| same_name(&p.0, &name)) {
            Some(p) => p.1 = value as usize,
            None => w.props.push((name.into(), value as usize)),
        }
        true
    });
    if !ok { fail(crate::ERROR_INVALID_WINDOW_HANDLE) }
    ok as i32
}

unsafe fn prop(h: Handle, name: *const c_void, wide: bool, take: bool) -> Handle {
    let name = unsafe { named(name, wide) };
    with(|s| {
        let name = prop_name(s, name);
        let Some(w) = s.window(h) else { return null_mut() };
        match w.props.iter().position(|p| same_name(&p.0, &name)) {
            Some(i) if take => w.props.swap_remove(i).1 as Handle,
            Some(i) => w.props[i].1 as Handle,
            None => null_mut(),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetPropW(h: Handle, name: *const c_void, v: Handle) -> i32 { unsafe { set_prop(h, name, true, v) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetPropA(h: Handle, name: *const c_void, v: Handle) -> i32 { unsafe { set_prop(h, name, false, v) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPropW(h: Handle, name: *const c_void) -> Handle { unsafe { prop(h, name, true, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPropA(h: Handle, name: *const c_void) -> Handle { unsafe { prop(h, name, false, false) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RemovePropW(h: Handle, name: *const c_void) -> Handle { unsafe { prop(h, name, true, true) } }
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RemovePropA(h: Handle, name: *const c_void) -> Handle { unsafe { prop(h, name, false, true) } }

// ---- text --------------------------------------------------------------

pub(crate) fn text_of(h: Handle) -> Option<Vec<u16>> {
    with(|s| s.window(h).map(|w| w.text.clone()))
}

pub(crate) fn set_text(h: Handle, text: Vec<u16>) -> bool {
    let had = with(|s| match s.window(h) {
        Some(w) => {
            w.text = text;
            true
        }
        None => false,
    });
    if had {
        crate::notice::window_did(crate::notice::EVENT_OBJECT_NAMECHANGE, h);
    }
    had
}

/// What `DefWindowProc` does with the messages text comes and goes by.
/// None for any other message.
pub(crate) unsafe fn default_text(h: Handle, m: u32, wp: usize, lp: isize, wide: bool) -> Option<isize> {
    unsafe {
        let read = |p: isize| if wide { wide_at(p as *const u16) } else { widened(p as *const u8) };
        Some(match m {
            WM_NCCREATE => {
                if lp != 0 {
                    let name = (*(lp as *const CreateStruct)).name;
                    set_text(h, read(name as isize));
                }
                1
            }
            WM_SETTEXT => set_text(h, read(lp)) as isize,
            WM_GETTEXT => {
                let t = text_of(h).unwrap_or_default();
                let room = wp.min(i32::MAX as usize) as i32;
                if wide { put_wide(&t, lp as *mut u16, room) as isize } else { put_narrow(&t, lp as *mut u8, room) as isize }
            }
            WM_GETTEXTLENGTH => {
                let t = text_of(h).unwrap_or_default();
                if wide { t.len() as isize } else { narrowed(&t).len() as isize }
            }
            _ => return None,
        })
    }
}

pub(crate) type Messages = VecDeque<crate::Msg>;
