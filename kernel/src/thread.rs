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
#[unsafe(naked)]
unsafe extern "C" fn switch(save: *mut Context, load: *const Context) {
    naked_asm!(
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
        "ret",
    )
}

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
pub fn yield_now() {
    unsafe {
        let t = threads();
        let n = t.list.len();
        if n < 2 {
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
            return;
        }
        t.current = to;
        t.switches += 1;

        // Raw pointers because both borrows are live across the switch,
        // and one of them is on a stack that is about to stop existing.
        let save: *mut Context = &mut t.list[from].ctx;
        let load: *const Context = &t.list[to].ctx;
        switch(save, load);
    }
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
