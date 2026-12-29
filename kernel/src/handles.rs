//! A program's handles: closing them, their two flags, second ones on the
//! same thing, and which of them a child is given.
//!
//! A handle is a number a program holds, good in that program and in no
//! other. Its high byte says what kind of thing it names, and each kind
//! has its own table: files in vfs.rs, sections here on the process
//! (`Process::mappings`), pipes in pipe.rs, sockets in socket.rs, and the
//! rest in `Table`. This is what they have in common.
//!
//! Events, semaphores and the like that no other program has seen are
//! kernel32's own, and so are its completion ports: those are not here.
//!
//! What a call is told is a program's word. Every number is looked up in
//! the table of the program it is said to be good in, and each access is
//! no more than the handle it came from or the thing itself allows.
//!
//! No two of the tables are locked at once.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::process::{Held, Process};
use crate::thread::NoPreempt;

/// `handle(op, a, b)`; `vm::FAILED` and Windows' error where it is
/// refused. By `op`:
///
/// 0. closes handle `a`;
/// 1. `a`'s flags, `INHERIT` and `PROTECT`;
/// 2. sets those of them that `b` has in its high half to what it has in
///    its low;
/// 3. another handle on what one names: `a` is where a `Duplicate` is;
/// 4. what `a` is: its `Kind`, and above bit 32 what it allows;
/// 5. a new handle on the console: `a` is `CONSOLE_INPUT` or _OUTPUT.
pub const SYS_HANDLE: u64 = 112;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOACCESS: u32 = 998;

/// Given to a child that is started with handles inherited.
pub const INHERIT: u8 = 1;
/// Not to be closed.
pub const PROTECT: u8 = 2;

/// The marks, which kernel32 has too.
const SECTION_MARK: u32 = 0x1200_0000;
const CONSOLE_MARK: u32 = 0x4400_0000;
const SOCKET_MARK: u32 = 0x6000_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Kind {
    File = 1,
    Section = 2,
    Pipe = 3,
    Socket = 4,
    Console = 5,
}

/// The kind a number says it is. Not that there is such a handle.
fn kind(h: u32) -> Option<Kind> {
    Some(match h & 0xFF00_0000 {
        0 if h > 2 => Kind::File,
        SECTION_MARK => Kind::Section,
        CONSOLE_MARK => Kind::Console,
        m if m == crate::syscall::PIPE_MARK as u32 => Kind::Pipe,
        SOCKET_MARK if h & 0x00FF_0000 == 0 => Kind::Socket,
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
enum Object {
    Console,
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
    let kind = kind(h)?;
    let access = match kind {
        Kind::File => crate::vfs::info_in(h as u64, p.id)?.0,
        Kind::Section => p.mapping(h as u64 & 0x00FF_FFFF)?.access,
        Kind::Pipe => crate::pipe::is_open(crate::syscall::pipe_slot(h as u64)?, p.id)?,
        Kind::Socket => crate::socket::is_open(h as u64, p.id).then_some(0)?,
        Kind::Console => with(p, |t| t.entries.get(&h).map(|e| e.access))?,
    };
    Some((kind, access))
}

fn flags(p: &Process, h: u32) -> u8 {
    with(p, |t| t.flags.get(&h).copied().unwrap_or(0))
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
    let done = match kind(h).ok_or(ERROR_INVALID_HANDLE)? {
        Kind::File => crate::vfs::close_in(p.id, h as u64),
        Kind::Section => match p.take_mapping(h as u64 & 0x00FF_FFFF) {
            Some(region) => crate::shm::close(region),
            None => false,
        },
        Kind::Pipe => crate::syscall::pipe_slot(h as u64).is_some_and(|s| crate::pipe::close_in(s, p.id)),
        Kind::Socket => crate::socket::close_in(h as u64, p.id).is_some(),
        Kind::Console => with(p, |t| t.entries.remove(&h)).is_some(),
    };
    closed(p, h as u64);
    if done { Ok(()) } else { Err(ERROR_INVALID_HANDLE) }
}

/// Another handle on what `from`'s handle names, for `to`, which may be
/// the same process. It allows `access`, in that kind's own terms, or what
/// the first does.
pub fn duplicate(from: &Process, h: u32, to: &Process, access: Option<u32>) -> Result<u32, u32> {
    let made = match kind(h).ok_or(ERROR_INVALID_HANDLE)? {
        Kind::File => crate::vfs::duplicate(h as u64, from.id, to.id, access).map_err(|e| e.win32())?,
        Kind::Section => {
            let held = from.hold_section(h as u64 & 0x00FF_FFFF, access)?;
            SECTION_MARK as u64 | to.add_mapping(held)
        }
        Kind::Pipe => {
            let slot = crate::syscall::pipe_slot(h as u64).ok_or(ERROR_INVALID_HANDLE)?;
            crate::syscall::PIPE_MARK | crate::pipe::duplicate(slot, from.id, to.id, access)? as u64
        }
        Kind::Socket => crate::socket::duplicate(h as u64, from.id, to.id).map_err(|f| match f {
            crate::socket::Fault::NotSocket => ERROR_INVALID_HANDLE,
            _ => ERROR_NOT_ENOUGH_MEMORY,
        })?,
        Kind::Console => {
            let entry = with(from, |t| t.entries.get(&h).cloned()).ok_or(ERROR_INVALID_HANDLE)?;
            // Of the same side, which is in the number.
            let first = CONSOLE_MARK | 0x10 | (h & 0xC);
            with(to, |t| t.add(first, 0x10, entry)).ok_or(ERROR_NOT_ENOUGH_MEMORY)? as u64
        }
    };
    number(made)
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
        None => with(from, |t| t.flags.iter().filter(|(_, &f)| f & INHERIT != 0).map(|(&h, _)| h).collect()),
    };
    for h in marked {
        let Some(kind) = kind(h) else { continue };
        let done = match kind {
            Kind::File => crate::vfs::inherit(h as u64, from.id, to.id),
            Kind::Section => match from.hold_section(h as u64 & 0x00FF_FFFF, None) {
                Ok(held) => to.put_mapping(h as u64 & 0x00FF_FFFF, held),
                Err(_) => false,
            },
            Kind::Pipe => crate::syscall::pipe_slot(h as u64)
                .is_some_and(|s| crate::pipe::inherit(s, from.id, to.id)),
            Kind::Socket => crate::socket::inherit(h as u64, from.id, to.id),
            Kind::Console => match with(from, |t| t.entries.get(&h).cloned()) {
                Some(entry) => {
                    with(to, |t| t.entries.insert(h, entry));
                    true
                }
                None => false,
            },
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
/// too, or -1 for its own.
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

const SAME_ACCESS: u32 = 2;
/// The new one is marked for a child. Not one of Windows' options, whose
/// call has a place of its own for it.
const INHERITED: u32 = 0x100;

fn duplicate_call(at: u64) -> Result<u64, u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let mut bytes = [0u8; core::mem::size_of::<Duplicate>()];
    if !crate::vm::copy_from_user(&mut bytes, at) {
        return Err(ERROR_NOACCESS);
    }
    let ask = unsafe { (bytes.as_ptr() as *const Duplicate).read_unaligned() };
    if ask.from != u64::MAX || ask.to != u64::MAX {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let access = (ask.options & SAME_ACCESS == 0).then_some(ask.access);
    let made = duplicate(p, number(ask.source)?, p, access)?;
    if ask.options & INHERITED != 0 {
        set_flags(p, made, INHERIT, INHERIT);
    }
    Ok(made as u64)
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
        4 => about(p, number(a)?).map(|(kind, access)| kind as u64 | (access as u64) << 32).ok_or(ERROR_INVALID_HANDLE),
        5 => {
            if !matches!(a, CONSOLE_INPUT | CONSOLE_OUTPUT) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let entry = Entry { object: Object::Console, access: CONSOLE_ACCESS };
            with(p, |t| t.add(CONSOLE_MARK | 0x10 | (a as u32) << 2, 0x10, entry))
                .map(|h| h as u64)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
