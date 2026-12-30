//! A program's handles: closing them, their two flags, second ones on the
//! same thing, and which of them a child is given.
//!
//! A handle is a number a program holds, good in that program and in no
//! other. Its high byte says what kind of thing it names, and each kind
//! has its own table: files in vfs.rs, sections here on the process
//! (`Process::mappings`), pipes in pipe.rs, sockets in socket.rs, and the
//! rest in `Table`. This is what they have in common.
//!
//! Events, semaphores and mutexes that no other program has seen are in
//! tables of the program's own (signals.rs), which are looked in as well.
//! Its timers and completion ports are kernel32's alone, and not here.
//!
//! What a call is told is a program's word. Every number is looked up in
//! the table of the program it is said to be good in, and each access is
//! no more than the handle it came from or the thing itself allows.
//!
//! No two of the tables are locked at once.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::job::Holder;
use crate::life::{may, Body, Strand};
use crate::process::Process;
use crate::signals::Signal;
use crate::thread::NoPreempt;

/// `handle(op, a, b)`; `vm::FAILED` and Windows' error where it is
/// refused. By `op`:
///
/// 0. closes handle `a`;
/// 1. `a`'s flags, `INHERIT` and `PROTECT`;
/// 2. sets those of them that `b` has in its high half to what it has in
///    its low;
/// 3. another handle on what one names: `a` is where a `Duplicate` is;
/// 4. what `a` is: its `Kind`, above bit 8 which sort of `Kind::Signal`
///    (`signals::What`), and above bit 32 what it allows;
/// 5. a new handle on the console: `a` is `CONSOLE_INPUT` or _OUTPUT;
/// 6. 1 if `a` and `b` are on one thing, and else 0.
pub const SYS_HANDLE: u64 = 112;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOACCESS: u32 = 998;

/// Given to a child that is started with handles inherited.
pub const INHERIT: u8 = 1;
/// Not to be closed.
pub const PROTECT: u8 = 2;

/// The marks, which kernel32 has too.
const SECTION_MARK: u32 = 0x1200_0000;
const CONSOLE_MARK: u32 = 0x4400_0000;
/// A process or a thread.
const LIFE_MARK: u32 = 0x5400_0000;
const JOB_MARK: u32 = 0x5500_0000;
/// A token: who a process runs as.
const TOKEN_MARK: u32 = 0x5600_0000;
const SOCKET_MARK: u32 = 0x6000_0000;
/// An event, a semaphore or a mutex: one with a place in the program's own
/// table, and one of the kernel's. A child is given the first sort too, at
/// the parent's number, and there the kernel has it and the table only keeps
/// the place.
pub const OWN_SIGNAL_MARK: u32 = 0x5900_0000;
const SIGNAL_MARK: u32 = 0x5A00_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Kind {
    File = 1,
    Section = 2,
    Pipe = 3,
    Socket = 4,
    Console = 5,
    Process = 6,
    Thread = 7,
    Signal = 8,
    Job = 9,
    Token = 10,
}

/// Whose table a number would be in. Not that there is such a handle.
#[derive(Clone, Copy)]
enum Place {
    File,
    Section,
    Pipe(usize),
    Socket,
    /// `Table`, here.
    Here,
    /// The program's own (signals.rs).
    Own,
}

fn place(p: &Process, h: u32) -> Option<Place> {
    Some(match h & 0xFF00_0000 {
        0 if h > 2 => Place::File,
        SECTION_MARK => Place::Section,
        CONSOLE_MARK | LIFE_MARK | JOB_MARK | TOKEN_MARK | SIGNAL_MARK => Place::Here,
        OWN_SIGNAL_MARK if with(p, |t| t.entries.contains_key(&h)) => Place::Here,
        OWN_SIGNAL_MARK => Place::Own,
        m if m == crate::syscall::PIPE_MARK as u32 => Place::Pipe(crate::syscall::pipe_slot(h as u64)?),
        SOCKET_MARK if h & 0x00FF_0000 == 0 => Place::Socket,
        _ => return None,
    })
}

/// Which side of the console a handle is on. A handle of the console's
/// says so itself, in the two bits above the lowest two.
pub const CONSOLE_INPUT: u64 = 1;
pub const CONSOLE_OUTPUT: u64 = 2;

/// What a program has for its three standard handles where nobody chose:
/// the console, by a handle for each.
pub const CONSOLES: [u64; 3] = [
    CONSOLE_MARK as u64 | CONSOLE_INPUT << 2,
    CONSOLE_MARK as u64 | CONSOLE_OUTPUT << 2,
    CONSOLE_MARK as u64 | 3 << 2,
];

/// To read and to write, in Windows' words for it.
const CONSOLE_ACCESS: u32 = 0xC000_0000;

/// What a handle in `Table` names.
#[derive(Clone)]
pub enum Object {
    Console,
    Process(Arc<Body>),
    Thread(Arc<Strand>),
    Signal(Arc<Signal>),
    Job(Arc<Holder>),
    /// Who a process runs as. There is one user and nothing is kept from
    /// them, so a token says the same of every process; it is an object
    /// so that a program can hold one, pass it on and let it go.
    Token(Arc<Body>),
}

/// What reading, writing, executing and everything mean of a token, as
/// Windows' own type for one says.
pub const TOKEN_GENERAL: [u32; 4] = [0x0002_001A, 0x0002_01E0, 0x0002_0005, 0x000F_01FF];

impl Object {
    fn kind(&self) -> Kind {
        match self {
            Object::Console => Kind::Console,
            Object::Process(_) => Kind::Process,
            Object::Thread(_) => Kind::Thread,
            Object::Signal(_) => Kind::Signal,
            Object::Job(_) => Kind::Job,
            Object::Token(_) => Kind::Token,
        }
    }

    /// Which one of its kind it is.
    fn which(&self) -> u64 {
        match self {
            Object::Console => 0,
            Object::Process(b) => Arc::as_ptr(b) as u64,
            Object::Thread(s) => Arc::as_ptr(s) as u64,
            Object::Signal(s) => Arc::as_ptr(s) as u64,
            Object::Job(j) => Arc::as_ptr(j) as u64,
            Object::Token(b) => Arc::as_ptr(b) as u64,
        }
    }

    /// The first number its handles may have, and how far apart they are.
    fn numbers(&self) -> (u32, u32) {
        match self {
            Object::Console => (CONSOLE_MARK, 0x10),
            Object::Process(_) | Object::Thread(_) => (LIFE_MARK | 4, 4),
            Object::Signal(_) => (SIGNAL_MARK | 4, 4),
            Object::Job(_) => (JOB_MARK | 4, 4),
            Object::Token(_) => (TOKEN_MARK | 4, 4),
        }
    }

    /// What asking for `access` comes to: the general rights said in the
    /// object's own, and a right that comes with another.
    pub fn rights(&self, access: u32) -> u32 {
        const ALL: u32 = 0x1000_0000;
        const MAXIMUM: u32 = 0x0200_0000;
        let all = match self {
            Object::Signal(s) => crate::signals::general(s.what)[3],
            Object::Job(_) => crate::job::GENERAL[3],
            Object::Token(_) => TOKEN_GENERAL[3],
            _ => may::ALL,
        };
        if access & (ALL | MAXIMUM) != 0 {
            return all;
        }
        let own = access & all;
        // GENERIC_READ, _WRITE and _EXECUTE, and the full right to ask,
        // which has the limited one in it.
        let (read, write, execute, ask, limited) = match self {
            Object::Console => return access,
            Object::Process(_) => (0x0002_0410, 0x0002_0BEA, 0x0012_1001,
                                   may::process::QUERY_INFORMATION, may::process::QUERY_LIMITED),
            Object::Thread(_) => (0x0002_0048, 0x0002_0437, 0x0012_1800,
                                  may::thread::QUERY_INFORMATION, may::thread::QUERY_LIMITED),
            Object::Signal(s) => {
                let [read, write, execute, _] = crate::signals::general(s.what);
                (read, write, execute, 0, 0)
            }
            Object::Job(_) => {
                let [read, write, execute, _] = crate::job::GENERAL;
                (read, write, execute, 0, 0)
            }
            Object::Token(_) => (TOKEN_GENERAL[0], TOKEN_GENERAL[1], TOKEN_GENERAL[2], 0, 0),
        };
        let own = [(31, read), (30, write), (29, execute)].iter()
            .fold(own, |own, &(bit, means)| if access >> bit & 1 != 0 { own | means } else { own });
        if own & ask != 0 { own | limited } else { own }
    }
}

#[derive(Clone)]
struct Entry {
    object: Object,
    access: u32,
}

#[derive(Default)]
pub struct Table {
    entries: BTreeMap<u32, Entry>,
    /// The flags of every handle that has any, of whichever kind.
    flags: BTreeMap<u32, u8>,
}

/// Runs with a process's table. Not to be switched away from: a system
/// call wanting it, with interrupts off, would wait for a thread that
/// cannot run.
fn with<T>(p: &Process, f: impl FnOnce(&mut Table) -> T) -> T {
    let _pinned = NoPreempt::new();
    let mut table = p.handles.lock();
    f(&mut table)
}

impl Table {
    /// Puts an entry at the first number of `mark` that is free, each of
    /// them `step` past the last.
    fn add(&mut self, first: u32, step: u32, entry: Entry) -> Option<u32> {
        // The numbers in use are in order, so the first gap in them is
        // found without trying each.
        let mut at = first;
        for (&h, _) in self.entries.range(first..=first | 0x00FF_FFFF) {
            if (h - first) % step != 0 {
                continue;
            }
            if h != at {
                break;
            }
            at += step;
        }
        if at & 0xFF00_0000 != first & 0xFF00_0000 {
            return None;
        }
        self.entries.insert(at, entry);
        Some(at)
    }
}

/// A program's own number for a handle, as thirty-two bits: Windows
/// promises that they fit, and programs keep them so.
fn number(h: u64) -> Result<u32, u32> {
    u32::try_from(h).map_err(|_| ERROR_INVALID_HANDLE)
}

/// What an open handle is and what it allows, in its own kind's terms.
pub fn about(p: &Process, h: u32) -> Option<(Kind, u32)> {
    Some(match place(p, h)? {
        Place::File => (Kind::File, crate::vfs::info_in(h as u64, p.id)?.0),
        Place::Section => (Kind::Section, p.mapping(h as u64 & 0x00FF_FFFF)?.access),
        Place::Pipe(slot) => (Kind::Pipe, crate::pipe::is_open(slot, p.id)?),
        Place::Socket => (Kind::Socket, crate::socket::is_open(h as u64, p.id).then_some(0)?),
        Place::Here => with(p, |t| t.entries.get(&h).map(|e| (e.object.kind(), e.access)))?,
        Place::Own => (Kind::Signal, p.signals.allows(h)?),
    })
}

/// Whether what a handle of `Kind::Signal` is on is an event, or which else.
fn sort(p: &Process, h: u32) -> Option<crate::signals::What> {
    match with(p, |t| t.entries.get(&h).map(|e| e.object.clone())) {
        Some(Object::Signal(s)) => Some(s.what),
        Some(_) => None,
        None => p.signals.sort(h),
    }
}

/// A new handle of a process's.
pub fn add(p: &Process, object: Object, access: u32, inherit: bool) -> Result<u32, u32> {
    let (first, step) = object.numbers();
    let h = with(p, |t| {
        let h = t.add(first, step, Entry { object, access })?;
        if inherit {
            t.flags.insert(h, INHERIT);
        }
        Some(h)
    });
    h.ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

/// What a handle of the running program's names, and what it allows. -1
/// is its process and -2 this thread, and they allow everything.
pub fn named(h: u64) -> Result<(Object, u32), u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    if let Some(object) = pseudo(p, h) {
        return Ok((object, may::ALL));
    }
    let h = number(h)?;
    let entry = with(p, |t| t.entries.get(&h).map(|e| (e.object.clone(), e.access)));
    if entry.is_none() && h & 0xFF00_0000 == OWN_SIGNAL_MARK {
        return crate::signals::moved(p, h).ok_or(ERROR_INVALID_HANDLE);
    }
    entry.ok_or(ERROR_INVALID_HANDLE)
}

/// -1 is the process whose handles are asked about. -2 is a thread, and
/// the only one it can mean is the one that asks.
fn pseudo(of: &Process, h: u64) -> Option<Object> {
    match h as i64 {
        -1 => Some(Object::Process(of.body.clone())),
        -2 => crate::life::this_strand().map(Object::Thread),
        _ => None,
    }
}

/// Which thing a handle is on: its kind, and a number that no other of the
/// kind has while there is a handle on it.
fn which(p: &Process, h: u64) -> Result<(Kind, u64), u32> {
    let n = match pseudo(p, h) {
        Some(_) => 0,
        None => number(h)?,
    };
    let found = match place(p, n) {
        Some(Place::File) => crate::vfs::which(h, p.id).map(|w| (Kind::File, w)),
        Some(Place::Section) => p.mapping(h & 0x00FF_FFFF).map(|held| (Kind::Section, held.region)),
        Some(Place::Pipe(slot)) => crate::pipe::which(slot, p.id).map(|w| (Kind::Pipe, w)),
        Some(Place::Socket) => crate::socket::which(h, p.id).map(|w| (Kind::Socket, w)),
        // One of its own that has not moved is no other's.
        _ => return named(h).map(|(object, _)| (object.kind(), object.which())),
    };
    found.ok_or(ERROR_INVALID_HANDLE)
}

fn flags(p: &Process, h: u32) -> u8 {
    match with(p, |t| t.flags.get(&h).copied()) {
        None if h & 0xFF00_0000 == OWN_SIGNAL_MARK => p.signals.flags(h),
        flags => flags.unwrap_or(0),
    }
}

fn set_flags(p: &Process, h: u32, mask: u8, bits: u8) {
    with(p, |t| {
        let now = (t.flags.get(&h).copied().unwrap_or(0) & !mask) | (bits & mask);
        if now == 0 {
            t.flags.remove(&h);
        } else {
            t.flags.insert(h, now);
        }
    })
}

/// A handle has been closed some way of its kind's own: its flags are not
/// the next one's to have that number.
pub fn closed(p: &Process, h: u64) {
    if let Ok(h) = number(h) {
        with(p, |t| t.flags.remove(&h));
    }
}

/// Closes a handle of a process's, whatever it is.
pub fn close(p: &Process, h: u32) -> Result<(), u32> {
    if flags(p, h) & PROTECT != 0 {
        return Err(ERROR_INVALID_HANDLE);
    }
    let done = match place(p, h).ok_or(ERROR_INVALID_HANDLE)? {
        Place::File => crate::vfs::close_in(p.id, h as u64),
        Place::Section => match p.take_mapping(h as u64 & 0x00FF_FFFF) {
            Some(region) => crate::shm::close(region),
            None => false,
        },
        Place::Pipe(slot) => crate::pipe::close_in(slot, p.id),
        Place::Socket => crate::socket::close_in(h as u64, p.id).is_some(),
        // Dropped once the table is unlocked, like anything taken out of it.
        Place::Here => {
            let gone = with(p, |t| t.entries.remove(&h));
            if gone.is_some() && h & 0xFF00_0000 == OWN_SIGNAL_MARK {
                p.signals.keep(h, false);
            }
            gone.is_some()
        }
        Place::Own => p.signals.close(h),
    };
    closed(p, h as u64);
    if done { Ok(()) } else { Err(ERROR_INVALID_HANDLE) }
}

/// Another handle on what `from`'s handle names, for `to`, which may be
/// the same process. It allows `access`, in that kind's own terms, or what
/// the first does.
pub fn duplicate(from: &Process, h: u32, to: &Process, access: Option<u32>) -> Result<u32, u32> {
    let made = match place(from, h).ok_or(ERROR_INVALID_HANDLE)? {
        Place::File => crate::vfs::duplicate(h as u64, from.id, to.id, access).map_err(|e| e.win32())?,
        Place::Section => {
            let held = from.hold_section(h as u64 & 0x00FF_FFFF, access)?;
            SECTION_MARK as u64 | to.add_mapping(held)
        }
        Place::Pipe(slot) => {
            crate::syscall::PIPE_MARK | crate::pipe::duplicate(slot, from.id, to.id, access)? as u64
        }
        // Kept off the network is kept off everybody's sockets.
        Place::Socket if to.offline => return Err(ERROR_ACCESS_DENIED),
        Place::Socket => crate::socket::duplicate(h as u64, from.id, to.id).map_err(|f| match f {
            crate::socket::Fault::NotSocket => ERROR_INVALID_HANDLE,
            _ => ERROR_NOT_ENOUGH_MEMORY,
        })?,
        Place::Here => {
            let entry = with(from, |t| t.entries.get(&h).cloned()).ok_or(ERROR_INVALID_HANDLE)?;
            duplicate_entry(entry, h, to, access)? as u64
        }
        Place::Own => duplicate_entry(own(from, h)?, h, to, access)? as u64,
    };
    number(made)
}

/// One of a program's own, which from now on is the kernel's.
fn own(p: &Process, h: u32) -> Result<Entry, u32> {
    let (signal, access) = p.signals.share(p, h)?;
    let object = Object::Signal(signal);
    // The program's word for it, so in the bounds of what there is.
    let access = object.rights(access);
    Ok(Entry { object, access })
}

fn duplicate_entry(mut entry: Entry, h: u32, to: &Process, access: Option<u32>) -> Result<u32, u32> {
    // More than the first allows is had only where the object would give
    // it to whoever gets this one.
    if let Some(access) = access {
        let access = entry.object.rights(access);
        if access & !entry.access != 0 && !crate::life::may_open(to, &entry.object, access) {
            return Err(ERROR_ACCESS_DENIED);
        }
        entry.access = access;
    }
    let (mut first, step) = entry.object.numbers();
    if let Object::Console = entry.object {
        // Of the same side, which is in the number.
        first |= 0x10 | (h & 0xC);
    }
    with(to, |t| t.add(first, step, entry)).ok_or(ERROR_NOT_ENOUGH_MEMORY)
}

/// A child's own of one of its parent's standard handles, with the first's
/// flags. The program's word for the number may be of nothing at all.
pub fn copy_to(from: &Process, h: u64, to: &Process) -> Option<u64> {
    let h = number(h).ok()?;
    let made = duplicate(from, h, to, None).ok()?;
    set_flags(to, made, INHERIT | PROTECT, flags(from, h));
    Some(made as u64)
}

/// The three standard handles that are the console's. Marked for a child,
/// as Windows' are: a program that starts another with handles inherited
/// means for it to be heard.
pub fn give_consoles(p: &Process) {
    with(p, |t| {
        for h in CONSOLES {
            t.entries.insert(h as u32, Entry { object: Object::Console, access: CONSOLE_ACCESS });
            t.flags.insert(h as u32, INHERIT);
        }
    });
}

/// The program is over: what it still has here is let go.
pub fn close_all(p: &Process) {
    let all = with(p, core::mem::take);
    drop(all);
}

// ---- a child's ---------------------------------------------------------------

/// Whether a list of handles to pass on is one: each open and marked for
/// it, and none twice. What Windows says to any other is error 87.
pub fn check_list(from: &Process, list: &[u32]) -> Result<(), u32> {
    let sound = list.iter().enumerate().all(|(i, &h)| {
        flags(from, h) & INHERIT != 0 && about(from, h).is_some() && !list[..i].contains(&h)
    });
    if sound { Ok(()) } else { Err(ERROR_INVALID_PARAMETER) }
}

/// Gives a child its parent's handles, at the same numbers: those listed,
/// or with no list every one that is marked for it.
pub fn pass_on(from: &Process, to: &Process, list: Option<&[u32]>) {
    let marked: Vec<u32> = match list {
        Some(list) => list.to_vec(),
        None => with(from, |t| t.flags.iter().filter(|(_, f)| **f & INHERIT != 0).map(|(&h, _)| h).collect::<Vec<_>>())
            .into_iter()
            .chain(from.signals.marked())
            .collect(),
    };
    for h in marked {
        let Some(place) = place(from, h) else { continue };
        let done = match place {
            Place::File => crate::vfs::inherit(h as u64, from.id, to.id),
            Place::Section => match from.hold_section(h as u64 & 0x00FF_FFFF, None) {
                Ok(held) => to.put_mapping(h as u64 & 0x00FF_FFFF, held),
                Err(_) => false,
            },
            Place::Pipe(slot) => crate::pipe::inherit(slot, from.id, to.id),
            Place::Socket if to.offline => false,
            Place::Socket => crate::socket::inherit(h as u64, from.id, to.id),
            Place::Here | Place::Own => {
                let entry = match place {
                    Place::Own => own(from, h).ok(),
                    _ => with(from, |t| t.entries.get(&h).cloned()),
                };
                let there = entry.is_some();
                if let Some(entry) = entry {
                    with(to, |t| t.entries.insert(h, entry));
                    if h & 0xFF00_0000 == OWN_SIGNAL_MARK {
                        to.signals.keep(h, true);
                    }
                }
                there
            }
        };
        // One that is inherited is marked itself. A parent's other thread
        // may have closed it meanwhile, and then there is none.
        if done {
            set_flags(to, h, INHERIT, INHERIT);
        }
    }
}

// ---- the call ----------------------------------------------------------------

/// What a program asks for another handle with. The processes are handles
/// too, or -1 for its own; with `CLOSE_SOURCE` there need be none to give
/// it to.
#[repr(C)]
#[derive(Clone, Copy)]
struct Duplicate {
    from: u64,
    source: u64,
    to: u64,
    /// What it is to allow, unless `SAME_ACCESS`.
    access: u32,
    options: u32,
}

const CLOSE_SOURCE: u32 = 1;
const SAME_ACCESS: u32 = 2;
/// The new one is marked for a child. Not one of Windows' options, whose
/// call has a place of its own for it.
const INHERITED: u32 = 0x100;

/// A process whose handles are to be reached: the caller's own, or another
/// that stays for as long as this does.
enum Reached<'a> {
    Own(&'a Process),
    Other(crate::process::Pinned),
}

impl core::ops::Deref for Reached<'_> {
    type Target = Process;
    fn deref(&self) -> &Process {
        match self {
            Reached::Own(p) => p,
            Reached::Other(p) => p,
        }
    }
}

/// By a handle to it that allows its handles to be reached.
fn reach(me: &Process, h: u64) -> Result<Reached<'_>, u32> {
    match named(h)? {
        (Object::Process(_), access) if access & may::process::DUP_HANDLE == 0 => Err(ERROR_ACCESS_DENIED),
        (Object::Process(body), _) if body.pid == me.body.pid => Ok(Reached::Own(me)),
        (Object::Process(body), _) => crate::process::pin(&body).map(Reached::Other).ok_or(ERROR_ACCESS_DENIED),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

fn duplicate_call(at: u64) -> Result<u64, u32> {
    let me = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let mut bytes = [0u8; core::mem::size_of::<Duplicate>()];
    if !crate::vm::copy_from_user(&mut bytes, at) {
        return Err(ERROR_NOACCESS);
    }
    let ask = unsafe { (bytes.as_ptr() as *const Duplicate).read_unaligned() };
    let from = reach(me, ask.from)?;
    let pseudo = pseudo(&from, ask.source);
    let source = match pseudo {
        Some(_) => 0,
        None => number(ask.source)?,
    };
    let closes = ask.options & CLOSE_SOURCE != 0;
    let made = if ask.to == 0 && closes && about(&from, source).is_some() {
        // Into no process: it is only closed.
        Ok(0)
    } else {
        reach(me, ask.to).and_then(|to| {
            let access = (ask.options & SAME_ACCESS == 0).then_some(ask.access);
            let made = match pseudo {
                Some(object) => duplicate_entry(Entry { object, access: may::ALL }, 0, &to, access)?,
                None => duplicate(&from, source, &to, access)?,
            };
            if ask.options & INHERITED != 0 {
                set_flags(&to, made, INHERIT, INHERIT);
            }
            Ok(made as u64)
        })
    };
    // Whatever came of the rest. One that is not to be closed is not, and
    // that is no error.
    if closes && source != 0 {
        let _ = close(&from, source);
    }
    made
}

/// `SYS_HANDLE`.
pub fn call(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    match op {
        0 => close(p, number(a)?).map(|_| 0),
        1 | 2 => {
            let h = number(a)?;
            about(p, h).ok_or(ERROR_INVALID_HANDLE)?;
            if op == 2 {
                set_flags(p, h, (b >> 32) as u8 & (INHERIT | PROTECT), b as u8);
            }
            Ok(flags(p, h) as u64)
        }
        3 => duplicate_call(a),
        4 => {
            let h = number(a)?;
            let (kind, access) = about(p, h).ok_or(ERROR_INVALID_HANDLE)?;
            let sort = match kind {
                Kind::Signal => sort(p, h).ok_or(ERROR_INVALID_HANDLE)? as u64,
                _ => 0,
            };
            Ok(kind as u64 | sort << 8 | (access as u64) << 32)
        }
        5 => {
            if !matches!(a, CONSOLE_INPUT | CONSOLE_OUTPUT) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let entry = Entry { object: Object::Console, access: CONSOLE_ACCESS };
            with(p, |t| t.add(CONSOLE_MARK | 0x10 | (a as u32) << 2, 0x10, entry))
                .map(|h| h as u64)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)
        }
        6 => Ok((which(p, a)? == which(p, b)?) as u64),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
