//! Threads, and the switch between them.
//!
//! A context switch here saves only the six callee-saved registers. The
//! other nine are the compiler's problem: the System V ABI says a function
//! call may destroy them, and `switch` is a function call, so anything the
//! caller still wanted is already spilled by the time we are entered.
//! Saving all sixteen would be correct and twice the cost for nothing.
//!
//! Nothing here is per-core yet. On one core a lease over cores means
//! nothing, so the scheduler stays deliberately naive until SMP exists and
//! there is something real to schedule against.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::naked_asm;

/// All a suspended thread is: a stack pointer. Everything else lives on
/// the stack it points at.
#[repr(C)]
pub struct Context {
    pub rsp: u64,
}

impl Context {
    pub const fn empty() -> Self {
        Self { rsp: 0 }
    }
}

/// Saves the callee-saved registers, swaps stacks, restores the other
/// thread's, and returns onto its stack instead of ours.
///
/// The `ret` at the end is the trick: it returns to whatever address the
/// *new* stack has at the top, which for a thread that has run before is
/// the point it called switch from, and for a fresh one is whatever
/// `Thread::new` put there.
///
/// `flags` is the RFLAGS image to restore when this thread is resumed,
/// and it is passed in rather than read with `pushfq` on purpose. The
/// bookkeeping above runs with interrupts off, so `pushfq` here would
/// capture IF=0 and every thread that yielded voluntarily would come
/// back with interrupts disabled forever. The caller knows what the
/// interrupted code was actually running with; it says so.
///
/// It falls out of that: a thread preempted inside the timer handler
/// passes IF=0, resumes with IF=0, and returns into the handler whose
/// `iret` restores the real flags. A thread that called `yield_now`
/// with interrupts on passes IF=1 and gets them back. One mechanism,
/// both paths.
#[unsafe(naked)]
unsafe extern "C" fn switch(save: *mut Context, load: *const Context, flags: u64) {
    naked_asm!(
        "push rdx",
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, [rsi]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "popfq",
        "ret",
    )
}

/// Interrupts enabled, bit 1 set because the processor requires it.
/// What a thread that has never run should wake up holding.
const FRESH_FLAGS: u64 = 0x202;

const STACK: usize = 16 * 1024;

pub struct Thread {
    pub ctx: Context,
    pub name: &'static str,
    pub done: bool,
    _stack: Option<Box<[u8]>>,
}

impl Thread {
    /// The thread already running. It has a stack; it just has not had its
    /// registers saved anywhere yet, which happens on the first switch
    /// away from it.
    pub fn current(name: &'static str) -> Self {
        Self { ctx: Context::empty(), name, done: false, _stack: None }
    }

    pub fn new(name: &'static str, entry: extern "C" fn() -> !) -> Self {
        let mut stack = alloc::vec![0u8; STACK].into_boxed_slice();
        let top = stack.as_mut_ptr() as usize + STACK;

        // Land on 16, then step back 8, so that when `ret` pops the entry
        // address the callee sees rsp ≡ 8 (mod 16) — which is what the
        // ABI promises a function on entry.
        let mut p = (top & !0xF) - 8;

        unsafe {
            // The address `ret` will jump to.
            p -= 8;
            (p as *mut u64).write(entry as usize as u64);
            // What `popfq` will consume, just below it.
            p -= 8;
            (p as *mut u64).write(FRESH_FLAGS);
            // Six zeroed callee-saved registers for the pops to consume.
            for _ in 0..6 {
                p -= 8;
                (p as *mut u64).write(0);
            }
        }

        Self { ctx: Context { rsp: p as u64 }, name, done: false, _stack: Some(stack) }
    }
}

// ---- a scheduler, for now in the loosest sense ----------------------

pub struct Threads {
    pub list: Vec<Thread>,
    pub current: usize,
    pub switches: u64,
}

static mut THREADS: Option<Threads> = None;

/// # Safety
/// Single core, interrupts disabled around every use. Both of those stop
/// being true in phase 3c and this becomes per-CPU state behind a lease.
unsafe fn threads() -> &'static mut Threads {
    unsafe { (*(&raw mut THREADS)).as_mut().expect("threads not initialised") }
}

pub fn init() {
    unsafe {
        *(&raw mut THREADS) = Some(Threads {
            list: alloc::vec![Thread::current("main")],
            current: 0,
            switches: 0,
        });
    }
}

pub fn spawn(name: &'static str, entry: extern "C" fn() -> !) {
    unsafe { threads().list.push(Thread::new(name, entry)) }
}

/// Hands the core to the next runnable thread. Returns once something
/// hands it back.
///
/// Called from ordinary code and from the timer handler both. The
/// bookkeeping runs with interrupts off, which is what makes the second
/// caller safe: the timer cannot fire partway through the list walk and
/// find `current` pointing at a thread it has already switched away
/// from.
pub fn yield_now() {
    let was_on = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::disable();
    let flags = if was_on { FRESH_FLAGS } else { 0x002 };

    unsafe {
        let t = threads();
        let n = t.list.len();
        if n < 2 {
            if was_on {
                x86_64::instructions::interrupts::enable();
            }
            return;
        }
        let from = t.current;
        let mut to = from;
        for step in 1..=n {
            let i = (from + step) % n;
            if !t.list[i].done {
                to = i;
                break;
            }
        }
        if to == from {
            if was_on {
                x86_64::instructions::interrupts::enable();
            }
            return;
        }
        t.current = to;
        t.switches += 1;

        // Raw pointers because both borrows are live across the switch,
        // and one of them is on a stack that is about to stop existing.
        let save: *mut Context = &mut t.list[from].ctx;
        let load: *const Context = &t.list[to].ctx;
        switch(save, load, flags);
    }
    // Interrupts are back to whatever `flags` promised: `popfq` on the
    // way back in restored them. Nothing to do here.
}

// ---- preemption -----------------------------------------------------

/// How many reasons there are not to switch right now.
///
/// A spinlock on one core and a preemptive scheduler are a deadlock
/// looking for a place to happen: preempt a thread holding the screen
/// lock, schedule a thread that prints, and the second one spins on a
/// lock the first will never get back to release. So code that holds a
/// lock raises this, and the timer declines.
///
/// One core's worth of state. It becomes per-CPU with the run queues.
static PREEMPT_OFF: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Set once the scheduler is ready to be interrupted into. Until then
/// the timer is just a clock.
static PREEMPTIBLE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Raised while a lock is held. Drop it and preemption resumes.
pub struct NoPreempt;

impl NoPreempt {
    pub fn new() -> Self {
        PREEMPT_OFF.fetch_add(1, core::sync::atomic::Ordering::Acquire);
        Self
    }
}

impl Default for NoPreempt {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NoPreempt {
    fn drop(&mut self) {
        PREEMPT_OFF.fetch_sub(1, core::sync::atomic::Ordering::Release);
    }
}

/// Turns preemption on. Separate from `init` because the kernel spends
/// its whole bring-up single-threaded and holding locks, and a timer
/// that started switching stacks halfway through that would be a very
/// confusing fault.
pub fn allow_preemption() {
    PREEMPTIBLE.store(true, core::sync::atomic::Ordering::Release);
}

pub fn preemption_allowed() -> bool {
    PREEMPTIBLE.load(core::sync::atomic::Ordering::Acquire)
}

/// The timer's way in. Switches only if it is safe to and there is
/// somebody else to switch to.
///
/// Returns whether it actually switched, which is what the check at
/// boot measures.
pub fn preempt() -> bool {
    if !PREEMPTIBLE.load(core::sync::atomic::Ordering::Acquire) {
        return false;
    }
    if PREEMPT_OFF.load(core::sync::atomic::Ordering::Acquire) != 0 {
        PREEMPTED_LATE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return false;
    }
    if runnable() < 2 {
        return false;
    }
    // Not while ring 3 holds the core.
    //
    // A context switch here saves the callee-saved registers and
    // nothing else, because that is all a kernel thread has. A user
    // program has vector registers too - SSE is enabled for it, and a
    // Windows compiler uses it to move a pair of integers - and
    // switching away from one would resume it with another program's
    // XMM state.
    //
    // Nothing arms the timer while a program runs, so this cannot
    // happen today. It would start happening the moment a scheduler
    // did, silently and as wrong answers rather than as a fault, so
    // the refusal is written down here instead of in a comment
    // somewhere about what has not been built yet. Whoever arms that
    // timer will find this and have to deal with it.
    if crate::user::running() {
        DECLINED_FOR_USER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return false;
    }
    let before = switches();
    yield_now();
    let after = switches();
    if after != before {
        FORCED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Times the timer wanted the core back while ring 3 had it. Any
/// number above zero here means somebody armed the timer during a user
/// program and the vector registers now need saving for real.
static DECLINED_FOR_USER: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub fn declined_for_user() -> u64 {
    DECLINED_FOR_USER.load(core::sync::atomic::Ordering::Relaxed)
}

/// Switches the timer took by force rather than by invitation.
static FORCED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Times the timer wanted to switch and a held lock said no. Worth
/// watching: if this is large, something holds a lock far too long.
static PREEMPTED_LATE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub fn forced() -> u64 {
    FORCED.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn deferred() -> u64 {
    PREEMPTED_LATE.load(core::sync::atomic::Ordering::Relaxed)
}

/// Threads that still want the core.
pub fn runnable() -> usize {
    unsafe { threads().list.iter().filter(|t| !t.done).count() }
}

pub fn finish() -> ! {
    unsafe {
        let t = threads();
        t.list[t.current].done = true;
    }
    loop {
        yield_now();
        x86_64::instructions::hlt();
    }
}

pub fn switches() -> u64 {
    unsafe { threads().switches }
}

pub fn count() -> usize {
    unsafe { threads().list.len() }
}
