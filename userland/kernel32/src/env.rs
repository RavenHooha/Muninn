//! The environment: `NAME=VALUE` strings one after another, each closed
//! by a zero and the whole by one more.
//!
//! It is kept as that block, on the process's heap, in the order Windows
//! keeps it: by name, letters as capitals. It grows as it needs to; there
//! is no most. The parameters block's Environment points at it, for the
//! programs that read it there.
//!
//! It begins as what the program's parent gave it. A program nobody's
//! program started - the shell's, the suite's - has the variables a
//! Windows process starts with (`Env::defaults`).
//!
//! What each call answers, and what it leaves in a buffer that is too
//! small, was asked of Windows 11 on 2026-12-29.

use super::*;
use core::cmp::Ordering as Order;

const EINVAL: u32 = 87;
const ENOENV: u32 = 203;
const ENOMEM: u32 = 8;
const EQUALS: u16 = b'=' as u16;
const PERCENT: u16 = b'%' as u16;

// ---- memory for a while -------------------------------------------------

/// A run of units on the process's heap, freed when it goes.
pub struct Run<T: Copy> {
    pub at: *mut T,
    len: usize,
}

impl<T: Copy> Run<T> {
    pub fn new(len: usize) -> Option<Run<T>> {
        let bytes = len.max(1).checked_mul(core::mem::size_of::<T>())?;
        let at = heap::alloc(heap::process_heap(), 0, bytes) as *mut T;
        if at.is_null() { None } else { Some(Run { at, len }) }
    }

    pub fn all(&self) -> &[T] {
        unsafe { core::slice::from_raw_parts(self.at, self.len) }
    }

    /// Only the first `len` of them.
    pub fn cut(mut self, len: usize) -> Run<T> {
        self.len = self.len.min(len);
        self
    }

    /// The memory, which is the caller's to free from now on.
    pub fn give(self) -> *mut T {
        let at = self.at;
        core::mem::forget(self);
        at
    }
}

impl<T: Copy> Drop for Run<T> {
    fn drop(&mut self) {
        heap::free(self.at as *mut u8);
    }
}

/// The characters of a string, without its zero.
pub unsafe fn text<'a>(s: *const u16) -> &'a [u16] {
    unsafe {
        let mut n = 0;
        while s.add(n).read_volatile() != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(s, n)
    }
}

/// An ANSI string as UTF-16, without its zero.
pub unsafe fn widened(s: *const u8) -> Option<Run<u16>> {
    unsafe {
        let mut n = 0;
        while s.add(n).read_volatile() != 0 {
            n += 1;
        }
        widened_bytes(s, n)
    }
}

/// A block of ANSI strings, without the last of its zeros.
pub unsafe fn widened_block(s: *const u8) -> Option<Run<u16>> {
    unsafe {
        let mut n = 0;
        while s.add(n).read_volatile() != 0 {
            while s.add(n).read_volatile() != 0 {
                n += 1;
            }
            n += 1;
        }
        widened_bytes(s, n)
    }
}

unsafe fn widened_bytes(s: *const u8, n: usize) -> Option<Run<u16>> {
    unsafe {
        let mut out = Run::<u16>::new(n)?;
        if n != 0 {
            let made = MultiByteToWideChar(0, 0, s, n as i32, out.at, n as i32);
            if made <= 0 {
                return None;
            }
            out.len = made as usize;
        }
        Some(out)
    }
}

/// UTF-16 as the ANSI page has it, a zero in the text included.
pub fn narrowed(s: &[u16]) -> Option<Run<u8>> {
    let null = core::ptr::null;
    if s.is_empty() {
        return Run::new(0);
    }
    unsafe {
        let n = WideCharToMultiByte(0, 0, s.as_ptr(), s.len() as i32, core::ptr::null_mut(), 0, null(),
                                    core::ptr::null_mut());
        let out = Run::<u8>::new(n.max(0) as usize)?;
        let made = WideCharToMultiByte(0, 0, s.as_ptr(), s.len() as i32, out.at, n, null(), core::ptr::null_mut());
        if n > 0 && made == n { Some(out) } else { None }
    }
}

// ---- the block ------------------------------------------------------------

struct Env {
    at: *mut u16,
    /// Units in use, each string's zero counted and the last one not.
    used: usize,
    room: usize,
}

static LOCK: AtomicU32 = AtomicU32::new(0);
static mut BLOCK: Env = Env { at: core::ptr::null_mut(), used: 0, room: 0 };

fn with<R>(f: impl FnOnce(&mut Env) -> R) -> R {
    mutex_lock(&LOCK, u64::MAX);
    let env = unsafe { &mut *(&raw mut BLOCK) };
    if env.at.is_null() {
        env.begin();
    }
    let answer = f(env);
    mutex_unlock(&LOCK);
    answer
}

/// One string of a block: where it starts, where its `=` is and where it
/// ends (its zero).
#[derive(Clone, Copy)]
struct Entry {
    start: usize,
    equals: usize,
    end: usize,
}

/// The string that starts at `start`, if the block has not ended. The
/// first character belongs to the name whatever it is: `=C:` is one.
fn entry(all: &[u16], start: usize) -> Option<Entry> {
    if start >= all.len() || all[start] == 0 {
        return None;
    }
    let end = (start..all.len()).find(|&i| all[i] == 0).unwrap_or(all.len());
    let equals = (start + 1..end).find(|&i| all[i] == EQUALS).unwrap_or(end);
    Some(Entry { start, equals, end })
}

/// How two names are ordered: unit by unit, letters as capitals.
fn order(a: &[u16], b: &[u16]) -> Order {
    let capitals = |s: &[u16], i: usize| s.get(i).map(|&c| codepage::upper(c));
    let mut i = 0;
    loop {
        match (capitals(a, i), capitals(b, i)) {
            (None, None) => return Order::Equal,
            (x, y) if x != y => return x.cmp(&y),
            _ => i += 1,
        }
    }
}

impl Env {
    fn all(&self) -> &[u16] {
        if self.at.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(self.at, self.used) } }
    }

    fn find(&self, name: &[u16]) -> Option<Entry> {
        let all = self.all();
        let mut at = 0;
        while let Some(e) = entry(all, at) {
            if order(&all[e.start..e.equals], name) == Order::Equal {
                return Some(e);
            }
            at = e.end + 1;
        }
        None
    }

    fn value(&self, name: &[u16]) -> Option<&[u16]> {
        let e = self.find(name)?;
        Some(&self.all()[(e.equals + 1).min(e.end)..e.end])
    }

    /// Where a new name goes: before the first that comes after it.
    fn place(&self, name: &[u16]) -> usize {
        let all = self.all();
        let mut at = 0;
        while let Some(e) = entry(all, at) {
            if order(&all[e.start..e.equals], name) == Order::Greater {
                return at;
            }
            at = e.end + 1;
        }
        at
    }

    /// `parts` in the place of the units from `from` to `to`. False, and
    /// nothing changed, if there is no memory.
    fn splice(&mut self, from: usize, to: usize, parts: &[&[u16]]) -> bool {
        let new: usize = parts.iter().map(|p| p.len()).sum();
        let used = self.used - (to - from) + new;
        unsafe {
            if used + 2 > self.room {
                let room = (used + 2).max(self.room * 2).max(2048);
                let Some(fresh) = Run::<u16>::new(room) else { return false };
                let fresh = fresh.give();
                if !self.at.is_null() {
                    core::ptr::copy_nonoverlapping(self.at, fresh, from);
                    core::ptr::copy_nonoverlapping(self.at.add(to), fresh.add(from + new), self.used - to);
                    heap::free(self.at as *mut u8);
                }
                self.at = fresh;
                self.room = room;
            } else {
                core::ptr::copy(self.at.add(to), self.at.add(from + new), self.used - to);
            }
            let mut at = from;
            for p in parts {
                core::ptr::copy_nonoverlapping(p.as_ptr(), self.at.add(at), p.len());
                at += p.len();
            }
            // Two, so that a block with nothing in it is one as well.
            self.at.add(used).write(0);
            self.at.add(used + 1).write(0);
        }
        self.used = used;
        process::environment_is(self.at, (used + 1) * 2);
        true
    }

    /// Sets, or with no value removes. A name that is there keeps its
    /// spelling and its place.
    fn set(&mut self, name: &[u16], value: Option<&[u16]>) -> bool {
        match (self.find(name), value) {
            (Some(e), Some(v)) if e.equals < e.end => self.splice(e.equals + 1, e.end, &[v]),
            (Some(e), Some(v)) => self.splice(e.end, e.end, &[&[EQUALS], v]),
            (Some(e), None) => self.splice(e.start, e.end + 1, &[]),
            (None, Some(v)) => {
                let at = self.place(name);
                self.splice(at, at, &[name, &[EQUALS], v, &[0]])
            }
            (None, None) => true,
        }
    }

    fn begin(&mut self) {
        match process::environment_given() {
            Some(given) => {
                self.splice(0, 0, &[given]);
            }
            None => self.defaults(),
        }
    }

    /// Sets a variable from bytes, for the ones below.
    fn put(&mut self, name: &[u8], value: &[u8]) {
        let mut n = [0u16; 32];
        let mut v = [0u16; 96];
        for (to, &b) in n.iter_mut().zip(name) {
            *to = b as u16;
        }
        for (to, &b) in v.iter_mut().zip(value) {
            *to = b as u16;
        }
        self.set(&n[..name.len()], Some(&v[..value.len()]));
    }

    /// The variables a Windows process starts with, saying what is true
    /// here and spelling every place the way the calls that name it do:
    /// with its drive, as `GetCurrentDirectory`, `GetTempPath`,
    /// `GetWindowsDirectory` and `GetSystemDirectory` do.
    ///
    /// The user's profile is the root of drive C: (shell32's folders.rs
    /// says why), so `USERPROFILE` is `C:\`, `HOMEDRIVE` and `HOMEPATH` add
    /// up to it, and `LOCALAPPDATA` and `APPDATA` are the folders
    /// `SHGetKnownFolderPath` gives for FOLDERID_LocalAppData and
    /// FOLDERID_RoamingAppData - shell32 reads the profile from here, so the
    /// two cannot disagree. The temporary directory and the system directory
    /// are the root as well, where Muninn's own system libraries are;
    /// `SystemRoot` and `windir` are the Windows directory (`windows_dir`).
    /// `COMPUTERNAME`, and `USERDOMAIN` on a machine in no domain, are the
    /// NetBIOS name, made from the one host name the registry keeps
    /// (machine.rs). USERNAME is the name advapi32's GetUserName gives: the
    /// one user there is. DXVK_CONFIG_FILE is Muninn's own: DXVK looks for
    /// its settings in the current directory, which is each program's, and
    /// the machine has one file of them.
    fn defaults(&mut self) {
        let windir = wanted_by_putty::windows_dir();
        self.put(b"SystemRoot", windir);
        self.put(b"windir", windir);
        const FIXED: [(&[u8], &[u8]); 14] = [
            (b"SystemDrive", b"C:"), (b"TEMP", b"C:\\"), (b"TMP", b"C:\\"),
            (b"USERPROFILE", b"C:\\"), (b"HOMEDRIVE", b"C:"), (b"HOMEPATH", b"\\"), (b"PATH", b"C:\\"),
            (b"LOCALAPPDATA", b"C:\\AppData\\Local"), (b"APPDATA", b"C:\\AppData\\Roaming"),
            (b"ProgramData", b"C:\\ProgramData"), (b"ALLUSERSPROFILE", b"C:\\ProgramData"),
            (b"ProgramFiles", b"C:\\Program Files"), (b"USERNAME", b"muninn"),
            (b"DXVK_CONFIG_FILE", b"C:\\dxvk.conf"),
        ];
        for (name, value) in FIXED {
            self.put(name, value);
        }
        let mut name = [0u8; 64];
        if let Some(n) = machine::netbios_name(&mut name) {
            self.put(b"COMPUTERNAME", &name[..n]);
            self.put(b"USERDOMAIN", &name[..n]);
        }
    }
}

/// The strings, without the last zero, for a child to have.
pub fn copy() -> Option<Run<u16>> {
    with(|env| {
        let copy = Run::new(env.used)?;
        unsafe { core::ptr::copy_nonoverlapping(env.at, copy.at, env.used) };
        Some(copy)
    })
}

/// A variable's value, for this library's own questions.
pub fn value_of(name: &[u8]) -> Option<Run<u16>> {
    let mut wide = [0u16; 64];
    for (to, &b) in wide.iter_mut().zip(name) {
        *to = b as u16;
    }
    with(|env| {
        let value = env.value(&wide[..name.len()])?;
        let copy = Run::new(value.len())?;
        unsafe { core::ptr::copy_nonoverlapping(value.as_ptr(), copy.at, value.len()) };
        Some(copy)
    })
}

// ---- by name ----------------------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32 {
    if name.is_null() {
        set_error(ENOENV);
        return 0;
    }
    with(|env| unsafe {
        let Some(value) = env.value(text(name)) else {
            set_error(ENOENV);
            return 0;
        };
        let n = value.len();
        if into.is_null() || room as usize <= n {
            if !into.is_null() && room != 0 {
                into.write_unaligned(0);
            }
            return n as u32 + 1;
        }
        core::ptr::copy_nonoverlapping(value.as_ptr() as *const u8, into as *mut u8, n * 2);
        into.add(n).write_unaligned(0);
        n as u32
    })
}

/// As the wide one, but that it leaves a buffer that is too small alone.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetEnvironmentVariableA(name: *const u8, into: *mut u8, room: u32) -> u32 {
    if name.is_null() {
        set_error(ENOENV);
        return 0;
    }
    let Some(name) = (unsafe { widened(name) }) else {
        set_error(ENOMEM);
        return 0;
    };
    let Some(value) = with(|env| env.value(name.all()).map(narrowed)) else {
        set_error(ENOENV);
        return 0;
    };
    let Some(value) = value else {
        set_error(ENOMEM);
        return 0;
    };
    if into.is_null() || room as usize <= value.len {
        return value.len as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(value.at, into, value.len);
        into.add(value.len).write(0);
    }
    value.len as u32
}

fn set(name: &[u16], value: Option<&[u16]>) -> i32 {
    // An `=` can only be a name's first character.
    if name.is_empty() || name[1..].contains(&EQUALS) {
        set_error(EINVAL);
        return 0;
    }
    if !with(|env| env.set(name, value)) {
        set_error(ENOMEM);
        return 0;
    }
    1
}

/// With no value it removes the variable, and one that is not there is
/// removed as well as any.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32 {
    if name.is_null() {
        set_error(EINVAL);
        return 0;
    }
    unsafe { set(text(name), if value.is_null() { None } else { Some(text(value)) }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> i32 {
    if name.is_null() {
        set_error(EINVAL);
        return 0;
    }
    unsafe {
        let name = widened(name);
        let given = if value.is_null() { None } else { Some(widened(value)) };
        match (name, given) {
            (Some(name), None) => set(name.all(), None),
            (Some(name), Some(Some(value))) => set(name.all(), Some(value.all())),
            _ => {
                set_error(ENOMEM);
                0
            }
        }
    }
}

// ---- all of it ----------------------------------------------------------------

/// A copy, the caller's own until it is freed.
#[unsafe(no_mangle)]
pub extern "win64" fn GetEnvironmentStringsW() -> *mut u16 {
    let copy = with(|env| {
        if env.at.is_null() {
            return None;
        }
        let copy = Run::<u16>::new(env.used + 2)?;
        unsafe { core::ptr::copy_nonoverlapping(env.at, copy.at, env.used + 2) };
        Some(copy)
    });
    match copy {
        Some(copy) => copy.give(),
        None => {
            set_error(ENOMEM);
            core::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetEnvironmentStringsA() -> *mut u8 {
    let copy = with(|env| {
        if env.at.is_null() {
            return None;
        }
        narrowed(unsafe { core::slice::from_raw_parts(env.at, env.used + 2) })
    });
    match copy {
        Some(copy) => copy.give(),
        None => {
            set_error(ENOMEM);
            core::ptr::null_mut()
        }
    }
}

/// The name before there were two: the narrow one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetEnvironmentStrings() -> *mut u8 {
    GetEnvironmentStringsA()
}

#[unsafe(no_mangle)]
pub extern "win64" fn FreeEnvironmentStringsW(block: *mut u16) -> i32 {
    if !block.is_null() {
        heap::free(block as *mut u8);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn FreeEnvironmentStringsA(block: *mut u8) -> i32 {
    FreeEnvironmentStringsW(block as *mut u16)
}

/// How many units a block is, its last zero not counted; none if one of
/// its strings has no `=`.
unsafe fn measured(block: *const u16) -> Option<usize> {
    unsafe {
        let mut at = 0;
        while block.add(at).read_volatile() != 0 {
            let line = text(block.add(at));
            if !line[1..].contains(&EQUALS) {
                return None;
            }
            at += line.len() + 1;
        }
        Some(at)
    }
}

/// Another environment in this one's place, in the order it came in.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetEnvironmentStringsW(block: *const u16) -> i32 {
    let n = if block.is_null() { None } else { unsafe { measured(block) } };
    let Some(n) = n else {
        set_error(EINVAL);
        return 0;
    };
    let new = unsafe { core::slice::from_raw_parts(block, n) };
    if !with(|env| env.splice(0, env.used, &[new])) {
        set_error(ENOMEM);
        return 0;
    }
    1
}

// ---- %NAME% ---------------------------------------------------------------------

/// Hands `put` the pieces of `from` with its variables' values in place:
/// a piece, and whether it is a value, which is written whole or not at
/// all. A name that is not set stays as it was written, and its second
/// percent sign may begin another.
fn expanded(env: &Env, from: &[u16], put: &mut dyn FnMut(&[u16], bool)) {
    let mut i = 0;
    while i < from.len() {
        if from[i] == PERCENT {
            if let Some(end) = (i + 1..from.len()).find(|&j| from[j] == PERCENT) {
                if let Some(value) = env.value(&from[i + 1..end]) {
                    put(value, true);
                    i = end + 1;
                } else {
                    put(&from[i..end], false);
                    i = end;
                }
                continue;
            }
        }
        let next = (i + 1..from.len()).find(|&j| from[j] == PERCENT).unwrap_or(from.len());
        put(&from[i..next], false);
        i = next;
    }
}

/// Returns the characters the whole takes, its zero included, whether or
/// not they fitted. What fits is written.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExpandEnvironmentStringsW(from: *const u16, into: *mut u16, room: u32) -> u32 {
    if from.is_null() {
        set_error(EINVAL);
        return 0;
    }
    let room = if into.is_null() { 0 } else { room as usize };
    let (mut needed, mut at, mut full) = (1usize, 0usize, false);
    with(|env| unsafe {
        expanded(env, text(from), &mut |piece, whole| {
            needed += piece.len();
            let left = room.saturating_sub(at + 1);
            let take = if full || (whole && piece.len() > left) { 0 } else { piece.len().min(left) };
            full |= take < piece.len();
            core::ptr::copy_nonoverlapping(piece.as_ptr() as *const u8, into.add(at) as *mut u8, take * 2);
            at += take;
        });
        if room != 0 {
            into.add(at).write_unaligned(0);
        }
    });
    needed as u32
}

/// The narrow one wants room for one more than it needs, asks for that
/// much, and writes nothing when there is less.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExpandEnvironmentStringsA(from: *const u8, into: *mut u8, room: u32) -> u32 {
    if from.is_null() {
        set_error(EINVAL);
        return 0;
    }
    let made = unsafe { widened(from) }.and_then(|from| {
        let mut n = 0;
        with(|env| {
            expanded(env, from.all(), &mut |piece, _| n += piece.len());
            let out = Run::<u16>::new(n)?;
            let mut at = 0;
            expanded(env, from.all(), &mut |piece, _| unsafe {
                core::ptr::copy_nonoverlapping(piece.as_ptr(), out.at.add(at), piece.len());
                at += piece.len();
            });
            narrowed(out.all())
        })
    });
    let Some(made) = made else {
        set_error(ENOMEM);
        return 0;
    };
    let needed = made.len + 1;
    if into.is_null() || room as usize <= needed {
        if !into.is_null() && room != 0 {
            unsafe { into.write(0) };
        }
        return needed as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(made.at, into, made.len);
        into.add(made.len).write(0);
    }
    needed as u32
}

// ---- as a C program has it ----------------------------------------------------------

/// `environ` for a program whose C runtime is this library: an array of
/// pointers to its own copies of the strings, ending in a null one. The
/// ones whose names begin with `=` are the system's and are left out, as
/// a C runtime leaves them out. Made once, when it is first asked for.
pub fn narrow_array() -> *mut *mut u8 {
    static ARRAY: AtomicUsize = AtomicUsize::new(0);
    static MAKING: AtomicU32 = AtomicU32::new(0);
    static mut NONE: [*mut u8; 1] = [core::ptr::null_mut()];
    mutex_lock(&MAKING, u64::MAX);
    let mut at = ARRAY.load(Ordering::Acquire);
    if at == 0 {
        at = make_array().map_or(&raw mut NONE as usize, |a| a as usize);
        ARRAY.store(at, Ordering::Release);
    }
    mutex_unlock(&MAKING);
    at as *mut *mut u8
}

fn make_array() -> Option<*mut *mut u8> {
    let strings = GetEnvironmentStringsA();
    if strings.is_null() {
        return None;
    }
    unsafe {
        let each = |f: &mut dyn FnMut(*mut u8)| {
            let mut at = strings;
            while at.read_volatile() != 0 {
                if at.read() != b'=' {
                    f(at);
                }
                while at.read_volatile() != 0 {
                    at = at.add(1);
                }
                at = at.add(1);
            }
        };
        let mut n = 0;
        each(&mut |_| n += 1);
        let array = Run::<*mut u8>::new(n + 1)?.give();
        let mut i = 0;
        each(&mut |s| {
            array.add(i).write(s);
            i += 1;
        });
        array.add(n).write(core::ptr::null_mut());
        Some(array)
    }
}
