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
//! A processor's fault inside is not caught. That is memory gone wrong and
//! not a mistake that was noticed, and going on past it is how one of those
//! gets onto a disk.
//!
//! The cost is about that of a call (`bench`): seven registers put away and
//! fetched back.

use crate::percpu::{core_index, MAX_CPUS};
use crate::thread::NoPreempt;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Where one core goes back to.
#[repr(align(64))]
struct Slot {
    /// Its stack at the innermost fence; zero, and it is in none.
    stack: AtomicU64,
    /// How many times preemption was held off there.
    held: AtomicUsize,
}
static SLOTS: [Slot; MAX_CPUS] = [const { Slot { stack: AtomicU64::new(0), held: AtomicUsize::new(0) } }; MAX_CPUS];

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
    let outer = (slot.stack.load(Ordering::Relaxed), slot.held.load(Ordering::Relaxed));
    slot.held.store(crate::thread::held_off(), Ordering::Relaxed);
    let through = way_in(&job);
    let fell = unsafe { over(through, &raw mut job as *mut u8, slot.stack.as_ptr()) } != 0;
    slot.stack.store(outer.0, Ordering::Relaxed);
    slot.held.store(outer.1, Ordering::Relaxed);
    if fell {
        let n = LENGTHS[np.core()].load(Ordering::Relaxed);
        let said = unsafe { &*WORDS[np.core()].0.get() };
        let said = &said[..n];
        crate::log_println!("  fence: caught on core {}: {}", np.core(), core::str::from_utf8(said).unwrap_or("?"));
    }
    drop(np);
    if was_on {
        x86_64::instructions::interrupts::enable();
    }
    job.r
}

/// From the panic handler, first of all. Does not come back if somebody on
/// this core is behind a fence and nothing is held that would stay held.
pub fn catch(info: &core::panic::PanicInfo) {
    let core = core_index().min(MAX_CPUS - 1);
    let slot = &SLOTS[core];
    let to = slot.stack.load(Ordering::Relaxed);
    if to == 0
        || x86_64::instructions::interrupts::are_enabled()
        || crate::thread::held_off() != slot.held.load(Ordering::Relaxed)
        || crate::ending::begun()
    {
        return;
    }
    // Not twice to the same place: saying why may go wrong as well.
    slot.stack.store(0, Ordering::Relaxed);
    let mut line = crate::blackbox::Line { to: unsafe { &mut *WORDS[core].0.get() }, n: 0 };
    use core::fmt::Write;
    let _ = write!(line, "{}", info);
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
