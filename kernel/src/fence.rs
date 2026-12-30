//! A part of the kernel that may go wrong without the rest of it.
//!
//! A panic stops the machine, because nobody can say what the code that
//! panicked had half done. But some of the kernel works on one table, under
//! one lock, and calls nothing that keeps anything of its own: there,
//! everything that can be half done is in that table, and the table can be
//! put right. The network is the first of them. It is also the part that
//! reads what strangers send, and it has stopped a real machine: a router
//! asked who had its address, in a frame padded to the length Ethernet
//! wants, and two slices were not of one length.
//!
//! ```text
//! let Some(r) = fence::run(|| work(&mut table)) else {
//!     table.begin_again();
//!     return Err(..);
//! };
//! ```
//!
//! A panic inside comes back to the fence as `None`. Nothing is unwound: the
//! stack from there to the panic is let go of as it is, so
//!
//! - what it had allocated is lost. Some bytes, each time it happens;
//! - a lock it had taken would stay taken. So it may take none, and if one
//!   that counts is held - every one that holds preemption off, the heap's
//!   and the screen's among them - the panic is an ordinary one, and the
//!   machine stops;
//! - it runs with interrupts off and does not give up the core.
//!
//! A processor's fault inside is not caught by `run`. That is memory gone
//! wrong and not a mistake that was noticed, and going on past it is how one
//! of those gets onto a disk. `run_even_faulting` does catch one, the first
//! since the machine was started, for what touches nothing but memory of its
//! own: an access to a page that is not there has changed nothing. It was
//! made for the mixer, which a processor made to write a gigabyte beside its
//! ring by getting one bit of a multiplication wrong (2026-12-30). A second
//! is no accident, and stops the machine.
//!
//! The cost is about that of a call (`bench`): seven registers put away and
//! fetched back.

use crate::percpu::{core_index, MAX_CPUS};
use crate::thread::NoPreempt;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Where one core goes back to.
#[repr(align(64))]
struct Slot {
    /// Its stack at the innermost fence; zero, and it is in none.
    stack: AtomicU64,
    /// How many times preemption was held off there.
    held: AtomicUsize,
    /// Whether a processor's fault comes back to it too.
    faults: AtomicBool,
}
static SLOTS: [Slot; MAX_CPUS] = [const {
    Slot { stack: AtomicU64::new(0), held: AtomicUsize::new(0), faults: AtomicBool::new(false) }
}; MAX_CPUS];
/// Faults that were caught, and which core has one nobody has told of yet,
/// counted from one.
static FAULTS: AtomicU32 = AtomicU32::new(0);
static UNTOLD: AtomicUsize = AtomicUsize::new(0);

/// How often something was caught, and what the last one said.
static CAUGHT: AtomicU32 = AtomicU32::new(0);
struct Words(UnsafeCell<[u8; 256]>);
unsafe impl Sync for Words {}
static WORDS: [Words; MAX_CPUS] = [const { Words(UnsafeCell::new([0; 256])) }; MAX_CPUS];
static LENGTHS: [AtomicUsize; MAX_CPUS] = [const { AtomicUsize::new(0) }; MAX_CPUS];

pub fn caught() -> u32 {
    CAUGHT.load(Ordering::Relaxed)
}

/// Runs `f`; None if it panicked.
pub fn run<R>(f: impl FnOnce() -> R) -> Option<R> {
    let (r, core) = enter(f, false);
    if r.is_none() {
        tell(core);
    }
    r
}

/// The same, and a processor's fault inside is caught as well, once. For an
/// interrupt: nothing is printed, since whoever was interrupted may have the
/// log. `tell_later` does it.
pub fn run_even_faulting<R>(f: impl FnOnce() -> R) -> Option<R> {
    let (r, core) = enter(f, true);
    if r.is_none() {
        UNTOLD.store(core + 1, Ordering::Release);
    }
    r
}

/// What was caught in an interrupt, said by a thread.
pub fn tell_later() {
    let core = UNTOLD.swap(0, Ordering::AcqRel);
    if core != 0 {
        tell(core - 1);
    }
}

fn tell(core: usize) {
    let n = LENGTHS[core].load(Ordering::Relaxed);
    let said = unsafe { &*WORDS[core].0.get() };
    crate::log_println!("  fence: caught on core {}: {}", core, core::str::from_utf8(&said[..n]).unwrap_or("?"));
}

fn enter<R>(f: impl FnOnce() -> R, faults: bool) -> (Option<R>, usize) {
    struct Job<F, R> {
        f: Option<F>,
        r: Option<R>,
    }
    unsafe extern "C" fn go<F: FnOnce() -> R, R>(job: *mut u8) {
        let job = unsafe { &mut *(job as *mut Job<F, R>) };
        if let Some(f) = job.f.take() {
            job.r = Some(f());
        }
    }
    fn way_in<F: FnOnce() -> R, R>(_: &Job<F, R>) -> unsafe extern "C" fn(*mut u8) {
        go::<F, R>
    }
    let mut job = Job { f: Some(f), r: None };
    let was_on = x86_64::instructions::interrupts::are_enabled();
    if was_on {
        x86_64::instructions::interrupts::disable();
    }
    let np = NoPreempt::new();
    let slot = &SLOTS[np.core()];
    // One inside another goes back to the inner one first.
    let outer = (slot.stack.load(Ordering::Relaxed), slot.held.load(Ordering::Relaxed), slot.faults.load(Ordering::Relaxed));
    slot.faults.store(faults, Ordering::Relaxed);
    slot.held.store(crate::thread::held_off(), Ordering::Relaxed);
    let through = way_in(&job);
    unsafe { over(through, &raw mut job as *mut u8, slot.stack.as_ptr()) };
    slot.stack.store(outer.0, Ordering::Relaxed);
    slot.held.store(outer.1, Ordering::Relaxed);
    slot.faults.store(outer.2, Ordering::Relaxed);
    let core = np.core();
    drop(np);
    if was_on {
        x86_64::instructions::interrupts::enable();
    }
    (job.r, core)
}

/// From the panic handler, first of all. Does not come back if somebody on
/// this core is behind a fence and nothing is held that would stay held.
pub fn catch(info: &core::panic::PanicInfo) {
    leave(format_args!("{}", info), false);
}

/// From the handler of a fault in the kernel, with what it was. The same, if
/// the fence is one for those and this is the first.
pub fn catch_fault(what: core::fmt::Arguments) {
    leave(what, true);
}

fn leave(what: core::fmt::Arguments, fault: bool) {
    let core = core_index().min(MAX_CPUS - 1);
    let slot = &SLOTS[core];
    let to = slot.stack.load(Ordering::Relaxed);
    if to == 0
        || x86_64::instructions::interrupts::are_enabled()
        || crate::thread::held_off() != slot.held.load(Ordering::Relaxed)
        || crate::ending::begun()
        || fault && (!slot.faults.load(Ordering::Relaxed) || FAULTS.fetch_add(1, Ordering::Relaxed) != 0)
    {
        return;
    }
    // Not twice to the same place: saying why may go wrong as well.
    slot.stack.store(0, Ordering::Relaxed);
    let mut line = crate::blackbox::Line { to: unsafe { &mut *WORDS[core].0.get() }, n: 0 };
    use core::fmt::Write;
    let _ = write!(line, "{}", what);
    let n = line.n;
    LENGTHS[core].store(n, Ordering::Relaxed);
    CAUGHT.fetch_add(1, Ordering::Relaxed);
    unsafe { back(to) }
}

/// For a handler that comes in between and has locks of its own: no fence
/// until `on`.
#[inline]
pub fn off() -> u64 {
    let slot = &SLOTS[core_index().min(MAX_CPUS - 1)].stack;
    let was = slot.load(Ordering::Relaxed);
    if was != 0 {
        slot.store(0, Ordering::Relaxed);
    }
    was
}

#[inline]
pub fn on(was: u64) {
    if was != 0 {
        SLOTS[core_index().min(MAX_CPUS - 1)].stack.store(was, Ordering::Relaxed);
    }
}

/// Puts away what a called function has to leave as it was, writes where
/// that is to `stack`, and calls. 0.
#[unsafe(naked)]
unsafe extern "C" fn over(_f: unsafe extern "C" fn(*mut u8), _job: *mut u8, _stack: *mut u64) -> u64 {
    core::arch::naked_asm!(
        "push rbx", "push rbp", "push r12", "push r13", "push r14", "push r15",
        "sub rsp, 8",
        "mov [rdx], rsp",
        "mov rax, rdi",
        "mov rdi, rsi",
        "call rax",
        "xor eax, eax",
        "add rsp, 8",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
        "ret",
    )
}

/// Comes back from that call again, with 1.
#[unsafe(naked)]
unsafe extern "C" fn back(_stack: u64) -> ! {
    core::arch::naked_asm!(
        "mov rsp, rdi",
        "mov eax, 1",
        "add rsp, 8",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
        "ret",
    )
}
