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

pub type Mutex<T> = spin::mutex::Mutex<T, Listening>;
pub use spin::MutexGuard;

/// One turn of any loop that waits for another core.
#[inline(always)]
pub fn wait_a_little() {
    crate::tlb::answer_while_waiting();
    core::hint::spin_loop();
}
