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

/// One turn of any loop that waits for another core.
#[inline(always)]
pub fn wait_a_little() {
    crate::tlb::answer_while_waiting();
    core::hint::spin_loop();
}
