//! `dbghelp.dll`: naming addresses and walking stacks, from what is in
//! memory.
//!
//! IL2CPP's GameAssembly.dll imports `SymInitialize` and `SymFromAddr`,
//! and Unity's player looks up a dozen more by name - `StackWalk64`,
//! `SymGetModuleInfo64`, `UnDecorateSymbolName` and the rest - to write a
//! readable stack trace when something goes wrong. A trace is the most
//! useful thing a crash leaves behind, so this library does the work
//! rather than refusing it.
//!
//! What is real:
//!
//! - Stack walks (see `walk.rs`), over the function tables in each
//!   image, through kernel32's `RtlLookupFunctionEntry` and
//!   `RtlVirtualUnwind`.
//! - Names, from export tables. There are no PDBs here and nothing to
//!   read one with, so an address is named the way Windows' dbghelp names
//!   it in a module without one: after the nearest exported function at
//!   or below it, with the distance as the displacement. Modules report
//!   SymExport as their symbol type, which is the truth about where the
//!   names came from.
//! - The module list, from kernel32's K32* (psapi) functions. kernel32
//!   itself is absent from it: on Muninn it is a shim, not a PE image,
//!   so an address in it has no module and no name.
//! - Options and the search path, stored and handed back. The path is
//!   never searched, since there is nothing to search it for.
//! - `UnDecorateSymbolName`, for the common shapes of Microsoft's
//!   decorated names (see `undname.rs`).
//! - `SymSrvGetFileIndexInfo`, which asks nothing of a symbol server: it
//!   reads a file's own header (see `index.rs`).
//!
//! What is refused: line numbers (`SymGetLineFromAddr64`), which only a
//! PDB holds. It fails the way Windows' does for a module without line
//! information.
//!
//! dbghelp is documented as single-threaded - callers are told to
//! serialise their calls - but a crash handler on one thread and a logger
//! on another do not always listen, so the state is behind a lock all
//! the same. Nothing calls out of this library while holding it.

#![no_std]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

mod index;
mod mem;
mod pe;
mod undname;
mod walk;

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(code: u32);
    pub(crate) fn VirtualQuery(at: *const c_void, into: *mut c_void, size: usize) -> usize;
    pub(crate) fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *mut c_void;
    pub(crate) fn RtlVirtualUnwind(
        kind: u32, base: u64, pc: u64, entry: *mut c_void, context: *mut u8,
        handler_data: *mut *mut c_void, establisher: *mut u64, pointers: *mut c_void,
    ) -> *mut c_void;
}

pub(crate) fn set_error(code: u32) {
    unsafe { SetLastError(code) }
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_INVALID_ADDRESS: u32 = 487;

const SYMOPT_UNDNAME: u32 = 0x0000_0002;
const SYMOPT_DEFERRED_LOADS: u32 = 0x0000_0004;

const SLMFLAG_VIRTUAL: u32 = 0x1;

// SYM_TYPE.
const SYM_NONE: u32 = 0;
const SYM_EXPORT: u32 = 4;
const SYM_VIRTUAL: u32 = 8;

const SYMFLAG_EXPORT: u32 = 0x0000_0200;
const SYM_TAG_PUBLIC_SYMBOL: u32 = 10;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

// ---- state -------------------------------------------------------------

const SESSIONS: usize = 4;
const MODULES: usize = 128;
const SEARCH: usize = 1024;
const IMAGE: usize = 260;
const NAME: usize = 32;

/// A module as `SymLoadModule64` or an invading `SymInitialize`
/// recorded it. Strings are NUL-terminated.
#[derive(Clone, Copy)]
struct Module {
    used: bool,
    session: usize,
    virtual_: bool,
    base: u64,
    size: u32,
    name: [u16; NAME],
    path: [u16; IMAGE],
}

/// One `SymInitialize`d process handle. Windows keys its sessions by the
/// handle's value; so does this.
#[derive(Clone, Copy)]
struct Session {
    used: bool,
    handle: usize,
    invade: bool,
    search: [u16; SEARCH],
}

struct State {
    sessions: [Session; SESSIONS],
    modules: [Module; MODULES],
}

struct Locked {
    busy: AtomicBool,
    state: UnsafeCell<State>,
}

// Every access goes through `with`, which holds `busy`.
unsafe impl Sync for Locked {}

const NO_MODULE: Module =
    Module { used: false, session: 0, virtual_: false, base: 0, size: 0, name: [0; NAME], path: [0; IMAGE] };
const NO_SESSION: Session = Session { used: false, handle: 0, invade: false, search: [0; SEARCH] };

static STATE: Locked = Locked {
    busy: AtomicBool::new(false),
    state: UnsafeCell::new(State { sessions: [NO_SESSION; SESSIONS], modules: [NO_MODULE; MODULES] }),
};

/// The options word. Process-wide in Windows' dbghelp too - SymSetOptions
/// takes no process - and starts as SYMOPT_UNDNAME | SYMOPT_DEFERRED_LOADS,
/// the two Microsoft documents as on by default.
static OPTIONS: AtomicU32 = AtomicU32::new(SYMOPT_UNDNAME | SYMOPT_DEFERRED_LOADS);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    while STATE.busy.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    let r = f(unsafe { &mut *STATE.state.get() });
    STATE.busy.store(false, Ordering::Release);
    r
}

fn session_of(st: &State, process: Handle) -> Option<usize> {
    st.sessions.iter().position(|s| s.used && s.handle == process as usize)
}

/// The recorded module containing `at`, as (slot, base, size, virtual).
fn recorded(st: &State, session: usize, at: u64) -> Option<(usize, u64, u32, bool)> {
    st.modules.iter().enumerate().find_map(|(k, m)| {
        (m.used && m.session == session && at >= m.base && at - m.base < m.size.max(1) as u64)
            .then_some((k, m.base, m.size, m.virtual_))
    })
}

fn copy_z(into: &mut [u16], from: &[u16]) {
    let n = from.len().min(into.len() - 1);
    into[..n].copy_from_slice(&from[..n]);
    into[n] = 0;
}

fn len_z(s: &[u16]) -> usize {
    s.iter().position(|&c| c == 0).unwrap_or(s.len())
}

/// Records a module, unless one is already recorded at that base.
fn record(
    st: &mut State, session: usize, base: u64, size: u32, name: &[u16], path: &[u16], virtual_: bool,
) -> Result<(), u32> {
    if st.modules.iter().any(|m| m.used && m.session == session && m.base == base) {
        return Err(ERROR_SUCCESS);
    }
    let Some(m) = st.modules.iter_mut().find(|m| !m.used) else {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    };
    m.used = true;
    m.session = session;
    m.virtual_ = virtual_;
    m.base = base;
    m.size = size;
    copy_z(&mut m.name, name);
    copy_z(&mut m.path, path);
    Ok(())
}

/// Records every module loaded in the process that is not recorded yet:
/// what `SymInitialize` with fInvadeProcess does, and `SymRefreshModuleList`.
fn invade(process: Handle) {
    let mut list = [core::ptr::null_mut(); pe::MAX_MODULES];
    let n = pe::modules(&mut list);
    let mut path = [0u16; IMAGE];
    for &m in &list[..n] {
        let Some((base, size)) = pe::extent(m) else { continue };
        let k = pe::path(m, &mut path);
        let full = &path[..k];
        let name = pe::stem(full);
        let _ = with(|st| match session_of(st, process) {
            Some(s) => record(st, s, base, size, name, full, false),
            None => Ok(()),
        });
    }
}

/// The module containing `at` for this process. A session that invaded
/// the process looks again at the live list when the address is in no
/// module it recorded, so a library loaded after `SymInitialize` - which
/// is when a crash handler usually gets to run - is still found.
fn find(process: Handle, at: u64) -> Result<(usize, u64, u32, bool), u32> {
    let first = with(|st| {
        let s = session_of(st, process).ok_or(ERROR_INVALID_HANDLE)?;
        Ok::<_, u32>((recorded(st, s, at), st.sessions[s].invade))
    })?;
    match first {
        (Some(hit), _) => Ok(hit),
        (None, false) => Err(ERROR_MOD_NOT_FOUND),
        (None, true) => {
            invade(process);
            with(|st| {
                let s = session_of(st, process).ok_or(ERROR_INVALID_HANDLE)?;
                recorded(st, s, at).ok_or(ERROR_MOD_NOT_FOUND)
            })
        }
    }
}

/// ASCII or Latin-1 in, UTF-16 out, NUL-terminated and truncated to fit.
/// Returns the length.
fn widen(from: *const u8, into: &mut [u16]) -> usize {
    let mut n = 0;
    if !from.is_null() {
        while n + 1 < into.len() {
            let c = unsafe { *from.add(n) };
            if c == 0 {
                break;
            }
            into[n] = c as u16;
            n += 1;
        }
    }
    into[n] = 0;
    n
}

/// A NUL-terminated UTF-16 string read into `into`, truncated to fit.
fn read_wide(from: *const u16, into: &mut [u16]) -> usize {
    let mut n = 0;
    if !from.is_null() {
        while n + 1 < into.len() {
            let c = unsafe { from.add(n).read_unaligned() };
            if c == 0 {
                break;
            }
            into[n] = c;
            n += 1;
        }
    }
    into[n] = 0;
    n
}

/// UTF-16 to a narrow buffer of `room` bytes, NUL-terminated; anything
/// outside ASCII becomes `?`, which is what a conversion to the ANSI code
/// page does with a character it lacks.
fn narrow_to(from: &[u16], into: *mut u8, room: usize) {
    if into.is_null() || room == 0 {
        return;
    }
    let n = from.len().min(room - 1);
    for (k, &c) in from[..n].iter().enumerate() {
        unsafe { *into.add(k) = if c < 0x80 { c as u8 } else { b'?' } };
    }
    unsafe { *into.add(n) = 0 };
}

fn wide_to(from: &[u16], into: *mut u16, room: usize) {
    if into.is_null() || room == 0 {
        return;
    }
    let n = from.len().min(room - 1);
    for (k, &c) in from[..n].iter().enumerate() {
        unsafe { into.add(k).write_unaligned(c) };
    }
    unsafe { into.add(n).write_unaligned(0) };
}

// ---- sessions, options, search path ---------------------------------------

fn initialize(process: Handle, search: Option<&[u16]>, invade_now: bool) -> i32 {
    let ok = with(|st| {
        // Initialising the same handle again starts it over rather than
        // failing: the player and GameAssembly each initialise, and the
        // second has every reason to expect what the first got.
        let k = match session_of(st, process) {
            Some(k) => k,
            None => match st.sessions.iter().position(|s| !s.used) {
                Some(k) => k,
                None => return false,
            },
        };
        let s = &mut st.sessions[k];
        s.used = true;
        s.handle = process as usize;
        s.invade = invade_now;
        match search {
            Some(path) => copy_z(&mut s.search, path),
            None => copy_z(&mut s.search, &[b'.' as u16]),
        }
        true
    });
    if !ok {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    if invade_now {
        invade(process);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymInitialize(process: Handle, search: *const u8, invade: i32) -> i32 {
    let mut path = [0u16; SEARCH];
    let n = widen(search, &mut path);
    initialize(process, (!search.is_null()).then_some(&path[..n]), invade != 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymInitializeW(process: Handle, search: *const u16, invade: i32) -> i32 {
    let mut path = [0u16; SEARCH];
    let n = read_wide(search, &mut path);
    initialize(process, (!search.is_null()).then_some(&path[..n]), invade != 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymCleanup(process: Handle) -> i32 {
    let ok = with(|st| {
        let Some(k) = session_of(st, process) else { return false };
        st.sessions[k].used = false;
        for m in st.modules.iter_mut().filter(|m| m.session == k) {
            m.used = false;
        }
        true
    });
    if !ok {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymSetOptions(options: u32) -> u32 {
    OPTIONS.store(options, Ordering::Relaxed);
    options
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetOptions() -> u32 {
    OPTIONS.load(Ordering::Relaxed)
}

fn set_search(process: Handle, path: Option<&[u16]>) -> i32 {
    let ok = with(|st| {
        let Some(k) = session_of(st, process) else { return false };
        copy_z(&mut st.sessions[k].search, path.unwrap_or(&[b'.' as u16]));
        true
    });
    if !ok {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymSetSearchPath(process: Handle, search: *const u8) -> i32 {
    let mut path = [0u16; SEARCH];
    let n = widen(search, &mut path);
    set_search(process, (!search.is_null()).then_some(&path[..n]))
}

#[unsafe(no_mangle)]
pub extern "system" fn SymSetSearchPathW(process: Handle, search: *const u16) -> i32 {
    let mut path = [0u16; SEARCH];
    let n = read_wide(search, &mut path);
    set_search(process, (!search.is_null()).then_some(&path[..n]))
}

/// The search path, copied out under the lock; its length is returned.
fn get_search(process: Handle, into: &mut [u16; SEARCH]) -> Option<usize> {
    with(|st| {
        let k = session_of(st, process)?;
        *into = st.sessions[k].search;
        Some(len_z(into))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetSearchPath(process: Handle, into: *mut u8, room: u32) -> i32 {
    let mut path = [0u16; SEARCH];
    let Some(n) = get_search(process, &mut path) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if into.is_null() || room == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    narrow_to(&path[..n], into, room as usize);
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetSearchPathW(process: Handle, into: *mut u16, room: u32) -> i32 {
    let mut path = [0u16; SEARCH];
    let Some(n) = get_search(process, &mut path) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if into.is_null() || room == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    wide_to(&path[..n], into, room as usize);
    1
}

// ---- modules ---------------------------------------------------------------

/// `SymLoadModule*`: records a module and returns its base.
///
/// A base of zero means "where it is loaded", which is looked up by name
/// in the process's module list; a module that is not loaded cannot be
/// placed, since placing it would mean reading the file's headers, and
/// fails with ERROR_MOD_NOT_FOUND. A module recorded already returns zero
/// with ERROR_SUCCESS, as Microsoft documents. A virtual module
/// (SLMFLAG_VIRTUAL) is recorded with whatever base and size it is given.
fn load(process: Handle, image: &[u16], module: &[u16], base: u64, size: u32, flags: u32) -> u64 {
    let virtual_ = flags & SLMFLAG_VIRTUAL != 0;
    if with(|st| session_of(st, process)).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let (mut base, mut size) = (base, size);
    let mut path = [0u16; IMAGE];
    copy_z(&mut path, image);
    if base == 0 {
        if virtual_ || image.is_empty() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let Some((m, b, s)) = pe::module_named(image) else {
            set_error(ERROR_MOD_NOT_FOUND);
            return 0;
        };
        base = b;
        if size == 0 {
            size = s;
        }
        let k = pe::path(m, &mut path[..IMAGE - 1]);
        if k > 0 {
            path[k] = 0;
        }
    } else if !virtual_ {
        if let Some((m, b, s)) = pe::module_at(base) {
            if b == base {
                if size == 0 {
                    size = s;
                }
                if image.is_empty() {
                    let k = pe::path(m, &mut path[..IMAGE - 1]);
                    path[k] = 0;
                }
            }
        }
        if size == 0 {
            size = pe::image(base).map_or(0, |i| i.size);
        }
    }
    let full = &path[..len_z(&path)];
    let name = if module.is_empty() { pe::stem(full) } else { module };
    match with(|st| match session_of(st, process) {
        Some(s) => record(st, s, base, size, name, full, virtual_),
        None => Err(ERROR_INVALID_HANDLE),
    }) {
        Ok(()) => base,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn SymLoadModule64(
    process: Handle, _file: Handle, image: *const u8, module: *const u8, base: u64, size: u32,
) -> u64 {
    let mut i = [0u16; IMAGE];
    let mut m = [0u16; NAME];
    let ni = widen(image, &mut i);
    let nm = widen(module, &mut m);
    load(process, &i[..ni], &m[..nm], base, size, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymLoadModuleEx(
    process: Handle, _file: Handle, image: *const u8, module: *const u8, base: u64, size: u32,
    _data: *mut c_void, flags: u32,
) -> u64 {
    let mut i = [0u16; IMAGE];
    let mut m = [0u16; NAME];
    let ni = widen(image, &mut i);
    let nm = widen(module, &mut m);
    load(process, &i[..ni], &m[..nm], base, size, flags)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymLoadModuleExW(
    process: Handle, _file: Handle, image: *const u16, module: *const u16, base: u64, size: u32,
    _data: *mut c_void, flags: u32,
) -> u64 {
    let mut i = [0u16; IMAGE];
    let mut m = [0u16; NAME];
    let ni = read_wide(image, &mut i);
    let nm = read_wide(module, &mut m);
    load(process, &i[..ni], &m[..nm], base, size, flags)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymUnloadModule64(process: Handle, base: u64) -> i32 {
    let r = with(|st| {
        let s = session_of(st, process).ok_or(ERROR_INVALID_HANDLE)?;
        let m = st.modules.iter_mut().find(|m| m.used && m.session == s && m.base == base);
        match m {
            Some(m) => {
                m.used = false;
                Ok(())
            }
            None => Err(ERROR_MOD_NOT_FOUND),
        }
    });
    match r {
        Ok(()) => 1,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn SymRefreshModuleList(process: Handle) -> i32 {
    if with(|st| session_of(st, process)).is_none() {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    invade(process);
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetModuleBase64(process: Handle, at: u64) -> u64 {
    match find(process, at) {
        Ok((_, base, _, _)) => base,
        Err(code) => {
            set_error(code);
            0
        }
    }
}

/// The function-table entry covering an address: kernel32's lookup,
/// which reads the image's `.pdata`. Handed to `StackWalk64` as its
/// FunctionTableAccessRoutine by nearly every caller.
#[unsafe(no_mangle)]
pub extern "system" fn SymFunctionTableAccess64(_process: Handle, at: u64) -> *mut c_void {
    let mut base = 0u64;
    unsafe { RtlLookupFunctionEntry(at, &mut base, core::ptr::null_mut()) }
}

// IMAGEHLP_MODULE64 and IMAGEHLP_MODULEW64: the offsets that differ
// between the two, and the sizes of each version of each. The first
// version this accepts ends after LoadedImageName; the last adds
// MachineType.
const MODULE_BASE: usize = 8;
const MODULE_IMAGE_SIZE: usize = 16;
const MODULE_STAMP: usize = 20;
const MODULE_CHECKSUM: usize = 24;
const MODULE_SYMBOLS: usize = 28;
const MODULE_SYM_TYPE: usize = 32;
const MODULE_NAME: usize = 36;

struct ModuleLayout {
    smallest: u32,
    full: u32,
    char_size: usize,
    image_name: usize,
    loaded_image_name: usize,
    machine: usize,
}

const NARROW_MODULE: ModuleLayout =
    ModuleLayout { smallest: 584, full: 1680, char_size: 1, image_name: 68, loaded_image_name: 324, machine: 1672 };
const WIDE_MODULE: ModuleLayout =
    ModuleLayout { smallest: 1128, full: 3264, char_size: 2, image_name: 100, loaded_image_name: 612, machine: 3252 };

fn module_info(process: Handle, at: u64, info: *mut u8, layout: &ModuleLayout) -> i32 {
    if info.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let size = unsafe { (info as *const u32).read_unaligned() };
    if size < layout.smallest {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let (slot, base, image_size, virtual_) = match find(process, at) {
        Ok(hit) => hit,
        Err(code) => {
            set_error(code);
            return 0;
        }
    };
    let mut name = [0u16; NAME];
    let mut path = [0u16; IMAGE];
    with(|st| {
        name = st.modules[slot].name;
        path = st.modules[slot].path;
    });
    let image = pe::image(base);
    let fill = size.min(layout.full) as usize;
    unsafe {
        for k in 4..fill {
            *info.add(k) = 0;
        }
        let put32 = |at: usize, v: u32| (info.add(at) as *mut u32).write_unaligned(v);
        (info.add(MODULE_BASE) as *mut u64).write_unaligned(base);
        put32(MODULE_IMAGE_SIZE, image_size);
        let sym_type = match &image {
            Some(i) => {
                put32(MODULE_STAMP, i.stamp);
                put32(MODULE_CHECKSUM, i.checksum);
                put32(MODULE_SYMBOLS, i.export_count());
                if fill >= layout.machine + 4 {
                    put32(layout.machine, i.machine as u32);
                }
                SYM_EXPORT
            }
            None if virtual_ => SYM_VIRTUAL,
            None => SYM_NONE,
        };
        put32(MODULE_SYM_TYPE, sym_type);
        let n = &name[..len_z(&name)];
        let p = &path[..len_z(&path)];
        if layout.char_size == 1 {
            narrow_to(n, info.add(MODULE_NAME), NAME);
            narrow_to(p, info.add(layout.image_name), 256);
            narrow_to(p, info.add(layout.loaded_image_name), 256);
        } else {
            wide_to(n, info.add(MODULE_NAME) as *mut u16, NAME);
            wide_to(p, info.add(layout.image_name) as *mut u16, 256);
            wide_to(p, info.add(layout.loaded_image_name) as *mut u16, 256);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetModuleInfo64(process: Handle, at: u64, info: *mut u8) -> i32 {
    module_info(process, at, info, &NARROW_MODULE)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetModuleInfoW64(process: Handle, at: u64, info: *mut u8) -> i32 {
    module_info(process, at, info, &WIDE_MODULE)
}

type EnumModulesNarrow = extern "system" fn(*const u8, u64, *mut c_void) -> i32;
type EnumModulesWide = extern "system" fn(*const u16, u64, *mut c_void) -> i32;

/// `SymEnumerateModules64`: each recorded module's name and base. Each
/// entry is copied out under the lock and the callback called without
/// it, so a callback may call back into this library.
fn enumerate_recorded(process: Handle, mut each: impl FnMut(&[u16], u64) -> bool) -> i32 {
    let Some(session) = with(|st| session_of(st, process)) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    for k in 0..MODULES {
        let mut name = [0u16; NAME];
        let found = with(|st| {
            let m = &st.modules[k];
            (m.used && m.session == session).then(|| {
                name = m.name;
                m.base
            })
        });
        if let Some(base) = found {
            if !each(&name[..len_z(&name) + 1], base) {
                break;
            }
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymEnumerateModules64(
    process: Handle, callback: Option<EnumModulesNarrow>, context: *mut c_void,
) -> i32 {
    let Some(callback) = callback else {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    enumerate_recorded(process, |name, base| {
        let mut narrow = [0u8; NAME];
        narrow_to(&name[..name.len() - 1], narrow.as_mut_ptr(), NAME);
        callback(narrow.as_ptr(), base, context) != 0
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn SymEnumerateModulesW64(
    process: Handle, callback: Option<EnumModulesWide>, context: *mut c_void,
) -> i32 {
    let Some(callback) = callback else {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    enumerate_recorded(process, |name, base| callback(name.as_ptr(), base, context) != 0)
}

type EnumLoadedNarrow = extern "system" fn(*const u8, u64, u32, *mut c_void) -> i32;
type EnumLoadedWide = extern "system" fn(*const u16, u64, u32, *mut c_void) -> i32;

/// `EnumerateLoadedModules64`: every module loaded in the process, by
/// full path, base and size, straight from the module list. Needs no
/// `SymInitialize`, on Windows or here.
fn enumerate_loaded(mut each: impl FnMut(&[u16], u64, u32) -> bool) -> i32 {
    let mut list = [core::ptr::null_mut(); pe::MAX_MODULES];
    let n = pe::modules(&mut list);
    let mut path = [0u16; IMAGE];
    for &m in &list[..n] {
        let Some((base, size)) = pe::extent(m) else { continue };
        let k = pe::path(m, &mut path[..IMAGE - 1]);
        path[k] = 0;
        if !each(&path[..k + 1], base, size) {
            break;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn EnumerateLoadedModules64(
    _process: Handle, callback: Option<EnumLoadedNarrow>, context: *mut c_void,
) -> i32 {
    let Some(callback) = callback else {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    enumerate_loaded(|path, base, size| {
        let mut narrow = [0u8; IMAGE];
        narrow_to(&path[..path.len() - 1], narrow.as_mut_ptr(), IMAGE);
        callback(narrow.as_ptr(), base, size, context) != 0
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn EnumerateLoadedModulesW64(
    _process: Handle, callback: Option<EnumLoadedWide>, context: *mut c_void,
) -> i32 {
    let Some(callback) = callback else {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    enumerate_loaded(|path, base, size| callback(path.as_ptr(), base, size, context) != 0)
}

// ---- symbols ---------------------------------------------------------------

/// The name an address goes by: the nearest export at or below it in
/// its module, undecorated when SYMOPT_UNDNAME is set (as Windows does
/// for the public symbols it reports).
struct Named {
    address: u64,
    module: u64,
    ordinal: u32,
    text: [u8; 512],
    len: usize,
}

fn name_of(process: Handle, at: u64) -> Result<Named, u32> {
    let (_, base, _, _) = find(process, at)?;
    let image = pe::image(base).ok_or(ERROR_INVALID_ADDRESS)?;
    let export = image.nearest_export(at).ok_or(ERROR_INVALID_ADDRESS)?;
    let raw = unsafe { core::slice::from_raw_parts(export.name, export.len) };
    let mut named = Named { address: export.address, module: base, ordinal: export.ordinal, text: [0; 512], len: 0 };
    if raw.first() == Some(&b'?') && SymGetOptions() & SYMOPT_UNDNAME != 0 {
        named.len = undname::undecorate(raw, undname::NAME_ONLY, &mut named.text);
    } else {
        let n = raw.len().min(named.text.len() - 1);
        named.text[..n].copy_from_slice(&raw[..n]);
        named.len = n;
    }
    Ok(named)
}

// SYMBOL_INFO and SYMBOL_INFOW: the same layout but for the width of
// Name, and the same size - 88 bytes, which SizeOfStruct must say.
const SYMBOL_INFO_SIZE: u32 = 88;

fn from_addr(process: Handle, at: u64, displacement: *mut u64, info: *mut u8, wide: bool) -> i32 {
    if info.is_null() || unsafe { (info as *const u32).read_unaligned() } != SYMBOL_INFO_SIZE {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let named = match name_of(process, at) {
        Ok(n) => n,
        Err(code) => {
            set_error(code);
            return 0;
        }
    };
    unsafe {
        let put32 = |off: usize, v: u32| (info.add(off) as *mut u32).write_unaligned(v);
        let put64 = |off: usize, v: u64| (info.add(off) as *mut u64).write_unaligned(v);
        let room = (info.add(80) as *const u32).read_unaligned() as usize;
        put32(4, 0); // TypeIndex
        put64(8, 0); // Reserved
        put64(16, 0);
        put32(24, named.ordinal); // Index
        put32(28, 0); // Size: unknown without a PDB
        put64(32, named.module); // ModBase
        put32(40, SYMFLAG_EXPORT);
        put64(48, 0); // Value
        put64(56, named.address);
        put32(64, 0); // Register
        put32(68, 0); // Scope
        put32(72, SYM_TAG_PUBLIC_SYMBOL);
        // Name holds MaxNameLen characters, its terminator included.
        let n = if room == 0 { 0 } else { named.len.min(room - 1) };
        if room > 0 {
            for k in 0..n {
                if wide {
                    (info.add(84 + k * 2) as *mut u16).write_unaligned(named.text[k] as u16);
                } else {
                    *info.add(84 + k) = named.text[k];
                }
            }
            if wide {
                (info.add(84 + n * 2) as *mut u16).write_unaligned(0);
            } else {
                *info.add(84 + n) = 0;
            }
        }
        put32(76, n as u32); // NameLen
        if !displacement.is_null() {
            displacement.write_unaligned(at - named.address);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn SymFromAddr(process: Handle, at: u64, displacement: *mut u64, info: *mut u8) -> i32 {
    from_addr(process, at, displacement, info, false)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymFromAddrW(process: Handle, at: u64, displacement: *mut u64, info: *mut u8) -> i32 {
    from_addr(process, at, displacement, info, true)
}

/// The older call, over IMAGEHLP_SYMBOL64: Address at 8, Size at 16,
/// Flags at 20, MaxNameLength at 24 and Name at 28. MaxNameLength does
/// not count the terminator - the structure's own one-byte Name is the
/// room for it.
#[unsafe(no_mangle)]
pub extern "system" fn SymGetSymFromAddr64(process: Handle, at: u64, displacement: *mut u64, symbol: *mut u8) -> i32 {
    if symbol.is_null() || unsafe { (symbol as *const u32).read_unaligned() } < 28 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let named = match name_of(process, at) {
        Ok(n) => n,
        Err(code) => {
            set_error(code);
            return 0;
        }
    };
    unsafe {
        (symbol.add(8) as *mut u64).write_unaligned(named.address);
        (symbol.add(16) as *mut u32).write_unaligned(0);
        (symbol.add(20) as *mut u32).write_unaligned(SYMFLAG_EXPORT);
        let room = (symbol.add(24) as *const u32).read_unaligned() as usize;
        let n = named.len.min(room);
        for k in 0..n {
            *symbol.add(28 + k) = named.text[k];
        }
        *symbol.add(28 + n) = 0;
        if !displacement.is_null() {
            displacement.write_unaligned(at - named.address);
        }
    }
    1
}

/// Line numbers live only in a PDB, and there is none. FALSE, with
/// ERROR_MOD_NOT_FOUND for an address in no module and otherwise
/// ERROR_INVALID_ADDRESS - what Windows' dbghelp says of an address it
/// has no line record for.
fn no_line(process: Handle, at: u64) -> i32 {
    match find(process, at) {
        Ok(_) => set_error(ERROR_INVALID_ADDRESS),
        Err(code) => set_error(code),
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetLineFromAddr64(process: Handle, at: u64, _displacement: *mut u32, _line: *mut u8) -> i32 {
    no_line(process, at)
}

#[unsafe(no_mangle)]
pub extern "system" fn SymGetLineFromAddrW64(process: Handle, at: u64, _displacement: *mut u32, _line: *mut u8) -> i32 {
    no_line(process, at)
}

// ---- undecoration ------------------------------------------------------------

/// Returns the length written, without the terminator; zero, with
/// ERROR_INVALID_PARAMETER, when there is nowhere to write.
#[unsafe(no_mangle)]
pub extern "system" fn UnDecorateSymbolName(name: *const u8, out: *mut u8, room: u32, flags: u32) -> u32 {
    if name.is_null() || out.is_null() || room == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut len = 0;
    while len < 4096 && unsafe { *name.add(len) } != 0 {
        len += 1;
    }
    let input = unsafe { core::slice::from_raw_parts(name, len) };
    let output = unsafe { core::slice::from_raw_parts_mut(out, room as usize) };
    undname::undecorate(input, flags, output) as u32
}

#[unsafe(no_mangle)]
pub extern "system" fn UnDecorateSymbolNameW(name: *const u16, out: *mut u16, room: u32, flags: u32) -> u32 {
    if name.is_null() || out.is_null() || room == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut narrow = [0u8; 1024];
    let mut len = 0;
    loop {
        let c = unsafe { name.add(len).read_unaligned() };
        if c == 0 {
            break;
        }
        if c >= 0x80 || len + 1 >= narrow.len() {
            // Not a decorated name - those are ASCII - so it is copied as
            // it stands.
            let mut n = 0;
            while n + 1 < room as usize {
                let c = unsafe { name.add(n).read_unaligned() };
                if c == 0 {
                    break;
                }
                unsafe { out.add(n).write_unaligned(c) };
                n += 1;
            }
            unsafe { out.add(n).write_unaligned(0) };
            return n as u32;
        }
        narrow[len] = c as u8;
        len += 1;
    }
    let mut text = [0u8; 1024];
    let n = undname::undecorate(&narrow[..len], flags, &mut text);
    let n = n.min(room as usize - 1);
    for (k, &c) in text[..n].iter().enumerate() {
        unsafe { out.add(k).write_unaligned(c as u16) };
    }
    unsafe { out.add(n).write_unaligned(0) };
    n as u32
}

// ---- version -------------------------------------------------------------

/// API_VERSION: major, minor, revision (API_VERSION_NUMBER, 12 in the
/// current dbghelp.h) and a reserved word.
#[repr(C)]
pub struct ApiVersion {
    major: u16,
    minor: u16,
    revision: u16,
    reserved: u16,
}

struct Shared(UnsafeCell<ApiVersion>);
unsafe impl Sync for Shared {}

// A pointer to it is handed out, and a caller may write through it; that
// is why it is a cell and not a constant.
static VERSION: Shared = Shared(UnsafeCell::new(ApiVersion { major: 10, minor: 0, revision: 12, reserved: 0 }));

#[unsafe(no_mangle)]
pub extern "system" fn ImagehlpApiVersion() -> *mut ApiVersion {
    VERSION.0.get()
}

/// The library's version, whatever the caller says it was built for:
/// what it is does not change with what it is asked to be.
#[unsafe(no_mangle)]
pub extern "system" fn ImagehlpApiVersionEx(_wanted: *mut ApiVersion) -> *mut ApiVersion {
    VERSION.0.get()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}

/// A process written to a file, for a debugger. There is no such writer here,
/// and it says so: Chromium's second crash handler takes that for an answer,
/// and one that cannot be found for the end of the world.
#[unsafe(no_mangle)]
pub extern "system" fn MiniDumpWriteDump(
    _process: Handle, _id: u32, _file: Handle, _kind: u32, _exception: *const u8, _streams: *const u8, _callback: *const u8,
) -> i32 {
    // An HRESULT, as this one function has it: ERROR_NOT_SUPPORTED.
    set_error(0x8007_0032);
    0
}
