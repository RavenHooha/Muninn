//! The kernel's lock: a spin lock whose waiter still answers.
//!
//! A system call runs with interrupts off from end to end, and a core
//! that takes a mapping away waits for every other core to say it has
//! dropped it (`tlb.rs`). Put those together and a plain spin lock is a
//! deadlock: one core holds the lock and waits for the answer, the other
//! waits for the lock and cannot be interrupted to give it. Two threads
//! of one program calling `VirtualFree` at once was enough. It broke
//! after half a second, when the first gave up and handed the page to
//! somebody else with the second core's cache still naming it - up to six
//! times a boot of HDRPTest, in the logs from 2026-12-27 on.
//!
//! So waiting here is also listening. With interrupts on there is nothing
//! to do, because the interrupt will arrive by itself.
//!
//! Every lock in the kernel is this one. `tools/check.py` refuses
//! `spin::Mutex` anywhere else.

pub struct Listening;

impl spin::RelaxStrategy for Listening {
    #[inline(always)]
    fn relax() {
        wait_a_little();
    }
}

/// Taking it costs what it did (`bench`): only somebody who has to wait gets
/// as far as the clock, and from then on `watch.rs` knows of them.
pub struct Mutex<T: ?Sized>(spin::mutex::Mutex<T, Listening>);
pub use spin::MutexGuard;

impl<T> Mutex<T> {
    pub const fn new(t: T) -> Self {
        Self(spin::mutex::Mutex::new(t))
    }
}

impl<T: ?Sized> Mutex<T> {
    #[inline(always)]
    #[track_caller]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        match self.0.try_lock() {
            Some(held) => held,
            None => self.wait(),
        }
    }

    #[inline(always)]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        self.0.try_lock()
    }

    /// Which lock this is, for whoever waits for it.
    #[inline(always)]
    pub fn number(&self) -> usize {
        &self.0 as *const _ as *const u8 as usize
    }

    /// After two milliseconds the core is given to somebody else, if it may
    /// be. Whoever has the lock may be a thread of this very core that the
    /// timer took it from; with interrupts off, as they are in a system
    /// call, nothing else would ever bring that thread back. A stick's
    /// writer and a program opening a file did that to each other
    /// (2026-12-30).
    #[cold]
    #[inline(never)]
    #[track_caller]
    fn wait(&self) -> MutexGuard<'_, T> {
        let mut waiting = crate::watch::Wait::new(self.number(), core::panic::Location::caller());
        loop {
            if !self.0.is_locked() {
                if let Some(held) = self.0.try_lock() {
                    return held;
                }
            }
            wait_a_little();
            if waiting.still() > 2 && crate::thread::may_give_up() {
                crate::thread::yield_now();
            }
        }
    }

    /// Takes it from whoever has it, who must not be coming back.
    ///
    /// # Safety
    /// Nobody may be using what is inside.
    pub unsafe fn force_unlock(&self) {
        unsafe { self.0.force_unlock() }
    }
}

/// A lock that any number may have at once to look, and one alone to change
/// what the others look at.
///
/// The table of volumes was a `Mutex`, and whoever wanted to know whether a
/// file is there had it alone. A browser is a dozen programs that ask that
/// thousands of times as they start: on 2026-12-30 they waited for each other
/// for 865 seconds between them in a run of 110.
///
/// Nobody new looks while somebody wants it alone, so that one is not kept
/// out for as long as there is always somebody looking. Whoever looks must
/// therefore not ask to look again before letting go.
///
/// A wait begins on the spot, answering other cores, because most holds are a
/// few microseconds; after that the core goes to somebody else, because a
/// hold may also be a read from a stick.
pub struct Shared<T> {
    /// How many look, or `ALONE`.
    state: core::sync::atomic::AtomicU32,
    /// How many want it alone.
    wanted: core::sync::atomic::AtomicU32,
    inside: core::cell::UnsafeCell<T>,
}
const ALONE: u32 = u32::MAX;

unsafe impl<T: Send> Send for Shared<T> {}
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

pub struct Looking<'a, T>(&'a Shared<T>);
pub struct Alone<'a, T>(&'a Shared<T>);

impl<T> Shared<T> {
    pub const fn new(t: T) -> Self {
        use core::sync::atomic::AtomicU32;
        Self { state: AtomicU32::new(0), wanted: AtomicU32::new(0), inside: core::cell::UnsafeCell::new(t) }
    }

    fn number(&self) -> usize {
        &self.state as *const _ as usize
    }

    #[inline]
    pub fn try_look(&self) -> Option<Looking<'_, T>> {
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        if self.wanted.load(Acquire) != 0 {
            return None;
        }
        let mut now = self.state.load(Relaxed);
        loop {
            if now >= ALONE - 1 {
                return None;
            }
            match self.state.compare_exchange_weak(now, now + 1, Acquire, Relaxed) {
                Ok(_) => return Some(Looking(self)),
                Err(is) => now = is,
            }
        }
    }

    #[inline]
    pub fn try_alone(&self) -> Option<Alone<'_, T>> {
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        self.state.compare_exchange(0, ALONE, Acquire, Relaxed).ok().map(|_| Alone(self))
    }

    #[inline]
    #[track_caller]
    pub fn look(&self) -> Looking<'_, T> {
        if let Some(held) = self.try_look() {
            return held;
        }
        let mut waiting = Waiting::new(self.number(), core::panic::Location::caller());
        loop {
            if let Some(held) = self.try_look() {
                return held;
            }
            waiting.turn();
        }
    }

    #[inline]
    #[track_caller]
    pub fn alone(&self) -> Alone<'_, T> {
        use core::sync::atomic::Ordering::AcqRel;
        if let Some(held) = self.try_alone() {
            return held;
        }
        let mut waiting = Waiting::new(self.number(), core::panic::Location::caller());
        self.wanted.fetch_add(1, AcqRel);
        loop {
            if let Some(held) = self.try_alone() {
                self.wanted.fetch_sub(1, AcqRel);
                return held;
            }
            waiting.turn();
        }
    }
}

impl<T> core::ops::Deref for Looking<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.inside.get() }
    }
}
impl<T> Drop for Looking<'_, T> {
    fn drop(&mut self) {
        self.0.state.fetch_sub(1, core::sync::atomic::Ordering::Release);
    }
}
impl<T> core::ops::Deref for Alone<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.inside.get() }
    }
}
impl<T> core::ops::DerefMut for Alone<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.inside.get() }
    }
}
impl<T> Drop for Alone<'_, T> {
    fn drop(&mut self) {
        self.0.state.store(0, core::sync::atomic::Ordering::Release);
    }
}

/// Somebody waiting for a lock that may be held across a sleep: on the spot
/// for a twentieth of a millisecond, and from then on giving the core away
/// between tries, if it may.
pub struct Waiting {
    watch: crate::watch::Wait,
    began: u64,
}

impl Waiting {
    pub fn new(lock: usize, at: &'static core::panic::Location<'static>) -> Self {
        Self { watch: crate::watch::Wait::new(lock, at), began: crate::time::cycles() }
    }

    #[inline]
    pub fn turn(&mut self) {
        self.watch.still();
        let long = crate::time::cycles().saturating_sub(self.began) > crate::time::ms(1) / 20;
        if long && crate::thread::may_give_up() {
            crate::thread::yield_now();
        } else {
            wait_a_little();
        }
    }
}

/// One turn of any loop that waits for another core.
#[inline(always)]
pub fn wait_a_little() {
    crate::tlb::answer_while_waiting();
    core::hint::spin_loop();
}
