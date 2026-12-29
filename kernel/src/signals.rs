//! Events, semaphores and mutexes.
//!
//! Games set and wait for these thousands of times in a frame, nearly
//! always with the answer there already. So a program's own are in its own
//! memory, where kernel32 changes them without a system call
//! (kernel32/src/sync.rs), and only sleeping and waking come here.
//!
//! One that a second program can reach cannot be there: either could write
//! anything over it. So it moves. When another program is given a handle on
//! one, the kernel makes a `Signal` of it and leaves the mark `MOVED` where
//! its state was, and from then on everybody asks the kernel. One with a
//! name is the kernel's from the start.
//!
//! The mark is what makes the move safe while the owner's threads run on.
//! It is swapped in, and what comes out is the state, whole: a change was
//! either made before that and is in it, or finds the mark and is made
//! here. The owner need not take part. It may be suspended.
//!
//! The tables are a program's own memory, so it can write nonsense in them.
//! What is read there is taken for what it says about that program's own
//! objects, which it may do anything to, and is never more than a number
//! within bounds. A handle that came from another program is not in them but
//! in the kernel's `Table`, with what it allows.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::handles::Object;
use crate::life::{may, Strand};
use crate::lock::Mutex;
use crate::process::Process;
use crate::thread::{NoPreempt, Wait};

/// `sync(op, handle, n)`; `vm::FAILED` and Windows' error where it is
/// refused. By `op`:
///
/// 0. takes what a wait on `handle` would, if it can be had now: `Took`;
/// 1. nothing, but says whether it may be waited on;
/// 2. sets an event;
/// 3. unsets it;
/// 4. adds `n` to a semaphore, and answers what it had;
/// 5. lets a mutex go, once;
/// 6. makes one, or opens the one with its name: `handle` is where a `Make`
///    is. The new handle, and `EXISTED`;
/// 7. the same, but only opens;
/// 8. takes all of several or none: `handle` is where the handles are, and
///    `n` how many. `Took`, or `MISSING` and the place of one that cannot be
///    had;
/// 9. puts back what 0 or a wait of its own took of one that was this
///    program's own, where `n` is 1 as a mutex that was left behind;
/// 10. the program has closed its last handle on slot `handle` of its
///    table, which had moved.
pub const SYS_SYNC: u64 = 114;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_OWNER: u32 = 288;
const ERROR_TOO_MANY_POSTS: u32 = 298;
const ERROR_NOACCESS: u32 = 998;

/// The right to set one, or to add to it.
const MODIFY: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u64)]
pub enum Took {
    Yes = 0,
    No = 1,
    /// A mutex whose last owner ended with it.
    LeftBehind = 2,
}

pub const MISSING: u64 = 0x100;
const EXISTED: u64 = 1 << 32;

/// Which it is, by the numbers kernel32's table has for them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum What {
    /// An event that stays set.
    Manual = 1,
    /// One that a wait unsets.
    Auto = 2,
    Semaphore = 3,
    Mutex = 4,
}

impl What {
    fn from(n: u32) -> Option<What> {
        Some(match n {
            1 => What::Manual,
            2 => What::Auto,
            3 => What::Semaphore,
            4 => What::Mutex,
            _ => return None,
        })
    }

    pub fn is_event(self) -> bool {
        matches!(self, What::Manual | What::Auto)
    }

    /// Whether a name asked for as one kind may be the other's.
    fn same_kind(self, other: What) -> bool {
        self == other || self.is_event() && other.is_event()
    }
}

/// One of them.
pub struct Signal {
    pub what: What,
    /// A semaphore's most.
    most: u32,
    name: Option<Vec<u16>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 1 for an event that is set; how many a semaphore has; how often its
    /// owner has a mutex.
    count: u32,
    /// The number of the thread that has a mutex, or zero.
    owner: u32,
    left_behind: bool,
}

/// This thread's number, as programs have it.
fn me() -> u32 {
    crate::thread::current_handle().as_u64() as u32 + 1
}

impl Signal {
    /// Whether a wait of this thread's on it is over, and what wakes one
    /// that is not.
    pub fn waited(&self) -> (bool, Wait) {
        let _pinned = NoPreempt::new();
        (self.can(&self.state.lock(), me()), self.reason())
    }

    fn reason(&self) -> Wait {
        Wait::Object(self as *const Signal as u64)
    }

    fn can(&self, state: &State, thread: u32) -> bool {
        match self.what {
            What::Mutex => state.owner == 0 || state.owner == thread,
            _ => state.count != 0,
        }
    }

    /// Takes it for the running thread, `can` having said that it may.
    fn take_from(self: &Arc<Signal>, state: &mut State) -> Took {
        match self.what {
            What::Manual => {}
            What::Auto => state.count = 0,
            What::Semaphore => state.count -= 1,
            What::Mutex => {
                state.count = state.count.saturating_add(1);
                if state.owner == 0 {
                    state.owner = me();
                    let left = core::mem::take(&mut state.left_behind);
                    self.is_held_by(crate::life::this_strand(), state);
                    if left {
                        return Took::LeftBehind;
                    }
                }
            }
        }
        Took::Yes
    }

    /// Notes with its owner that it is to be let go when that ends. If it
    /// has, or there is no such thread, it is now.
    fn is_held_by(self: &Arc<Signal>, owner: Option<Arc<Strand>>, state: &mut State) {
        let noted = owner.is_some_and(|s| match &mut *s.holds.lock() {
            Some(list) => {
                list.push(Arc::downgrade(self));
                true
            }
            None => false,
        });
        if !noted {
            *state = State { left_behind: true, ..State::default() };
        }
    }

    pub fn take(self: &Arc<Signal>) -> Took {
        let _pinned = NoPreempt::new();
        let mut state = self.state.lock();
        if self.can(&state, me()) { self.take_from(&mut state) } else { Took::No }
    }

    fn set(&self, to: bool) -> Result<(), u32> {
        if !self.what.is_event() {
            return Err(ERROR_INVALID_HANDLE);
        }
        let _pinned = NoPreempt::new();
        self.state.lock().count = to as u32;
        if to {
            crate::thread::wake(self.reason());
        }
        Ok(())
    }

    fn add(&self, n: u32) -> Result<u32, u32> {
        if self.what != What::Semaphore {
            return Err(ERROR_INVALID_HANDLE);
        }
        if n == 0 || n > i32::MAX as u32 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let _pinned = NoPreempt::new();
        let mut state = self.state.lock();
        let had = state.count;
        if had + n > self.most {
            return Err(ERROR_TOO_MANY_POSTS);
        }
        state.count = had + n;
        drop(state);
        crate::thread::wake(self.reason());
        Ok(had)
    }

    fn let_go(&self) -> Result<(), u32> {
        if self.what != What::Mutex {
            return Err(ERROR_INVALID_HANDLE);
        }
        let _pinned = NoPreempt::new();
        let mut state = self.state.lock();
        if state.owner != me() {
            return Err(ERROR_NOT_OWNER);
        }
        state.count -= 1;
        if state.count != 0 {
            return Ok(());
        }
        state.owner = 0;
        if let Some(s) = crate::life::this_strand() {
            if let Some(list) = &mut *s.holds.lock() {
                if let Some(i) = list.iter().position(|w| core::ptr::eq(w.as_ptr(), self)) {
                    list.swap_remove(i);
                }
            }
        }
        drop(state);
        crate::thread::wake(self.reason());
        Ok(())
    }

    /// Its owner is over.
    fn leave_behind(&self, thread: u32) {
        let mut state = self.state.lock();
        if state.owner == thread {
            *state = State { left_behind: true, ..State::default() };
            drop(state);
            crate::thread::wake(self.reason());
        }
    }
}

/// A thread is over: the mutexes of the kernel's that it had are anybody's.
/// Before it is signalled, so that whoever waited for it finds them so.
pub fn thread_over(strand: &Strand) {
    let _pinned = NoPreempt::new();
    let had = strand.holds.lock().take();
    for signal in had.iter().flatten().filter_map(Weak::upgrade) {
        signal.leave_behind(strand.tid());
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        if let Some(name) = &self.name {
            crate::names::gone(name, self as *const Signal as *const ());
        }
    }
}

// ---- making them -----------------------------------------------------------------

/// What one is to be made as.
#[repr(C)]
#[derive(Clone, Copy)]
struct Make {
    what: u32,
    most: u32,
    /// What it begins with: a semaphore's count, or 1 for an event that is
    /// set and a mutex that its maker has.
    first: u32,
    /// What the handle is to allow.
    access: u32,
    /// Marked for a child.
    inherit: u32,
    /// In units, and zero for one without.
    name_length: u32,
    name: u64,
}

fn make(at: u64, only_open: bool) -> Result<u64, u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let ask: Make = crate::life::record(at)?;
    let what = What::from(ask.what).ok_or(ERROR_INVALID_PARAMETER)?;
    let most = if what == What::Semaphore { ask.most } else { u32::MAX };
    if most == 0 || what == What::Semaphore && (most > i32::MAX as u32 || ask.first > most) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = crate::names::from_user(ask.name, ask.name_length)?;
    if name.is_empty() && only_open {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let fresh = |name: Option<Vec<u16>>| {
        let signal = Arc::new(Signal { what, most, name, state: Mutex::new(State::default()) });
        let mut state = signal.state.lock();
        if what != What::Mutex {
            state.count = if what == What::Semaphore { ask.first } else { (ask.first != 0) as u32 };
        } else if ask.first != 0 {
            signal.take_from(&mut state);
        }
        drop(state);
        Object::Signal(signal)
    };
    let (object, existed) = if name.is_empty() {
        (fresh(None), false)
    } else {
        crate::names::find_or(&name, (!only_open).then_some(|| fresh(Some(name.clone()))))?
    };
    if !matches!(&object, Object::Signal(s) if s.what.same_kind(what)) {
        return Err(ERROR_INVALID_HANDLE);
    }
    let access = object.rights(ask.access);
    if access == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let h = crate::handles::add(p, object, access, ask.inherit != 0)?;
    Ok(h as u64 | if existed { EXISTED } else { 0 })
}

// ---- a program's own ----------------------------------------------------------------

/// The state of one that has moved. No other state is this: an event has 0
/// or 1, a semaphore no more than thirty-one bits, and no thread has the
/// number that a mutex would.
const MOVED: u64 = u64::MAX;
/// In a mutex's state, whose upper half is its owner and whose lower half
/// is how often: it has none, and the last one ended with it.
const LEFT_BEHIND: u64 = 1 << 31;

/// How many of its own a program has room for, and handles on them. It has
/// more of either from the kernel.
const SLOTS: u32 = 2048;
const HANDLES: u32 = 4096;
const PAGE: usize = 0x1000;
const SLOTS_A_PAGE: usize = PAGE / size_of::<Slot>();
const WORDS_A_PAGE: usize = PAGE / 8;

/// What is mapped at `user::PE_SIGNALS`.
pub const TABLES_SIZE: u64 = SLOTS as u64 * size_of::<Slot>() as u64 + HANDLES as u64 * 8;

/// One of a program's own, as kernel32 has it.
///
/// Slot 0 is none: `handles` in it is how many slots have ever been used,
/// so that a search need not go through them all.
#[repr(C)]
struct Slot {
    /// `What`, or something that is not for here: free, or a timer.
    what: AtomicU32,
    /// How many handles there are on it.
    handles: AtomicU32,
    state: AtomicU64,
    most: AtomicU32,
    /// A timer's.
    _rest: [u32; 11],
}

const _: () = assert!(size_of::<Slot>() == 64);

/// In a handle's word: which slot it is on, zero for a free place; its two
/// flags; and that the kernel has the handle, and this only keeps its place.
/// What it allows is in the upper half.
const SLOT: u64 = 0xFFFF;
const INHERIT: u64 = 1 << 16;
const PROTECT: u64 = 1 << 17;
const KERNELS: u64 = 1 << 18;

/// In the number of a handle: it is not a place in the table of them, but a
/// slot itself, plain, that kernel32 has counted itself on for as long as a
/// wait takes. It allows everything, as the program's own do.
const BY_SLOT: u32 = 0x0080_0000;

/// A program's tables, as the kernel reaches them, whichever program's
/// memory is the one in use: by the physical memory they are in. They are
/// mapped for as long as the program is, and it cannot unmap them (`vm::Vm`).
pub struct Tables {
    pages: Vec<u64>,
    /// By slot, those that have moved.
    moved: Mutex<BTreeMap<u32, Arc<Signal>>>,
}

/// Whether a handle's number is of the kind that these tables have places
/// for, and the place.
fn index(h: u32) -> usize {
    (h as usize & 0x00FF_FFFF) >> 2
}

impl Tables {
    /// None yet: a Linux program has none.
    pub const fn none() -> Tables {
        Tables { pages: Vec::new(), moved: Mutex::new(BTreeMap::new()) }
    }

    /// Those in these pages, by their kernel addresses, which are the
    /// process's for as long as this is.
    pub fn at(pages: Vec<u64>) -> Tables {
        Tables { pages, moved: Mutex::new(BTreeMap::new()) }
    }

    fn slot(&self, i: u32) -> Option<&Slot> {
        if i == 0 || i >= SLOTS {
            return None;
        }
        self.slot_at(i as usize)
    }

    fn slot_at(&self, i: usize) -> Option<&Slot> {
        let page = *self.pages.get(i / SLOTS_A_PAGE)?;
        Some(unsafe { &*(page as *const Slot).add(i % SLOTS_A_PAGE) })
    }

    fn word(&self, h: u32) -> Option<&AtomicU64> {
        let i = index(h);
        if i >= HANDLES as usize {
            return None;
        }
        let page = *self.pages.get(SLOTS as usize / SLOTS_A_PAGE + i / WORDS_A_PAGE)?;
        Some(unsafe { &*(page as *const AtomicU64).add(i % WORDS_A_PAGE) })
    }

    /// A handle that is one of the program's own: its word and its slot.
    fn own(&self, h: u32) -> Option<(u64, u32, &Slot)> {
        let word = match h & 0x00FF_FFFF {
            i if i & BY_SLOT != 0 => (i & !BY_SLOT) as u64 >> 2 | (u32::MAX as u64) << 32,
            _ => self.word(h)?.load(Ordering::Acquire),
        };
        let i = (word & SLOT) as u32;
        (word & KERNELS == 0).then_some((word, i, self.slot(i)?))
    }

    /// What a handle allows, if it is one on something of these kinds.
    pub fn allows(&self, h: u32) -> Option<u32> {
        let (word, _, slot) = self.own(h)?;
        What::from(slot.what.load(Ordering::Acquire))?;
        Some((word >> 32) as u32)
    }

    pub fn sort(&self, h: u32) -> Option<What> {
        What::from(self.own(h)?.2.what.load(Ordering::Acquire))
    }

    pub fn flags(&self, h: u32) -> u8 {
        self.own(h).map_or(0, |(word, _, _)| ((word >> 16) & 3) as u8)
    }

    /// Those of these kinds that are marked for a child.
    pub fn marked(&self) -> Vec<u32> {
        (0..if self.pages.is_empty() { 0 } else { HANDLES })
            .map(|i| crate::handles::OWN_SIGNAL_MARK | i << 2)
            .filter(|&h| self.flags(h) as u64 & INHERIT >> 16 != 0 && self.allows(h).is_some())
            .collect()
    }

    /// The program's own that has moved, and what the handle allows.
    fn moved(&self, h: u32) -> Option<(Arc<Signal>, u32)> {
        let (word, i, _) = self.own(h)?;
        let _pinned = NoPreempt::new();
        let there = self.moved.lock().get(&i).cloned()?;
        Some((there, (word >> 32) as u32))
    }

    /// What a handle of `p`'s own is on, moved here if it was not, and what
    /// it allows. The program may be running, and closing it.
    pub fn share(&self, p: &Process, h: u32) -> Result<(Arc<Signal>, u32), u32> {
        let (word, i, slot) = self.own(h).ok_or(ERROR_INVALID_HANDLE)?;
        // A timer. It runs by its program's own waits.
        What::from(slot.what.load(Ordering::Acquire)).ok_or(ERROR_NOT_SUPPORTED)?;
        // One more handle on it for as long as this takes. If there are
        // none it is closed, and may be another's soon.
        slot.handles
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n != 0 && n < u32::MAX).then(|| n + 1))
            .map_err(|_| ERROR_INVALID_HANDLE)?;
        // It may have been another's before that already.
        let still = self.own(h).is_some_and(|(_, now, _)| now == i);
        let answer = if still { self.promote(p, i, slot) } else { Err(ERROR_INVALID_HANDLE) };
        self.one_less(i, slot);
        answer.map(|signal| (signal, (word >> 32) as u32))
    }

    fn one_less(&self, i: u32, slot: &Slot) {
        if slot.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.over(i);
            slot.what.store(0, Ordering::Release);
        }
    }

    /// The last handle on a slot is closed.
    fn over(&self, i: u32) {
        let _pinned = NoPreempt::new();
        // Dropped once the table is unlocked.
        let _gone = self.moved.lock().remove(&i);
    }

    fn promote(&self, p: &Process, i: u32, slot: &Slot) -> Result<Arc<Signal>, u32> {
        let _pinned = NoPreempt::new();
        let mut moved = self.moved.lock();
        if let Some(there) = moved.get(&i) {
            return Ok(there.clone());
        }
        let what = What::from(slot.what.load(Ordering::Acquire)).ok_or(ERROR_INVALID_HANDLE)?;
        let most = slot.most.load(Ordering::Relaxed).clamp(1, i32::MAX as u32);
        let signal = Arc::new(Signal { what, most, name: None, state: Mutex::new(State::default()) });
        let mut state = signal.state.lock();
        // From here on every other change is made to what is locked.
        let was = slot.state.swap(MOVED, Ordering::AcqRel);
        match what {
            // A program that wrote the mark itself has none of any.
            _ if was == MOVED => {}
            What::Manual | What::Auto => state.count = (was & 1) as u32,
            What::Semaphore => state.count = was.min(most as u64) as u32,
            What::Mutex => {
                let owner = (was >> 32) as u32;
                state.left_behind = owner == 0 && was & LEFT_BEHIND != 0;
                if owner != 0 {
                    state.owner = owner;
                    state.count = (was as u32 & !(LEFT_BEHIND as u32)).max(1);
                    let owner = crate::life::strand(owner).filter(|s| Arc::ptr_eq(&s.body, &p.body));
                    signal.is_held_by(owner, &mut state);
                }
            }
        }
        drop(state);
        moved.insert(i, signal.clone());
        drop(moved);
        // Whoever slept on it looks again, and sleeps on the other.
        let at = crate::user::PE_SIGNALS + i as u64 * size_of::<Slot>() as u64 + core::mem::offset_of!(Slot, state) as u64;
        crate::thread::wake(crate::thread::word_of(p.id, at));
        Ok(signal)
    }

    /// Closes one of the program's own for somebody else.
    pub fn close(&self, h: u32) -> bool {
        let Some((word, i, slot)) = self.own(h) else { return false };
        // A timer's last handle is more than this (kernel32's sync.rs).
        if What::from(slot.what.load(Ordering::Acquire)).is_none() {
            return false;
        }
        let taken = self.word(h).is_some_and(|w| w.compare_exchange(word, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok());
        if taken {
            self.one_less(i, slot);
        }
        taken
    }

    /// Keeps the place of a number that the kernel has a handle at, so that
    /// the program gives it to nothing else; or gives it back.
    pub fn keep(&self, h: u32, keep: bool) {
        if let Some(word) = self.word(h) {
            word.store(if keep { KERNELS } else { 0 }, Ordering::Release);
        }
    }

    /// A thread of the program is over, and the program is not: the mutexes
    /// it had are anybody's.
    pub fn thread_over(&self, p: &Process, thread: u32) {
        let used = self.slot_at(0).map_or(0, |s| s.handles.load(Ordering::Acquire)).min(SLOTS - 1);
        for i in 1..=used {
            let Some(slot) = self.slot(i) else { return };
            if slot.what.load(Ordering::Acquire) != What::Mutex as u32 {
                continue;
            }
            let had = slot.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                (s != MOVED && (s >> 32) as u32 == thread).then_some(LEFT_BEHIND)
            });
            if had.is_ok() {
                let at = crate::user::PE_SIGNALS + i as u64 * size_of::<Slot>() as u64
                    + core::mem::offset_of!(Slot, state) as u64;
                crate::thread::wake(crate::thread::word_of(p.id, at));
            }
        }
    }
}

/// What one of the running program's own handles is on, if that has moved.
pub fn moved(p: &Process, h: u32) -> Option<(Object, u32)> {
    p.signals.moved(h).map(|(signal, access)| (Object::Signal(signal), access))
}

// ---- the call ----------------------------------------------------------------------------

fn signal(h: u64, need: u32) -> Result<Arc<Signal>, u32> {
    match crate::handles::named(h)? {
        (Object::Signal(_), access) if access & need != need => Err(ERROR_ACCESS_DENIED),
        (Object::Signal(signal), _) => Ok(signal),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

/// All of them or none. Those of the program's own that have not moved it
/// has taken already, and puts back if this cannot be had.
fn take_all(at: u64, count: u64) -> Result<u64, u32> {
    const MOST: usize = 64;
    let count = count as usize;
    if count == 0 || count > MOST {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut handles = [0u64; MOST];
    let bytes = unsafe { core::slice::from_raw_parts_mut(handles.as_mut_ptr() as *mut u8, count * 8) };
    if !crate::vm::copy_from_user(bytes, at) {
        return Err(ERROR_NOACCESS);
    }
    let mut signals: Vec<(usize, Arc<Signal>)> = Vec::new();
    for (i, &h) in handles[..count].iter().enumerate() {
        match crate::wait::waitable(h)? {
            Object::Signal(signal) => signals.push((i, signal)),
            // What has ended stays so, and is not taken.
            object => {
                if !object.waited().is_some_and(|(over, _)| over) {
                    return Ok(MISSING | i as u64);
                }
            }
        }
    }
    // Locked in one order by everybody, so that no two wait for each other.
    signals.sort_unstable_by_key(|(_, s)| Arc::as_ptr(s) as usize);
    if signals.windows(2).any(|two| Arc::ptr_eq(&two[0].1, &two[1].1)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let _pinned = NoPreempt::new();
    let mut states: Vec<_> = signals.iter().map(|(_, s)| s.state.lock()).collect();
    for ((i, signal), state) in signals.iter().zip(&states) {
        if !signal.can(state, me()) {
            return Ok(MISSING | *i as u64);
        }
    }
    let mut took = Took::Yes;
    for ((_, signal), state) in signals.iter().zip(&mut states) {
        if signal.take_from(state) == Took::LeftBehind {
            took = Took::LeftBehind;
        }
    }
    Ok(took as u64)
}

/// Undoes a wait of the program's own on something that was its own when it
/// took it, and has moved since. Not for a handle that came from elsewhere:
/// one that only allows waiting would set an event with this.
fn put_back(h: u64, left_behind: bool) -> Result<(), u32> {
    let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let h = u32::try_from(h).map_err(|_| ERROR_INVALID_HANDLE)?;
    let (signal, _) = p.signals.moved(h).ok_or(ERROR_INVALID_HANDLE)?;
    match signal.what {
        What::Manual => Ok(()),
        What::Auto => signal.set(true),
        What::Semaphore => signal.add(1).map(|_| ()),
        What::Mutex => {
            signal.let_go()?;
            let _pinned = NoPreempt::new();
            let mut state = signal.state.lock();
            if state.owner == 0 {
                state.left_behind |= left_behind;
            }
            Ok(())
        }
    }
}

/// `SYS_SYNC`.
pub fn call(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    match op {
        0 => Ok(crate::wait::waitable(a)?.take() as u64),
        1 => crate::wait::waitable(a).map(|_| 0),
        2 | 3 => signal(a, MODIFY)?.set(op == 2).map(|_| 0),
        4 => signal(a, MODIFY)?.add(b as u32).map(|had| had as u64),
        // No right is asked for: whoever has it may let it go.
        5 => signal(a, 0)?.let_go().map(|_| 0),
        6 | 7 => make(a, op == 7),
        8 => take_all(a, b),
        9 => put_back(a, b != 0).map(|_| 0),
        10 => {
            let p = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
            p.signals.over(a as u32);
            Ok(0)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// What asking for general rights comes to: to read, to write, to use, and
/// all there is.
pub fn general(what: What) -> [u32; 4] {
    let all = if what == What::Mutex { 0x001F_0001 } else { 0x001F_0003 };
    let write = if what == What::Mutex { 0x0002_0000 } else { 0x0002_0002 };
    [0x0002_0001, write, may::WAIT | 0x0002_0000, all]
}
