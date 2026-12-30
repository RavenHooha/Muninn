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
/// Enough for an interrupt frame, a fault report, and a system call
/// that goes all the way to a disk.
///
/// Sixteen kilobytes was a guess, and the path from a Windows
/// program's `ReadFile` down through the filesystem layer to a FAT
/// cluster buffer and out to USB is deeper than a guess should cover.
/// An overflow here does not fault: it writes into whatever the heap
/// put next to it, which is another thread's landing stack or another
/// thread's saved vector registers.
const LANDING: usize = 64 * 1024;

fn landing_stack() -> (Box<[u8]>, u64) {
    let mut stack = alloc::vec![0u8; LANDING].into_boxed_slice();
    let top = stack.as_mut_ptr() as usize + LANDING;
    (stack, (top & !0xF) as u64)
}

/// Where a thread's vector registers live while it is not running: one
/// save image in the layout `xstate.rs` describes - the FXSAVE region,
/// then the XSAVE header and the upper halves of the YMM registers.
///
/// XSAVE and XRSTOR fault unless the address is 64-byte aligned, which a
/// `Box<[u8; N]>` does not promise. Saying so in the type is the only
/// way to be sure.
#[repr(C, align(64))]
pub struct VectorState(pub [u8; crate::xstate::AREA]);

impl VectorState {
    /// Not zeroed. A zeroed save area is not a blank one.
    ///
    /// The restore reads the control words out of this image, and in a
    /// zeroed image MXCSR is zero - which does not mean "no settings",
    /// it means every SSE exception unmasked. A thread restored from
    /// one raises an exception on the first inexact result, which on
    /// this kernel is a vector with no handler, and the machine stops
    /// with nothing printed.
    ///
    /// So a thread starts with what the processor starts with: all
    /// exceptions masked, round to nearest, extended precision
    /// (`xstate::initial`).
    fn new() -> Box<Self> {
        let mut v = Box::new(VectorState([0u8; crate::xstate::AREA]));
        v.reset();
        v
    }

    /// What a thread that has never run holds, written over whatever
    /// this held before - for a slot whose thread finished and which is
    /// being given to a new one.
    fn reset(&mut self) {
        crate::xstate::initial(&mut self.0);
    }
}

pub struct Thread {
    pub ctx: Context,
    pub name: &'static str,
    /// Atomic because another core asks. A joiner lives wherever it was
    /// created and the thread it waits on lives wherever *it* was, so
    /// "has it finished" is a question asked across cores.
    pub done: core::sync::atomic::AtomicBool,
    /// Whether this thread has actually given up its core.
    ///
    /// Separate from `waiting` because the two happen at different
    /// moments, and the gap between them is the whole race: a thread
    /// says what it is waiting for, *then* checks its condition, *then*
    /// sleeps. A wake arriving in the middle clears `waiting`, so the
    /// sleep does not happen and the thread goes round again - which is
    /// the correct answer, because the thing it was waiting for has
    /// already happened.
    ///
    /// Arming before checking is what makes that work. Checking first
    /// and arming after leaves a window where the wake lands on a thread
    /// that has not said it is waiting yet, and the thread then sleeps
    /// holding a condition that is already true.
    /// Whether this thread has actually stopped for what it is waiting
    /// for.
    ///
    /// Atomic because another core clears it. A wake arrives on whatever
    /// core the device interrupted or the writer was running on, and the
    /// thread it is for lives in a different core's list - so this is
    /// written by one core and read by another, in `runnable`, with no
    /// lock between them. A plain bool there is a data race, and the
    /// kind that works until it does not.
    pub asleep: core::sync::atomic::AtomicBool,
    /// What this thread is waiting for, if anything.
    ///
    /// A thread that is waiting is not chosen, so the core goes to
    /// something that can use it. Everything used to wait by yielding
    /// and asking again, which works and means a waiting thread is
    /// indistinguishable from a busy one - with four cores and three
    /// waiters, three cores spin.
    ///
    /// Advisory, not a promise. If nothing at all is runnable the
    /// waiting thread is woken and asks its own question again, which
    /// is exactly the old behaviour - so a wait nothing will ever
    /// satisfy degrades to a spin rather than stopping the machine.
    /// What it is waiting for, packed into one word so that a core which
    /// does not own this thread can clear it without taking a lock - and
    /// no lock can be taken, because `yield_now` holds raw pointers into
    /// this list across a stack switch and cannot hold anything else.
    ///
    /// Zero means nothing. See `Wait::pack`.
    pub waiting: core::sync::atomic::AtomicU64,
    /// Where `waiting` says any of several, which: packed as it is. Only
    /// this thread writes them, and only before it says so there.
    any: Box<[core::sync::atomic::AtomicU64; crate::wait::MOST]>,
    any_of: core::sync::atomic::AtomicUsize,
    /// When to stop waiting regardless of whether anything woke this.
    ///
    /// Waiting has a race that no amount of care in the waker removes: a
    /// thread finds its condition false, and the condition becomes true
    /// before the thread has said what it is waiting for. The wake goes
    /// nowhere and the thread sleeps holding a condition that is already
    /// satisfied. Closing that properly means registering the wait while
    /// still holding the lock that guards the condition, and then
    /// yielding with it held, which is worse.
    ///
    /// So a wait expires. A lost wake costs a millisecond rather than
    /// forever, and the thread asks its own question again - which is
    /// what every one of these loops did before there was any waiting,
    /// on every pass. This is not a rigorous solution and it is a
    /// bounded one, which is the property that matters: nothing here
    /// can hang on a wait.
    pub waiting_until: u64,
    /// The last thing this thread said it would wait for, and when.
    ///
    /// `waiting` is cleared by every wake and every backstop, which is
    /// what it is for - and it means a look at a thread that waits on
    /// one word a thousand times a second usually catches it between
    /// waits, holding nothing. These two are written by `arm` and
    /// cleared by nobody, so a thread that is stuck re-asking the same
    /// question can be seen to be asking it. Only ever read by someone
    /// reporting on the thread; nothing schedules by them.
    pub last_wait: core::sync::atomic::AtomicU64,
    pub last_armed: core::sync::atomic::AtomicU64,
    /// An `Until`'s deadline, kept beside `last_wait` because the packed
    /// word has no room for it and `waiting_until` is the owning core's.
    pub last_until: core::sync::atomic::AtomicU64,
    /// How many times this thread has been suspended and not yet
    /// resumed - `SuspendThread`'s count. A thread with a count above
    /// zero does not go back to ring 3: it parks on its way there (see
    /// `park_while_suspended`), which is the one point where it holds
    /// nothing of the kernel's. Suspending it anywhere deeper would stop
    /// it holding whatever lock it had.
    pub suspended: Count,
    /// How many threads are reading or writing this one's registers
    /// right now (`with_stopped`). Holds it still exactly as a suspend
    /// does, without touching the count a program can see - Windows'
    /// `GetThreadContext` works on a thread nobody suspended, and must
    /// not change what the next `SuspendThread` returns.
    pub inspecting: Count,
    /// Whether another thread has told this one to end, and with what
    /// exit code - `TerminateThread`. See `Told`.
    told: Told,
    /// Which process this thread belongs to, for the question "is this
    /// thread the caller's?" - kept after the thread finishes (unlike
    /// `process`, which is cleared when it leaves), so that a finished
    /// thread of another process answers exactly as a live one does and
    /// a program cannot tell the two apart by asking. Compared, never
    /// followed. Cleared when the slot is given to a new thread.
    pub owner: core::sync::atomic::AtomicPtr<crate::process::Process>,
    /// Taken by `with_stopped` for the length of one read or write of
    /// this thread's registers, so that two at once cannot mix into one
    /// CONTEXT - Windows serialises them too.
    ctx_busy: core::sync::atomic::AtomicBool,
    /// The program's registers, while this thread is in the kernel from
    /// ring 3 by a way that checks for suspension before going back: the
    /// address of its trap frame (`interrupts::Frame`), or zero.
    ///
    /// Written only by this thread - set on the way in (`came_from_user`)
    /// and cleared on the way out, in the handshake in
    /// `park_while_suspended` that makes it safe for another core to
    /// trust: a thread with this set and a suspension pending cannot get
    /// back to ring 3 without seeing the suspension first.
    pub user_frame: core::sync::atomic::AtomicU64,
    /// Whether `vectors` holds the program's vector state (x87, SSE, and
    /// AVX where enabled) as it was
    /// when this thread left ring 3. True once the thread has saved them
    /// since coming in - at a switch away, a sleep, or parking - and
    /// cleared on every way in. The kernel never touches a vector
    /// register, so a save made anywhere in between is the program's.
    pub fx_held: core::sync::atomic::AtomicBool,
    /// A replacement for those, written by `SetThreadContext` while the
    /// thread was stopped, and loaded on its way back to ring 3. Not
    /// written into `vectors`, which the thread's own switches overwrite.
    pub fx_pending: core::sync::atomic::AtomicBool,
    fx_new: Box<core::cell::UnsafeCell<VectorState>>,
    /// What the program this thread was running exited with, once it
    /// has. A shell needs this: `$?` is the whole point of running a
    /// command, and "it finished" without "it finished with what" is
    /// not enough to decide whether the next command should run.
    /// Likewise: an exit status is written by the thread and read by
    /// whoever joined it, and those are not on the same core.
    pub status: core::sync::atomic::AtomicU64,
    /// How many consecutive timer slices this thread may keep beyond
    /// the first. One is everyone's default - plain round-robin.
    /// `focus` raises it, and the timer grants the extra slices only
    /// while the thread stays runnable, so nothing starves: the core
    /// still comes round to everyone, just less often. Atomic because
    /// the shell sets it from whatever core the prompt is on.
    pub weight: core::sync::atomic::AtomicU32,
    /// The extra slices left in the current turn. The owning core's
    /// business alone.
    pub slice_left: u32,
    /// Why it goes ahead of the others here when it can run, if it does:
    /// `TIME_CRITICAL`, `PRO_AUDIO` and `DEVICE`. See `Threads::urgent_may`.
    pub urgent: core::sync::atomic::AtomicU32,
    /// Cycles this thread has held a core, accrued at every switch
    /// away from it. Read across cores by `ps`, so atomic.
    pub ran_cycles: core::sync::atomic::AtomicU64,
    /// What `ran_cycles` had come to when this thread took up the process
    /// it is in: a program's time is counted from there, and not from
    /// whatever the thread did before - the shell's runs one program after
    /// another.
    pub counted_from: core::sync::atomic::AtomicU64,
    /// The process this thread is running in ring 3, if any. Null for
    /// a thread that is only ever the kernel's.
    pub process: *mut crate::process::Process,
    /// Where the processor lands when it leaves ring 3 on this thread,
    /// and where the system call stub switches to.
    ///
    /// Per thread, not per core. The task state segment holds one
    /// stack pointer for the whole processor, which is correct while
    /// one thread at a time is in ring 3 and is a disaster the moment
    /// two are: the second one's interrupt frame lands on top of the
    /// first one's.
    ///
    /// A stack of its own rather than the thread's own kernel stack,
    /// which is the part that is easy to get wrong. A thread that has
    /// descended into ring 3 left its kernel stack in use up to the
    /// point of the descent; landing an interrupt frame at the *top*
    /// of that stack writes over everything it is going to return
    /// through. A separate stack cannot be in use, because a thread
    /// can only be in ring 3 once.
    pub kernel_stack: u64,
    /// What this thread was handed when it was spawned.
    pub start_arg: u64,
    /// Which terminal this thread's prints land on: 0 is the kernel
    /// console, 1.. are session canvases. Inherited by nobody -
    /// every thread starts at 0 and a session shell binds itself.
    pub terminal: u8,
    /// Its own thread block, or zero to use the process's.
    pub teb: u64,
    /// Where the kernel was when this thread went into ring 3.
    ///
    /// Per thread, not per process, and that is the whole point. The
    /// process used to hold one of these, which is correct while only
    /// one thread of it can be in ring 3 - and wrong the moment two can.
    /// The second thread to enter would overwrite the first's, and the
    /// first would then leave ring 3 onto the second's kernel stack.
    /// That is the same mistake as a task state segment holding one
    /// RSP0 for every thread, which cost most of an afternoon.
    pub return_rsp: u64,
    _landing: Option<Box<[u8]>>,
    /// Its vector registers, which the kernel never touches and a user
    /// program uses constantly.
    vectors: Box<VectorState>,
    _stack: Option<Box<[u8]>>,
    /// Which thread this slot holds, counting from the first: raised
    /// every time a finished thread's slot is given to a new one, and
    /// carried in every `Handle`, so that a handle to the thread that
    /// finished goes on saying "finished" rather than naming the thread
    /// that replaced it. Atomic because joiners on other cores read it.
    pub generation: core::sync::atomic::AtomicU32,
    /// Whether this slot can be given to a new thread: its thread has
    /// finished *and* its core has switched away from it for the last
    /// time, so nothing will ever run on its stacks or save into its
    /// context again. Set only by the owning core, which is the only one
    /// that can know the second half; cleared by whoever reuses it.
    pub free: core::sync::atomic::AtomicBool,
}

impl Thread {
    /// The thread already running. It has a stack; it just has not had its
    /// registers saved anywhere yet, which happens on the first switch
    /// away from it.
    pub fn current(name: &'static str) -> Self {
        let (landing, landing_top) = landing_stack();
        Self {
            ctx: Context::empty(),
            name,
            done: core::sync::atomic::AtomicBool::new(false),
            asleep: core::sync::atomic::AtomicBool::new(false),
            waiting: core::sync::atomic::AtomicU64::new(0),
            any: Box::new([const { core::sync::atomic::AtomicU64::new(0) }; crate::wait::MOST]),
            any_of: core::sync::atomic::AtomicUsize::new(0),
            waiting_until: 0,
            last_wait: core::sync::atomic::AtomicU64::new(0),
            last_armed: core::sync::atomic::AtomicU64::new(0),
            last_until: core::sync::atomic::AtomicU64::new(0),
            suspended: Count::new(),
            inspecting: Count::new(),
            told: Told::new(),
            owner: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
            ctx_busy: core::sync::atomic::AtomicBool::new(false),
            user_frame: core::sync::atomic::AtomicU64::new(0),
            fx_held: core::sync::atomic::AtomicBool::new(false),
            fx_pending: core::sync::atomic::AtomicBool::new(false),
            fx_new: Box::new(core::cell::UnsafeCell::new(VectorState([0u8; crate::xstate::AREA]))),
            status: core::sync::atomic::AtomicU64::new(0),
            weight: core::sync::atomic::AtomicU32::new(1),
            slice_left: 0,
            urgent: core::sync::atomic::AtomicU32::new(0),
            ran_cycles: core::sync::atomic::AtomicU64::new(0),
            counted_from: core::sync::atomic::AtomicU64::new(0),
            process: core::ptr::null_mut(),
            kernel_stack: landing_top,
            start_arg: 0,
            terminal: 0,
            teb: 0,
            return_rsp: 0,
            vectors: VectorState::new(),
            _landing: Some(landing),
            _stack: None,
            generation: core::sync::atomic::AtomicU32::new(0),
            free: core::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn new(name: &'static str, entry: extern "C" fn() -> !) -> Self {
        let mut stack = alloc::vec![0u8; STACK].into_boxed_slice();
        let top = stack.as_mut_ptr() as usize + STACK;
        let (landing, landing_top) = landing_stack();

        let p = unsafe { first_frame(top, entry) };

        Self {
            ctx: Context { rsp: p },
            name,
            done: core::sync::atomic::AtomicBool::new(false),
            asleep: core::sync::atomic::AtomicBool::new(false),
            waiting: core::sync::atomic::AtomicU64::new(0),
            any: Box::new([const { core::sync::atomic::AtomicU64::new(0) }; crate::wait::MOST]),
            any_of: core::sync::atomic::AtomicUsize::new(0),
            waiting_until: 0,
            last_wait: core::sync::atomic::AtomicU64::new(0),
            last_armed: core::sync::atomic::AtomicU64::new(0),
            last_until: core::sync::atomic::AtomicU64::new(0),
            suspended: Count::new(),
            inspecting: Count::new(),
            told: Told::new(),
            owner: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
            ctx_busy: core::sync::atomic::AtomicBool::new(false),
            user_frame: core::sync::atomic::AtomicU64::new(0),
            fx_held: core::sync::atomic::AtomicBool::new(false),
            fx_pending: core::sync::atomic::AtomicBool::new(false),
            fx_new: Box::new(core::cell::UnsafeCell::new(VectorState([0u8; crate::xstate::AREA]))),
            status: core::sync::atomic::AtomicU64::new(0),
            weight: core::sync::atomic::AtomicU32::new(1),
            slice_left: 0,
            urgent: core::sync::atomic::AtomicU32::new(0),
            ran_cycles: core::sync::atomic::AtomicU64::new(0),
            counted_from: core::sync::atomic::AtomicU64::new(0),
            process: core::ptr::null_mut(),
            kernel_stack: landing_top,
            start_arg: 0,
            terminal: 0,
            teb: 0,
            return_rsp: 0,
            vectors: VectorState::new(),
            _landing: Some(landing),
            _stack: Some(stack),
            generation: core::sync::atomic::AtomicU32::new(0),
            free: core::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Makes this slot's finished thread into a new one, in place.
    ///
    /// In place rather than by putting a new `Thread` in the slot,
    /// because other cores read slots without a lock - a waker scans
    /// every one, a joiner reads `done` and `status` - and overwriting
    /// the whole thing under them would tear the atomics they are
    /// reading. Each field a reader can reach is atomic and is written
    /// as one; the rest belong to the owning core, which leaves a slot
    /// alone while its thread is done.
    ///
    /// The generation moves first and `done` clears last, so a reader
    /// holding the old thread's handle sees either the old thread,
    /// finished, or a generation that is not its own - which it also
    /// reads as finished. Never the new thread under the old name.
    ///
    /// The stacks are the old thread's, reused: nothing runs on them
    /// once the slot is `free`.
    ///
    /// # Safety
    /// The slot must be `free`, claimed by the caller.
    unsafe fn renew(&mut self, name: &'static str, entry: extern "C" fn() -> !, arg: u64,
                    suspended: u32) -> u32 {
        use core::sync::atomic::Ordering;
        let generation = self.generation.load(Ordering::Relaxed).wrapping_add(1);
        self.generation.store(generation, Ordering::Release);

        let top = match self._stack.as_mut() {
            Some(stack) => stack.as_mut_ptr() as usize + STACK,
            None => return generation,
        };
        self.ctx.rsp = unsafe { first_frame(top, entry) };
        self.name = name;
        self.asleep.store(false, Ordering::Relaxed);
        self.waiting.store(0, Ordering::Relaxed);
        self.waiting_until = 0;
        self.last_wait.store(0, Ordering::Relaxed);
        self.last_armed.store(0, Ordering::Relaxed);
        self.last_until.store(0, Ordering::Relaxed);
        // Both counts carry the new generation from here, so a suspend or
        // an inspection aimed at the thread that had this slot - landing
        // now, late - is refused rather than counted against this one.
        self.suspended.reset(generation, suspended);
        self.inspecting.reset(generation, 0);
        self.told.reset(generation);
        self.owner.store(core::ptr::null_mut(), Ordering::Relaxed);
        self.ctx_busy.store(false, Ordering::Relaxed);
        self.user_frame.store(0, Ordering::Relaxed);
        self.fx_held.store(false, Ordering::Relaxed);
        self.fx_pending.store(false, Ordering::Relaxed);
        self.status.store(0, Ordering::Relaxed);
        self.weight.store(1, Ordering::Relaxed);
        self.slice_left = 0;
        self.urgent.store(0, Ordering::Relaxed);
        self.ran_cycles.store(0, Ordering::Relaxed);
        self.counted_from.store(0, Ordering::Relaxed);
        self.process = core::ptr::null_mut();
        self.start_arg = arg;
        self.terminal = 0;
        self.teb = 0;
        self.return_rsp = 0;
        self.vectors.reset();
        // The landing stack keeps its place, so `kernel_stack` is right
        // as it is.
        self.done.store(false, Ordering::Release);
        generation
    }
}

/// Lays out a stack so that the first switch to it lands on `entry`, and
/// says where the saved stack pointer must be.
///
/// # Safety
/// `top` must be the end of a stack nothing is running on.
unsafe fn first_frame(top: usize, entry: extern "C" fn() -> !) -> u64 {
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
    p as u64
}

// ---- a scheduler, for now in the loosest sense ----------------------

/// How many threads one core can hold at once.
///
/// A fixed number rather than a growing list, and that is the whole
/// reason this is not a `Vec`: a waker on another core walks these slots
/// without a lock, and a list that reallocated while it walked would
/// have it reading memory that had been freed. Fixed slots never move.
///
/// At once, not ever. A slot whose thread has finished is given to the
/// next thread once the list is full (see `place_on`). It was ever: the
/// count of slots used only rose, so a core could start sixty-four
/// threads in its life, and the boot checks - every program they run is
/// a thread, and so is every thread those programs make - ran out
/// partway through and started the rest "as thread none", which exited
/// with nothing printed.
///
/// Sixty-four at once was not enough either: the full browser is two
/// hundred and more threads on four cores, and took the refusal for
/// having no memory. So the slots come in blocks of that many, and a core
/// gets another block when every slot it has holds a live thread. A block
/// never moves or goes away, so a waker walks them as before, and a core
/// with few threads has as few slots to look through as it had.
pub const PER_CORE: usize = BLOCK * BLOCKS;
const BLOCK: usize = 64;
const BLOCKS: usize = 8;

/// A core's slots, by number.
pub struct Slots([core::sync::atomic::AtomicPtr<Option<Thread>>; BLOCKS]);

impl Slots {
    fn new() -> Slots {
        let slots = Slots([const { core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()) }; BLOCKS]);
        slots.add(0);
        slots
    }

    /// The block slot `first` is the first of. Made on the heap from the
    /// start: sixty-four threads' worth is more than a stack here holds.
    fn add(&self, first: usize) {
        let block: Vec<Option<Thread>> = (0..BLOCK).map(|_| None).collect();
        let at = Box::leak(block.into_boxed_slice()).as_mut_ptr();
        self.0[first / BLOCK].store(at, core::sync::atomic::Ordering::Release);
    }

    /// The first `n`, in order. `n` is at most what `used` said.
    fn first(&self, n: usize) -> impl Iterator<Item = &Option<Thread>> {
        (0..n.div_ceil(BLOCK)).flat_map(move |b| {
            let at = self.0[b].load(core::sync::atomic::Ordering::Acquire);
            unsafe { core::slice::from_raw_parts(at, BLOCK.min(n - b * BLOCK)) }
        })
    }
}

impl core::ops::Index<usize> for Slots {
    type Output = Option<Thread>;
    fn index(&self, slot: usize) -> &Option<Thread> {
        let at = self.0[slot / BLOCK].load(core::sync::atomic::Ordering::Acquire);
        assert!(!at.is_null(), "a thread slot nothing has used");
        unsafe { &*at.add(slot % BLOCK) }
    }
}

impl core::ops::IndexMut<usize> for Slots {
    fn index_mut(&mut self, slot: usize) -> &mut Option<Thread> {
        let at = self.0[slot / BLOCK].load(core::sync::atomic::Ordering::Acquire);
        assert!(!at.is_null(), "a thread slot nothing has used");
        unsafe { &mut *at.add(slot % BLOCK) }
    }
}

pub struct Threads {
    pub list: Slots,
    cpu: usize,
    /// How many slots are used. Written under `FILLING` only - with
    /// release ordering, so a waker that reads it with acquire sees fully
    /// written slots. It falls again past the first block (`trim`), which
    /// takes nothing from under a reader: what is let go of stays there.
    pub used: core::sync::atomic::AtomicUsize,
    pub current: usize,
    pub switches: u64,
    /// When the ledger last changed hands: the cycle count at the
    /// most recent switch, so the next one knows what to charge.
    pub last_switch: u64,
    /// A finished thread this core has just switched away from, to be
    /// marked `free` at the next switch - by which time the switch that
    /// saved its context for the last time has certainly completed.
    /// `NONE_RETIRING` when there is none.
    pub retiring: usize,
    /// The thread that has nothing to do but stop this core, while it is
    /// at that (`idle_once`), or `NO_IDLE`. Given the core when nothing
    /// else can use it. Only the owning core touches this.
    pub idle: usize,
    /// When this core last had interrupts on, as far as `yield_now` knows:
    /// threads that hand the core to each other from inside system calls
    /// would otherwise keep them off for as long as they go on.
    pub let_in: u64,
    /// How long urgent threads have had this core since `urgent_from`.
    pub urgent_from: u64,
    pub urgent_had: u64,
}

/// Urgent threads may go first for half of every this many milliseconds,
/// all those of one core together.
const URGENT_TURN_MS: u64 = 10;

const NO_IDLE: usize = usize::MAX;

const NONE_RETIRING: usize = usize::MAX;

/// One list per core, which is the arrangement the plan has called for
/// since phase 2: per-CPU run queues rather than one list behind one
/// lock.
///
/// It has to be this way rather than merely wants to be. The context
/// switch takes raw pointers into the list and holds them across the
/// stack swap - one of them pointing at a stack that is about to stop
/// existing - so a second core pushing to that list could move the
/// threads out from under a switch already in flight. A shared list
/// would need a lock held across the switch, and the thread that
/// released it would be a different thread from the one that took it.
///
/// What this costs for now: a thread is woken only on the core that owns
/// it, because `wake` can only see its own core's list. Nothing is
/// cross-core yet, so nothing notices; the moment something is, that is
/// the piece to build.
static mut THREADS: [*mut Threads; crate::percpu::MAX_CPUS] =
    [core::ptr::null_mut(); crate::percpu::MAX_CPUS];

pub fn which_core() -> usize {
    // Not through GS. This read `percpu::this().index`, which works
    // until kernel code is reached from an interrupt rather than from a
    // system call: a handler does not swap GS, so it sees whatever the
    // interrupted program had there - nothing, for a program with no
    // thread block. The index sits at offset 0x18 of the block, so the
    // fault was a read of address 0x18, which is what it looked like.
    crate::percpu::core_index()
}

/// # Safety
/// Interrupts disabled around every use, or preemption held off. The
/// list belongs to this core alone, so no other core can be inside it.
unsafe fn threads() -> &'static mut Threads {
    let cpu = which_core();
    unsafe {
        let at = (*(&raw const THREADS))[cpu];
        assert!(!at.is_null(), "this core has no thread list");
        &mut *at
    }
}

/// Whether there is a scheduler at all yet.
///
/// Needed because a device interrupt can arrive before there is one. The
/// disk is given its vector during bring-up and raises one on the first
/// read, long before `init` runs, and the handler's whole job is to call
/// `wake` - which reached for a thread list that did not exist and
/// panicked. A waker must be safe to call at any moment, because the
/// thing it is reporting can happen at any moment.
pub fn ready() -> bool {
    unsafe { !(*(&raw const THREADS))[which_core()].is_null() }
}

/// Gives this core a thread list, with whatever is executing as its
/// first thread.
///
/// Called once per core. The first thread is not created, it is
/// *captured*: the context already running becomes thread zero, so the
/// core can switch away from it and back.
pub fn init() {
    let cpu = which_core();
    let mut list = Slots::new();
    list[0] = Some(Thread::current("main"));
    // Leaked on purpose. Other cores hold a pointer to this and walk it
    // without a lock, so it must outlive everything and never move.
    let held = Box::leak(Box::new(Threads {
        list,
        cpu,
        used: core::sync::atomic::AtomicUsize::new(1),
        current: 0,
        switches: 0,
        last_switch: crate::time::cycles(),
        retiring: NONE_RETIRING,
        idle: NO_IDLE,
        let_in: crate::time::cycles(),
        urgent_from: 0,
        urgent_had: 0,
    }));
    unsafe {
        (*(&raw mut THREADS))[cpu] = held as *mut Threads;
    }
}

/// Looks at a thread on whatever core holds it.
///
/// Reads only fields that are atomic, because the core that owns the
/// thread may be scheduling it at the same moment. Slots never move, so
/// the reference stays good for as long as it is used.
fn with_thread<T>(handle: Handle, f: impl FnOnce(&Thread) -> T) -> Option<T> {
    let cpu = handle.core as usize;
    if cpu >= crate::percpu::MAX_CPUS {
        return None;
    }
    let at = unsafe { (*(&raw const THREADS))[cpu] };
    if at.is_null() {
        return None;
    }
    let t = unsafe { &*at };
    let used = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
    if (handle.slot as usize) >= used {
        return None;
    }
    // Only the thread the handle was given for. The generation is read
    // on both sides of the question, so a slot reused while it was being
    // asked about counts as the old thread gone rather than as the new
    // one's answer.
    let th = t.list[handle.slot as usize].as_ref()?;
    let is_it = || Handle::same_generation(
        th.generation.load(core::sync::atomic::Ordering::Acquire),
        handle.generation,
    );
    if !is_it() {
        return None;
    }
    let answer = f(th);
    if !is_it() {
        return None;
    }
    Some(answer)
}

/// Serialises whoever is filling a slot. Readers never take it - they
/// rely on `used` rising only after a slot is written - and it is never
/// held across a context switch, which is what makes it safe to have at
/// all.
static FILLING: crate::lock::Mutex<()> = crate::lock::Mutex::new(());

/// Puts a thread in a core's next free slot, and says which.
///
/// `cpu` may be another core. Writing into a list that another core is
/// scheduling from is safe by the same handshake a waker relies on: the
/// slot is filled first and the count rises afterwards with release
/// ordering, so a scheduler reading the count with acquire sees either
/// a thread that is entirely there or no thread at all. It never sees
/// half of one.
///
/// A slot never used comes first. Once the first block has none, the slot
/// of a thread that has finished is given to the new one - which is what
/// keeps a core's sixty-four from being a lifetime's - and when every
/// thread there is alive, one more slot is used. Reusing only when that
/// block is full leaves a finished thread's handle answering its own
/// status for as long as possible; once reused, the generation in the
/// handle no longer matches, and the handle reads as finished.
///
/// Returns the slot and its generation, which together with the core are
/// the thread's handle.
fn place_on(
    cpu: usize,
    name: &'static str,
    entry: extern "C" fn() -> !,
    arg: u64,
    suspended: u32,
) -> Option<(usize, u32)> {
    use core::sync::atomic::Ordering;
    let _filling = FILLING.lock();
    let at = unsafe { (*(&raw const THREADS))[cpu] };
    if at.is_null() {
        return None;
    }
    let t = unsafe { &mut *at };
    let used = t.used.load(Ordering::Relaxed);
    if used < BLOCK {
        return t.fresh(name, entry, arg, suspended);
    }
    for slot in 1..used {
        let Some(th) = t.list[slot].as_mut() else { continue };
        // Claimed, so the owning core's next switch cannot be deciding
        // about it at the same moment - it only ever sets `free`, and a
        // slot that is not free is never touched by anyone but its own
        // running thread.
        if th
            .free
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let generation = unsafe { th.renew(name, entry, arg, suspended) };
            crate::idle::kick(cpu);
            return Some((slot, generation));
        }
    }
    t.fresh(name, entry, arg, suspended)
}

/// Starts a thread on a named core.
///
/// For work that should not share a core with what is already there.
/// Nothing migrates afterwards - a thread lives on the core it was given
/// to - which is the simple half of the design and the half that needs
/// no lock on the scheduling path.
pub fn spawn_on(cpu: usize, name: &'static str, entry: extern "C" fn() -> !) -> Option<Handle> {
    place_on(cpu, name, entry, 0, 0).map(|(slot, generation)| Handle::new(cpu, slot, generation))
}

/// Whether a core has a thread list, and so could be given a thread.
pub fn has_list(cpu: usize) -> bool {
    cpu < crate::percpu::MAX_CPUS && !unsafe { (*(&raw const THREADS))[cpu] }.is_null()
}

/// The core holding the fewest live program threads (threads with a
/// process attached), the lowest-numbered on a tie: where a program's
/// new thread goes when it named no core. Read without locks, as
/// `threads_of` reads - a snapshot, which is all a placement needs.
///
/// Every thread a program made used to go on its creator's core, and
/// nothing migrates: HDRPTest's 37 threads - Unity's main, render and
/// job threads, DXVK's - shared core 0 while fifteen cores idled, and
/// its main thread spent 94% of its time ready with no core
/// (2026-12-27).
pub fn quietest_core() -> usize {
    use core::sync::atomic::Ordering;
    let mut best = (usize::MAX, crate::percpu::core_index());
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        let n = t.list.first(used).filter(|th| th.as_ref().is_some_and(|th| {
            !th.done.load(Ordering::Acquire) && !unsafe { core::ptr::read_volatile(&raw const th.process) }.is_null()
        })).count();
        if n < best.0 {
            best = (n, cpu);
        }
    }
    best.1
}

/// How many cores have a list, and so could be given a thread.
pub fn cores_ready() -> usize {
    (0..crate::percpu::MAX_CPUS)
        .filter(|&cpu| !unsafe { (*(&raw const THREADS))[cpu] }.is_null())
        .count()
}

/// How many threads a given core is holding, and how many switches it
/// has made. For reporting that the work actually went somewhere.
pub fn on_core(cpu: usize) -> (usize, u64) {
    use core::sync::atomic::Ordering;
    let at = unsafe { (*(&raw const THREADS))[cpu] };
    if at.is_null() {
        return (0, 0);
    }
    let t = unsafe { &*at };
    (t.used.load(Ordering::Acquire), t.switches)
}

pub fn spawn(name: &'static str, entry: extern "C" fn() -> !) {
    place_on(which_core(), name, entry, 0, 0);
}

/// Spawns a thread with something to start from.
///
/// `spawn` above takes a bare function, which is enough for the
/// kernel's own threads because each one knows what it is for. A thread
/// created on behalf of a program does not: the entry point, the stack,
/// the argument and the thread block all come from the program, and the
/// function that lands first has to be told. The value is whatever the
/// caller wants it to be, read back with `start_arg`.
pub fn spawn_with(name: &'static str, entry: extern "C" fn() -> !, arg: u64) -> Handle {
    spawn_with_on(which_core(), name, entry, arg)
}

/// The same, on a named core.
///
/// A thread's slot number is only meaningful alongside the core that
/// holds it: slot three on core one and slot three on core two are
/// different threads. Everything that joins or reports on a thread by
/// slot alone therefore means "on my core", which is why a process's
/// threads stay together on one core and only whole processes are
/// placed elsewhere.
pub fn spawn_with_on(
    cpu: usize,
    name: &'static str,
    entry: extern "C" fn() -> !,
    arg: u64,
) -> Handle {
    spawn_held_on(cpu, name, entry, arg, false)
}

/// The same, suspended once before it can first be scheduled if `held`
/// - which on another core is the only way to be sure it has not
/// already started by the time the creator could suspend it.
pub fn spawn_held_on(
    cpu: usize,
    name: &'static str,
    entry: extern "C" fn() -> !,
    arg: u64,
    held: bool,
) -> Handle {
    match place_on(cpu, name, entry, arg, held as u32) {
        Some((slot, generation)) => Handle::new(cpu, slot, generation),
        None => Handle::NONE,
    }
}

/// A core other than this one that could take a process, if there is
/// one. Round-robin over whoever has a list.
pub fn another_core() -> Option<usize> {
    use core::sync::atomic::Ordering;
    static NEXT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let here = which_core();
    let total = crate::percpu::MAX_CPUS;
    for step in 0..total {
        let cpu = (NEXT.fetch_add(1, Ordering::Relaxed) + step) % total;
        if cpu == here {
            continue;
        }
        if !unsafe { (*(&raw const THREADS))[cpu] }.is_null() {
            return Some(cpu);
        }
    }
    None
}

/// What this thread was started with.
pub fn start_arg() -> u64 {
    unsafe {
        let t = threads();
        t.list[t.current].as_ref().map(|th| th.start_arg).unwrap_or(0)
    }
}

/// Binds the current thread's prints to a terminal.
pub fn set_terminal(t: u8) {
    let _np = NoPreempt::new();
    unsafe {
        let th = threads();
        let current = th.current;
        if let Some(me) = th.list[current].as_mut() {
            me.terminal = t;
        }
    }
}

/// Where the current thread's prints land. Zero - the kernel console -
/// unless the thread bound itself to a session. Zero, too, before
/// there is a scheduler to ask: the earliest prints of a boot happen
/// long before threads exist, and the console is the only place they
/// could mean.
pub fn terminal() -> u8 {
    if !ready() {
        return 0;
    }
    let _np = NoPreempt::new();
    unsafe {
        let th = threads();
        let current = th.current;
        th.list[current].as_ref().map_or(0, |me| me.terminal)
    }
}

/// Whether a thread has finished. A program waiting on one asks this.
/// What a finished thread's program exited with. Zero while it runs,
/// which is indistinguishable from a program that exited with zero -
/// so ask `finished` first.
pub fn status(handle: Handle) -> u64 {
    with_thread(handle, |th| th.status.load(core::sync::atomic::Ordering::Acquire)).unwrap_or(0)
}

/// Records what the program exited with, before the thread is marked
/// done - a waiter that sees `done` must be able to read the status.
pub fn set_status(handle: Handle, status: u64) {
    with_thread(handle, |th| {
        th.status.store(status, core::sync::atomic::Ordering::Release)
    });
}

/// Whether a thread has finished. True for a handle that names nothing,
/// so a joiner waiting on a thread that never started does not wait for
/// ever.
pub fn finished(handle: Handle) -> bool {
    with_thread(handle, |th| th.done.load(core::sync::atomic::Ordering::Acquire)).unwrap_or(true)
}

/// Cycles the thread in a slot has held its core, the turn it is in now
/// included. The ledger is written at a switch, and a thread nothing
/// competes with goes a long time without one.
///
/// Read across cores: the count and the turn's start are read until two
/// reads of the count agree, so a switch in between is not counted twice.
fn held_so_far(t: &Threads, slot: usize) -> u64 {
    use core::sync::atomic::Ordering;
    let Some(th) = t.list[slot].as_ref() else { return 0 };
    let mut ran = th.ran_cycles.load(Ordering::Acquire);
    for _ in 0..4 {
        let current = unsafe { core::ptr::read_volatile(&raw const t.current) };
        let since = unsafe { core::ptr::read_volatile(&raw const t.last_switch) };
        let again = th.ran_cycles.load(Ordering::Acquire);
        if again == ran {
            return if current == slot { ran + crate::time::cycles().saturating_sub(since) } else { ran };
        }
        ran = again;
    }
    ran
}

/// Cycles a program's thread has spent in its program. None for a handle
/// that names no thread now.
pub fn ran(handle: Handle) -> Option<u64> {
    let from = with_thread(handle, |th| th.counted_from.load(core::sync::atomic::Ordering::Relaxed))?;
    let at = unsafe { (*(&raw const THREADS))[handle.core as usize] };
    let all = held_so_far(unsafe { &*at }, handle.slot as usize);
    // The slot may have been given to another thread in between.
    with_thread(handle, |_| ())?;
    Some(all.saturating_sub(from))
}

/// Which process a thread is running, as a bare pointer - null for a
/// kernel thread, a finished one, or a handle that names nothing. Only
/// a pointer: whether the process behind it is still there is
/// `process::with_live`'s question, not this.
pub fn process_of(handle: Handle) -> *mut crate::process::Process {
    with_thread(handle, |th| {
        if th.done.load(core::sync::atomic::Ordering::Acquire) {
            core::ptr::null_mut()
        } else {
            unsafe { core::ptr::read_volatile(&raw const th.process) }
        }
    })
    .unwrap_or(core::ptr::null_mut())
}

/// Says which process a thread just created belongs to, before it has
/// run a single instruction - which is when its creator first holds its
/// handle and may suspend it or ask for its registers, and those calls
/// go by the thread's process. The thread attaches the same process
/// itself when it starts (`user_thread_start`); this only closes the gap
/// before that.
pub fn set_process(handle: Handle, p: *mut crate::process::Process) {
    with_thread(handle, |th| unsafe {
        (&raw const th.process as *mut *mut crate::process::Process).write_volatile(p);
        th.owner.store(p, core::sync::atomic::Ordering::Release);
    });
}

/// Which process a thread belongs to, finished or not: see
/// `Thread::owner`. Null for a handle that names no thread now.
pub fn owner_of(handle: Handle) -> *mut crate::process::Process {
    with_thread(handle, |th| th.owner.load(core::sync::atomic::Ordering::Acquire))
        .unwrap_or(core::ptr::null_mut())
}

/// One of a thread's two hold counts - its suspend count, and how many
/// threads are reading or writing its registers - in one word with the
/// generation of the thread it belongs to.
///
/// Together because other cores change these counts without a lock, by
/// handle, and the slot a handle names can be given to a new thread at
/// any moment (`renew`). A count kept apart from the generation could be
/// raised just after `renew` cleared it: the raise looks like it landed
/// on the old thread - the handle no longer matches, so nobody lowers it
/// again - and the new thread, perhaps another program's, is held for
/// ever. With the generation in the same word, the raise is a compare
/// and exchange against the generation the handle was given for, and
/// one aimed at a thread that has gone fails.
pub struct Count(core::sync::atomic::AtomicU64);

/// What a change to a `Count` came to.
enum Change {
    /// The count before.
    Was(u32),
    /// The change was refused - a suspend count already at its limit.
    Refused,
    /// The slot holds a different thread now.
    Gone,
}

impl Count {
    const fn new() -> Count {
        Count(core::sync::atomic::AtomicU64::new(0))
    }

    /// For a slot given to a new thread: its generation, and where its
    /// count starts.
    fn reset(&self, generation: u32, n: u32) {
        self.0.store(((generation as u64) << 32) | n as u64, core::sync::atomic::Ordering::SeqCst);
    }

    pub fn get(&self) -> u32 {
        self.0.load(core::sync::atomic::Ordering::SeqCst) as u32
    }

    /// Changes the count by `f`, only while it belongs to the thread of
    /// `generation` - the eight bits a handle carries.
    fn change(&self, generation: u8, f: impl Fn(u32) -> Option<u32>) -> Change {
        use core::sync::atomic::Ordering;
        let mut word = self.0.load(Ordering::SeqCst);
        loop {
            if (word >> 32) as u8 != generation {
                return Change::Gone;
            }
            let Some(next) = f(word as u32) else { return Change::Refused };
            let new = (word & !0xFFFF_FFFF) | next as u64;
            match self.0.compare_exchange(word, new, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Change::Was(word as u32),
                Err(seen) => word = seen,
            }
        }
    }
}

/// Whether a thread has been told to end, the exit code it was told, and
/// the generation of the thread that was told - in one word, for the
/// reason given at `Count`: told late, by handle, this must not land on
/// the next thread to have the slot.
///
/// The code above, twenty-four bits of generation in the middle, and one
/// bit for told.
struct Told(core::sync::atomic::AtomicU64);

impl Told {
    const fn new() -> Told {
        Told(core::sync::atomic::AtomicU64::new(0))
    }

    fn reset(&self, generation: u32) {
        self.0.store((generation as u64 & 0xFF_FFFF) << 8, core::sync::atomic::Ordering::SeqCst);
    }

    /// Tells the thread of `generation`, once: the first code stands.
    /// False if the slot holds a different thread now.
    fn tell(&self, generation: u8, code: u32) -> bool {
        use core::sync::atomic::Ordering::SeqCst;
        let mut word = self.0.load(SeqCst);
        loop {
            if (word >> 8) as u8 != generation {
                return false;
            }
            if word & 1 != 0 {
                return true;
            }
            let new = (code as u64) << 32 | word | 1;
            match self.0.compare_exchange(word, new, SeqCst, SeqCst) {
                Ok(_) => return true,
                Err(seen) => word = seen,
            }
        }
    }

    fn code(&self) -> Option<u32> {
        let word = self.0.load(core::sync::atomic::Ordering::SeqCst);
        (word & 1 != 0).then_some((word >> 32) as u32)
    }
}

/// Tells another thread to end with `code` - `TerminateThread`. False for
/// a handle that names no thread now.
///
/// It ends itself, on its next way back to ring 3 (`told_to_end`), which
/// is the one point where it holds nothing of the kernel's; ending it
/// anywhere deeper would leave behind whatever lock it had. So this wakes
/// it if it sleeps and fetches it in if it runs, the way a process's end
/// reaches its threads (`Process::end`), and does not wait: Windows' own
/// call returns before the thread is gone too.
pub fn terminate(handle: Handle, code: u32) -> bool {
    use core::sync::atomic::Ordering;
    let told = with_thread(handle, |th| {
        let told = th.told.tell(handle.generation, code);
        if told {
            // Whatever it waits for, or is suspended for, it is no longer.
            th.waiting.store(0, Ordering::Release);
            th.asleep.store(false, Ordering::Release);
        }
        told
    })
    .unwrap_or(false);
    if told {
        crate::idle::kick(handle.core as usize);
        nudge(handle);
    }
    told
}

/// The exit code the current thread has been told to end with, if it has.
pub fn told_to_end() -> Option<u32> {
    me().and_then(|me| unsafe { (*me).told.code() })
}

/// Whether the current thread is on its way out, with its process or
/// alone: what a long wait on a program's behalf asks so as not to finish
/// waiting for somebody who will never hear the answer.
pub fn leaving() -> bool {
    crate::process::ending() || told_to_end().is_some()
}

/// Whether the current thread is suspended, and so must take nothing that
/// another could have: it hears of its resuming as a wake (`let_go`).
pub fn suspended() -> bool {
    me().is_some_and(|me| unsafe { held(&*me) })
}

/// Whether somebody has sent the current thread elsewhere since it came in
/// from its program (`SetThreadContext`). A wait it is in is over then, as
/// on Windows: nobody may ever end it otherwise.
pub fn sent_elsewhere() -> bool {
    use core::sync::atomic::Ordering;
    me().is_some_and(|me| unsafe {
        let frame = (*me).user_frame.load(Ordering::Acquire) as *const crate::interrupts::Frame;
        // One word, written whole by whoever holds this thread still.
        !frame.is_null()
            && matches!((&raw const (*frame).error).read_volatile(),
                crate::interrupts::RESTORE_ALL | crate::interrupts::REWRITTEN)
    })
}

/// The most a thread can be suspended, which is Windows' own limit; a
/// suspend past it is refused rather than wrapped.
pub const MOST_SUSPENDED: u32 = 127;

/// What raising or lowering a suspend count came to.
pub enum Suspended {
    /// The count before.
    Was(u32),
    /// Already at `MOST_SUSPENDED`; nothing changed.
    TooMany,
}

/// Raises or lowers a thread's suspend count and says what it was -
/// `SuspendThread` and `ResumeThread`, which both answer with the count
/// before. Lowering a count of zero leaves it zero, as resuming a
/// thread that is not suspended does on Windows. None for a handle that
/// names no thread.
///
/// Only the count changes here. The thread itself notices on its next
/// way back to ring 3 and parks there for as long as the count stays up
/// (`park_while_suspended`); `wait_until_stopped` is how a suspender
/// waits for that. A count that falls to zero wakes the thread, so a
/// resume costs it no more than its core's next decision.
pub fn suspend(handle: Handle, more: bool) -> Option<Suspended> {
    with_thread(handle, |th| {
        let changed = th.suspended.change(handle.generation, |n| {
            if more {
                (n < MOST_SUSPENDED).then_some(n + 1)
            } else {
                Some(n.saturating_sub(1))
            }
        });
        match changed {
            Change::Was(was) => {
                if !more && was <= 1 {
                    let_go(handle, th);
                }
                Some(Suspended::Was(was))
            }
            Change::Refused => Some(Suspended::TooMany),
            Change::Gone => None,
        }
    })
    .flatten()
}

/// Whether a thread must stay where it is: suspended (unless it or its
/// process has been told to end, which takes a suspended thread too, as on
/// Windows), or
/// somebody is reading or writing its registers - which holds even an
/// ending thread, because that somebody may be writing its frame at this
/// moment. Read with the strongest ordering: one half of the handshake
/// in `leave_frame`.
fn held(th: &Thread) -> bool {
    th.inspecting.get() > 0 || (th.suspended.get() > 0 && !crate::process::ending() && th.told.code().is_none())
}

/// Cancels a parked thread's sleep so it sees at once that it may go.
/// A wake that lands on a thread waiting for something else is only a
/// spurious wake, which every wait here already treats as "look again".
fn let_go(handle: Handle, th: &Thread) {
    use core::sync::atomic::Ordering;
    if th.inspecting.get() == 0 && th.suspended.get() == 0 {
        th.waiting.store(0, Ordering::Release);
        th.asleep.store(false, Ordering::Release);
        crate::idle::kick(handle.core as usize);
    }
}

/// Says the current thread has just come into the kernel from ring 3,
/// with its program's registers in `frame`, by a way that will call
/// `park_while_suspended` (or `left_user`) before going back: a system
/// call, the timer, the nudge.
///
/// From here until it leaves, the frame is not this thread's to touch:
/// it belongs to whoever is holding the thread, who may read or write
/// it at any moment the thread is stopped. A system call therefore runs
/// on a copy of the registers (`syscall::dispatch`), and nothing on any
/// of these paths reads or writes the frame until `leave_frame` has
/// handed it back.
///
/// Cleared vector flag first and frame second, so that a reader who sees
/// the new frame never pairs it with the previous entry's vector flag.
pub fn came_from_user(frame: *mut crate::interrupts::Frame) {
    use core::sync::atomic::Ordering;
    unsafe {
        let t = threads();
        if let Some(th) = t.list[t.current].as_ref() {
            th.fx_held.store(false, Ordering::Relaxed);
            th.user_frame.store(frame as u64, Ordering::Release);
        }
    }
}

/// Saves the current thread's vector registers, if it is in the kernel
/// from ring 3 and has not saved them since, and says they are held -
/// the last thing a thread does before it can be read as stopped.
fn hold_vectors(th: &mut Thread) {
    use core::sync::atomic::Ordering;
    if th.user_frame.load(Ordering::Relaxed) != 0 && !th.fx_held.load(Ordering::Relaxed) {
        save_vectors(th);
        th.fx_held.store(true, Ordering::Release);
    }
}

/// The current thread, as a pointer that stays good while it runs: its
/// own slot, which does not move.
fn me() -> Option<*mut Thread> {
    unsafe {
        let t = threads();
        t.list[t.current].as_mut().map(|th| th as *mut Thread)
    }
}

/// Takes the frame back from whoever may be holding this thread: waits,
/// stopped, for as long as it is held, and then unpublishes it.
///
/// A handshake with every holder, from any core, and what lets
/// `wait_for_stop` trust what it sees. Each side writes its own word and
/// then reads the other's, both sequentially consistent: this thread
/// clears `user_frame`, then reads the counts; a holder raises a count,
/// then reads `user_frame`. One of the two reads must see the other's
/// write. If the holder saw the frame still set, this thread then sees
/// the count and goes back to waiting, frame published again, having
/// touched nothing; if this thread saw no count, the holder sees no
/// frame and knows to wait. There is no order in which a holder believes
/// a thread stopped while it can touch its frame or run the program.
///
/// `for_good` is for a thread leaving ring 3 for ever (`left_user`): it
/// waits out inspections only, since a suspension cannot keep a thread
/// that is leaving. Returns the frame it took back, or zero.
fn leave_frame(me: *mut Thread, for_good: bool) -> u64 {
    use core::sync::atomic::Ordering;
    let frame = unsafe { (*me).user_frame.load(Ordering::Relaxed) };
    let must_wait = |th: &Thread| if for_good { th.inspecting.get() > 0 } else { held(th) };
    loop {
        if unsafe { must_wait(&*me) } {
            unsafe { hold_vectors(&mut *me) };
            arm(Wait::Until(crate::time::cycles() + crate::time::ms(1).max(1)));
            sleep();
            disarm();
            continue;
        }
        if frame == 0 {
            return 0;
        }
        unsafe { (*me).user_frame.store(0, Ordering::SeqCst) };
        if unsafe { must_wait(&*me) } {
            // A hold landed in between. Back to being stopped, with the
            // same frame.
            unsafe { (*me).user_frame.store(frame, Ordering::SeqCst) };
            continue;
        }
        // Ours again. What is saved in `vectors` stops being a record of
        // the program's state the moment the program runs, so it is not
        // held any more either.
        unsafe { (*me).fx_held.store(false, Ordering::Relaxed) };
        return frame;
    }
}

/// Holds the current thread here for as long as it is suspended, unless
/// its process is ending, and for as long as anyone is reading or
/// writing its registers whatever its process is doing - then hands its
/// frame back to it (`leave_frame`).
///
/// Called on the way back to ring 3 and nowhere else.
///
/// And on the way out, vector registers `SetThreadContext` wrote while
/// this thread was stopped, loaded into the processor here because the
/// next thing to run is the program.
pub fn park_while_suspended() {
    use core::sync::atomic::Ordering;
    let Some(me) = me() else { return };
    leave_frame(me, false);
    unsafe {
        if (*me).fx_pending.swap(false, Ordering::Acquire) {
            // Sanitized when it was written (`with_stopped`), so the
            // restore cannot fault here in ring 0.
            crate::xstate::restore((*me).fx_new.get() as *const u8);
        }
    }
}

/// The current thread will not go back to ring 3 by the frame it came
/// in with - it is leaving the program for good (`syscall::leave_user`).
///
/// Not until nobody is reading or writing that frame: a holder that is
/// partway through a `SetThreadContext` would otherwise be writing into
/// a landing stack that the next thread given this slot is about to use.
pub fn left_user() {
    if let Some(me) = me() {
        leave_frame(me, true);
    }
}

/// Whether a thread is stopped in the sense `GetThreadContext` and
/// `SuspendThread` mean: its program's registers are in its trap frame
/// and frozen there - the thread will not touch that frame, its saved
/// vector registers or any ring 3 instruction until it is let go.
///
/// Not that the kernel has nothing left to do for it. A thread stopped
/// inside a system call may still finish the call's work - wait for its
/// disk, write the buffers the call was given - exactly as a suspended
/// thread's I/O completes on Windows. Only the answer waits: it goes
/// into the thread's registers after the thread is let go
/// (`syscall::dispatch`).
fn stopped(th: &Thread) -> bool {
    use core::sync::atomic::Ordering;
    th.user_frame.load(Ordering::SeqCst) != 0 && th.fx_held.load(Ordering::Acquire)
}

/// Asks the core a thread lives on to bring it into the kernel, if that
/// is another core. A thread running the program there arrives through
/// the nudge's stub, which builds its trap frame, and parks on the way
/// back out; a thread already in the kernel loses nothing.
fn nudge(handle: Handle) {
    let cpu = handle.core as usize;
    if cpu == which_core() || cpu >= crate::percpu::MAX_CPUS {
        return;
    }
    if let Some(block) = crate::percpu::get(cpu) {
        crate::apic::ipi_fixed(block.apic_id, crate::interrupts::NUDGE_VECTOR);
    }
}

/// Waits until a held thread has stopped, nudging its core while it has
/// not. Returns false if it finished instead, or the caller's own
/// process is ending.
///
/// The caller has already raised a count on it. A thread on this core
/// is not running - this one is - so it is either stopped already or
/// stops the next time it is given the core, which the sleep below
/// gives it. One on another core may be running the program, and the
/// nudge interrupts it; the nudge is sent again every so often, for a
/// thread that was in the kernel the first time and has since gone back.
fn wait_for_stop(handle: Handle) -> bool {
    let mut nudged = 0u64;
    let began = crate::time::cycles();
    let mut said = false;
    loop {
        // A thread that will not stop is a bug somewhere in this file or
        // on the thread's way back to ring 3, and the one report worth
        // having is what it looked like: said once, after two seconds.
        if !said && crate::time::ms_since(began) > 2000 {
            said = true;
            with_thread(handle, |th| {
                use core::sync::atomic::Ordering::Relaxed;
                crate::serial_println!(
                    "  thread {} has not stopped in 2 s: frame {:#x}, vectors held {}, \
suspended {}, inspected {}, waiting {:#x}, asleep {}",
                    handle, th.user_frame.load(Relaxed), th.fx_held.load(Relaxed),
                    th.suspended.get(), th.inspecting.get(),
                    th.waiting.load(Relaxed), th.asleep.load(Relaxed));
            });
        }
        match with_thread(handle, |th| {
            (th.done.load(core::sync::atomic::Ordering::Acquire), stopped(th))
        }) {
            None | Some((true, _)) => return false,
            Some((false, true)) => return true,
            Some((false, false)) => {}
        }
        if crate::process::ending() {
            return false;
        }
        let now = crate::time::cycles();
        if nudged == 0 || now.saturating_sub(nudged) > crate::time::us(200).max(1) {
            nudge(handle);
            nudged = now.max(1);
        }
        arm(Wait::Until(now + crate::time::us(20).max(1)));
        sleep();
        disarm();
    }
}

/// `SuspendThread`'s second half: not back until the thread it raised the
/// count on has stopped (`stopped` says what that does and does not
/// promise).
pub fn wait_until_stopped(handle: Handle) {
    wait_for_stop(handle);
}

/// Runs `f` on a thread's trap frame and its vector registers, with the
/// thread held still for the length of it - `GetThreadContext` and
/// `SetThreadContext`. None if the thread finished first.
///
/// `f` is given a copy of the vector image and says whether it changed
/// it; a changed one goes to `fx_new`, which the thread loads on its way
/// back to ring 3, and the copy handed to the next reader starts from
/// that rather than from `vectors`, so a read after a write sees the
/// write.
///
/// The thread is held by `inspecting`, not by its suspend count, and let
/// go afterwards whether or not anybody had suspended it - its own
/// count decides whether it then runs. One `f` at a time per thread
/// (`ctx_busy`). While any holder has it, the thread cannot take its
/// frame back (`leave_frame`) - not even to leave ring 3 for good - so
/// the frame `f` is given is the thread's own for the whole of `f`, and
/// the slot cannot be given to another thread under it.
pub fn with_stopped(
    handle: Handle,
    f: impl FnOnce(&mut crate::interrupts::Frame, &mut [u8; crate::xstate::AREA]) -> bool,
) -> Option<()> {
    use core::sync::atomic::Ordering;
    match with_thread(handle, |th| th.inspecting.change(handle.generation, |n| n.checked_add(1)))? {
        Change::Was(_) => {}
        Change::Refused | Change::Gone => return None,
    }
    let answer = if wait_for_stop(handle) {
        // Taken after the thread has stopped, not before: waiting for the
        // lock holds nothing the stopped thread needs.
        while with_thread(handle, |th| {
            th.ctx_busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok()
        }) == Some(false)
        {
            yield_now();
        }
        with_thread(handle, |th| {
            let frame = th.user_frame.load(Ordering::SeqCst) as *mut crate::interrupts::Frame;
            let mut fx = [0u8; crate::xstate::AREA];
            let from: *const VectorState = if th.fx_pending.load(Ordering::Acquire) {
                th.fx_new.get()
            } else {
                &*th.vectors
            };
            unsafe {
                core::ptr::copy_nonoverlapping(from as *const u8, fx.as_mut_ptr(), crate::xstate::AREA);
                if f(&mut *frame, &mut fx) {
                    // Whatever `f` wrote, it is made loadable here, the
                    // one door into `fx_new`: the thread restores it in
                    // ring 0 on its way out (`park_while_suspended`),
                    // and a reserved MXCSR bit or a header XRSTOR
                    // refuses would be a fault there.
                    crate::xstate::sanitize(&mut fx);
                    core::ptr::copy_nonoverlapping(fx.as_ptr(), th.fx_new.get() as *mut u8, crate::xstate::AREA);
                    th.fx_pending.store(true, Ordering::Release);
                }
            }
            th.ctx_busy.store(false, Ordering::Release);
        })
    } else {
        None
    };
    with_thread(handle, |th| {
        th.inspecting.change(handle.generation, |n| n.checked_sub(1));
        let_go(handle, th);
    });
    answer
}

/// Gives this thread a thread block of its own.
///
/// One per thread rather than one per process, because that is what a
/// thread block is for - it holds the stack bounds and the thread id,
/// and two threads sharing one would each read the other's. The process
/// keeps the first one, which is the main thread's.
pub fn set_teb(at: u64) {
    unsafe {
        let t = threads();
        let i = t.current;
        if let Some(th) = t.list[i].as_mut() {
            th.teb = at;
        }
    }
}

/// Hands the core to the next runnable thread. Returns once something
/// hands it back.
///
/// Called from ordinary code and from the timer handler both. The
/// bookkeeping runs with interrupts off, which is what makes the second
/// caller safe: the timer cannot fire partway through the list walk and
/// find `current` pointing at a thread it has already switched away
/// from.
/// What a thread can be waiting for.
///
/// Which thread, and on which core.
///
/// A slot alone is not a name. Slot three on core one and slot three on
/// core two are different threads, and code that passed a slot between
/// cores joined whichever thread happened to sit at that index - found
/// it already finished, and returned while the thread it meant to wait
/// for was still running. That happened, and the comment warning about
/// it was already written on the function that returned the slot.
///
/// So the core travels with the slot, in a type. A comment cannot stop a
/// caller from using a name outside the scope it is valid in. This can:
/// there is no longer a bare number to misuse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Handle {
    pub core: u16,
    pub slot: u16,
    /// Which of the threads that slot has held: see `Thread::generation`.
    /// Only its low eight bits travel in `as_u64`, which is enough to
    /// tell a thread from the next few to have its slot.
    pub generation: u8,
}

impl core::fmt::Display for Handle {
    /// Printed as slot and core together, because printing the slot
    /// alone is how a reader comes to believe a slot is a name.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.is_none() {
            return write!(f, "none");
        }
        write!(f, "{} on core {}", self.slot, self.core)
    }
}

const _: () = assert!(PER_CORE <= 1 << 9 && crate::percpu::MAX_CPUS < 1 << 7);

impl Handle {
    /// No thread. What a failed spawn gives back.
    pub const NONE: Handle = Handle { core: u16::MAX, slot: u16::MAX, generation: u8::MAX };

    fn new(core: usize, slot: usize, generation: u32) -> Handle {
        Handle { core: core as u16, slot: slot as u16, generation: generation as u8 }
    }

    /// Whether a slot's generation is the one a handle was given for.
    fn same_generation(slot: u32, handle: u8) -> bool {
        slot as u8 == handle
    }

    pub fn is_none(self) -> bool {
        self == Handle::NONE
    }

    /// One number, for crossing into ring 3 and back. A program holds
    /// this and hands it to `wait` and `status`; what is inside it is
    /// the kernel's business.
    ///
    /// Nine bits of slot, seven of core and eight of generation, and
    /// nothing above the low twenty-four: Windows promises a handle fits in thirty-two
    /// (programs truncate them), and the shim keeps its own kinds of
    /// handle apart by a mark in the top byte of those thirty-two.
    pub fn as_u64(self) -> u64 {
        ((self.generation as u64) << 16) | ((self.core as u64 & 0x7F) << 9) | (self.slot as u64 & 0x1FF)
    }

    pub fn from_u64(value: u64) -> Handle {
        if value >> 24 != 0 {
            return Handle::NONE;
        }
        Handle {
            core: ((value >> 9) & 0x7F) as u16,
            slot: (value & 0x1FF) as u16,
            generation: ((value >> 16) & 0xFF) as u8,
        }
    }
}

/// Every reason anything here waits. Deliberately
/// a closed set rather than a condition variable: a reason that can be
/// compared for equality is a reason a waker can name, and naming it is
/// the whole mechanism.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    /// Bytes to appear in a pipe.
    PipeData(usize),
    /// Room to appear in a pipe.
    PipeRoom(usize),
    /// Something about the pipes a process is watching, by its number; or,
    /// for zero, a named pipe with a server's end free.
    PipeNews(u64),
    /// The network card to have something: only its keeper waits for this.
    Card,
    /// Another thread to finish, named by core and slot.
    Thread(Handle),
    /// A completion to appear on one of the disk's queues.
    ///
    /// The first wait in this kernel woken by a *device* rather than by
    /// another thread. Everything else here is one piece of software
    /// telling another; this one is the disk saying it has finished,
    /// through an interrupt, which is the whole point of giving it a
    /// vector of its own.
    Disk(u16),
    /// A GPU semaphore release, announced by a non-stall interrupt.
    ///
    /// One kind for the whole card on purpose: the waiter re-checks its
    /// own semaphore word on waking, so memory stays the authority and
    /// a wake meant for another submission costs one read. Spurious and
    /// lost wakes are both absorbed by that design plus the sleep
    /// backstop.
    Gpu,
    /// A word of a program's memory to change, named by its address.
    ///
    /// What `WaitOnAddress` is, and what every lock and condition
    /// variable in `kernel32` is built on: a thread that finds a lock
    /// taken sleeps here, and the thread that releases it wakes whoever
    /// named the same address. The waiter re-reads the word on waking,
    /// so memory stays the authority. A program's own is named with
    /// `word_of_ours`, because two programs' locks are often at the same
    /// address and each would wake the other's.
    Address(u64),
    /// Something of the kernel's that a program has a handle to
    /// (`life.rs`), by its place in the kernel's memory.
    Object(u64),
    /// Any of several of these, which the thread has a list of
    /// (`arm_any`). Not a reason to wake anybody by.
    Any,
    /// Something to happen to a socket, by its number, or to any socket
    /// a process watches (`socket.rs`).
    Net(u64),
    /// The sound chip to have finished a period (`sound.rs`).
    Sound,
    /// A moment, as a reading of the cycle counter. The only wait that
    /// needs no waker - the scheduler compares the clock.
    Until(u64),
}

impl Wait {
    /// One word, so a core that does not own the waiting thread can
    /// compare and clear it with a single atomic operation.
    ///
    /// A tag in the top byte and the subject underneath. `Until` carries
    /// a full 64-bit deadline that will not fit beside a tag - and does
    /// not need to, because nothing ever wakes an `Until`: the scheduler
    /// compares it against the clock, and the deadline lives in
    /// `waiting_until` where only the owning core touches it.
    pub fn pack(self) -> u64 {
        let (tag, subject): (u64, u64) = match self {
            Wait::PipeData(n) => (1, n as u64),
            Wait::PipeRoom(n) => (2, n as u64),
            Wait::Thread(h) => (3, h.as_u64()),
            Wait::Disk(n) => (4, n as u64),
            Wait::Until(_) => (5, 0),
            Wait::Gpu => (6, 0),
            Wait::Address(at) => (7, at),
            Wait::Net(who) => (9, who),
            Wait::PipeNews(who) => (8, who),
            Wait::Sound => (10, 0),
            Wait::Card => (11, 0),
            Wait::Object(at) => (12, at),
            Wait::Any => (13, 0),
        };
        (tag << 56) | (subject & 0x00FF_FFFF_FFFF_FFFF)
    }

    /// The reason back out of its packed word, for somebody reporting
    /// on a thread rather than waking it. `until` supplies the deadline
    /// an `Until` could not carry. The subject comes back as it was
    /// packed - fifty-six bits, which holds every address a program
    /// has.
    pub fn unpack(packed: u64, until: u64) -> Option<Wait> {
        let subject = packed & 0x00FF_FFFF_FFFF_FFFF;
        Some(match packed >> 56 {
            1 => Wait::PipeData(subject as usize),
            2 => Wait::PipeRoom(subject as usize),
            3 => Wait::Thread(Handle::from_u64(subject)),
            4 => Wait::Disk(subject as u16),
            5 => Wait::Until(until),
            6 => Wait::Gpu,
            7 => Wait::Address(subject),
            9 => Wait::Net(subject),
            8 => Wait::PipeNews(subject),
            10 => Wait::Sound,
            11 => Wait::Card,
            12 => Wait::Object(subject),
            13 => Wait::Any,
            _ => return None,
        })
    }

    /// Whether a packed word is an `Until`, which is the one wait the
    /// scheduler resolves itself.
    fn packed_is_until(packed: u64) -> bool {
        packed >> 56 == 5
    }
}

impl Thread {
    /// The GS base this thread's ring 3 runs with, which is what sits
    /// parked in KERNEL_GS_BASE while the thread is in the kernel.
    ///
    /// Its own thread block if it has one, its process's otherwise -
    /// the main thread's. With neither - a kernel thread, a Linux
    /// program, or a process laid out so far that it has no block yet -
    /// this core's own block: never a value left over from whichever
    /// thread ran before, which is what parking nothing meant. A
    /// program's block left behind gives the next ring 3 entry
    /// another program's GS, or, through the system call stub's
    /// `swapgs`, makes the kernel read a program's block as its own.
    fn parked_block(&self) -> u64 {
        if self.teb != 0 {
            return self.teb;
        }
        match unsafe { self.process.as_ref() } {
            Some(p) if p.teb != 0 => p.teb,
            _ => crate::percpu::block_address(),
        }
    }

    /// Whether this thread can be given a core.
    fn runnable(&self) -> bool {
        use core::sync::atomic::Ordering;
        if self.done.load(core::sync::atomic::Ordering::Acquire) {
            return false;
        }
        let packed = self.waiting.load(Ordering::Acquire);
        let asleep = self.asleep.load(Ordering::Acquire);
        if packed == 0 || !asleep {
            // Nothing wanted, or armed and not yet stopped for it: the
            // thread has said what it wants and has not given up the
            // core, so it is still runnable.
            return true;
        }
        if Wait::packed_is_until(packed) {
            return crate::time::cycles() >= self.waiting_until;
        }
        // Asleep for something a waker names. Woken by its backstop if
        // nothing else woke it, which should be rare now that arming
        // comes first.
        crate::time::cycles() >= self.waiting_until
    }
}

/// Says what this thread is about to wait for, without waiting yet.
///
/// Called *before* the condition is checked. A wake that arrives between
/// this and `sleep` cancels the sleep, which is the right answer: the
/// thing being waited for has happened. Checking first and arming after
/// loses that wake and sleeps on a condition that is already true - the
/// bug this ordering exists to prevent, and the one that cost a run of
/// the pipe check before it was understood.
pub fn arm(reason: Wait) {
    use core::sync::atomic::Ordering;
    unsafe {
        let t = threads();
        let current = t.current;
        let Some(th) = t.list[current].as_mut() else { return };
        th.waiting.store(reason.pack(), Ordering::Release);
        th.asleep.store(false, Ordering::Release);
        th.last_wait.store(reason.pack(), Ordering::Relaxed);
        th.last_armed.store(crate::time::cycles(), Ordering::Relaxed);
        if let Wait::Until(when) = reason {
            // The only wait whose subject does not fit beside its tag,
            // and the only one no waker names.
            th.waiting_until = when;
            th.last_until.store(when, Ordering::Relaxed);
        }
    }
    // The caller looks at its condition next, and x86 lets that load pass
    // the store above: it could read the old answer while a waker, having
    // written the new one, still found nobody waiting - and then sleep on
    // something that has happened. Only a full fence keeps the order.
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// `arm`, for whichever of several things happens first, each as
/// `Wait::pack` has it. One that a waker names is all this is for: a
/// moment goes to `sleep_until`.
pub fn arm_any(reasons: &[u64]) {
    use core::sync::atomic::Ordering;
    let Some(me) = me() else { return };
    let th = unsafe { &*me };
    let reason = match reasons {
        [one] => *one,
        _ => {
            for (to, &r) in th.any.iter().zip(reasons) {
                to.store(r, Ordering::Relaxed);
            }
            th.any_of.store(reasons.len().min(crate::wait::MOST), Ordering::Relaxed);
            Wait::Any.pack()
        }
    };
    th.asleep.store(false, Ordering::Release);
    th.waiting.store(reason, Ordering::Release);
    th.last_wait.store(reason, Ordering::Relaxed);
    th.last_armed.store(crate::time::cycles(), Ordering::Relaxed);
    // As in `arm`.
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// A word of the running program's memory, to be woken by.
pub fn word_of_ours(at: u64) -> Wait {
    word_of(crate::process::current().map_or(0, |p| p.id), at)
}

/// The same of any program's, by its number.
pub fn word_of(who: u64, at: u64) -> Wait {
    // A program's addresses end below bit 44. Above it goes which program,
    // as far as there is room: two of 4096 share a name, and wake each
    // other for nothing.
    Wait::Address(at & WORD_ADDRESS | (who & 0xFFF) << 44)
}

/// Where such a word is.
pub const WORD_ADDRESS: u64 = (1 << 44) - 1;

/// Gives up the core, if nothing has cancelled the wait since it was
/// armed.
///
/// The caller is in a loop: arm, check, sleep, repeat. It must check its
/// own condition again on waking, because being woken means the
/// condition *may* hold - two readers woken by one byte, and only one
/// of them gets it.
pub fn sleep() {
    // How long a lost wake can cost. With arming before checking there
    // should not be one; this is the backstop that makes "cannot hang"
    // a property of the design rather than of the care taken at each
    // call site.
    sleep_at_most(1)
}

/// `sleep`, with a backstop of the caller's own: for a thread that has
/// something to do every so often and something it can be woken for
/// before, which at a millisecond would wake a thousand times a second
/// to find neither.
pub fn sleep_at_most(ms: u64) {
    sleep_until(crate::time::cycles() + crate::time::ms(ms).max(1));
}

/// `sleep`, with its backstop as a moment.
pub fn sleep_until(when: u64) {
    let armed = unsafe {
        use core::sync::atomic::Ordering;
        let t = threads();
        let current = t.current;
        match t.list[current].as_mut() {
            Some(th) => {
                let packed = th.waiting.load(Ordering::Acquire);
                if packed != 0 {
                    // An `Until` already holds its own deadline and must
                    // not have it shortened to the backstop.
                    if !Wait::packed_is_until(packed) {
                        th.waiting_until = when;
                    }
                    th.asleep.store(true, Ordering::Release);
                    // Asleep inside a system call is stopped, for anyone
                    // asking (`stopped`) - even if nothing else wants
                    // this core and the switch below never happens.
                    hold_vectors(th);
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    };
    if armed {
        yield_now();
    }
}

/// Stops arming, for a thread that has got what it wanted.
pub fn disarm() {
    use core::sync::atomic::Ordering;
    unsafe {
        let t = threads();
        let current = t.current;
        if let Some(th) = t.list[current].as_mut() {
            th.waiting.store(0, Ordering::Release);
            th.asleep.store(false, Ordering::Release);
            th.waiting_until = 0;
        }
    }
}

/// Wakes everything waiting for one thing.
///
/// Everything, not one: which waiter should get the byte is not this
/// function's business, and a waker that picks wrongly leaves a thread
/// asleep with its condition true.
pub fn wake(reason: Wait) {
    use core::sync::atomic::Ordering;
    let want = reason.pack();
    // Every core, not just this one. The thing being reported happened
    // wherever the device interrupted or the writer was running, and the
    // thread that cared is in whichever core's list it was created on -
    // which is a different question entirely. A waker that searched only
    // its own core left threads asleep on other cores holding conditions
    // that were already true.
    //
    // No lock is taken, and none can be: `yield_now` holds raw pointers
    // into a list across a stack switch, so a waker that waited for a
    // lock would wait for a thread that cannot answer until it is
    // scheduled. The two fields touched here are atomic for exactly this
    // reason, and the slots themselves never move - a fixed array rather
    // than a growing one, so a list cannot be reallocated out from under
    // this scan.
    //
    // What was changed before this call has to be seen by a thread that says
    // after it that it waits: this fence, and the one in `arm` between its
    // saying so and its looking. Then everybody's word is only read. It was
    // exchanged, and with two hundred threads asleep that was two hundred
    // lines taken from whatever core had them, for every event set.
    core::sync::atomic::fence(Ordering::SeqCst);
    let any = Wait::Any.pack();
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire);
        for slot in 0..used.min(PER_CORE) {
            let Some(th) = t.list[slot].as_ref() else {
                continue;
            };
            let now = th.waiting.load(Ordering::Acquire);
            if now != want && now != any {
                continue;
            }
            let woken = if now == want {
                th.waiting.compare_exchange(now, 0, Ordering::AcqRel, Ordering::Acquire).is_ok()
            } else {
                let n = th.any_of.load(Ordering::Relaxed).min(crate::wait::MOST);
                th.any[..n].iter().any(|r| r.load(Ordering::Relaxed) == want)
                    && th.waiting.compare_exchange(now, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok()
            };
            if woken {
                th.asleep.store(false, Ordering::Release);
                crate::idle::kick(cpu);
            }
        }
    }
}

/// Takes a lock, giving up the core rather than spinning while somebody
/// else holds it.
///
/// This exists because of a deadlock with three parts, none of which is
/// wrong on its own.
///
/// A syscall runs with interrupts disabled from end to end: the entry
/// stub clears the flag through SFMASK, because it executes several
/// instructions on the user's stack pointer before it has one of its
/// own, and an interrupt in that window would push the kernel's state
/// onto a stack ring 3 chose. Nothing turns them back on afterwards.
///
/// A thread waiting for the disk now gives up the core, which is the
/// whole point of giving the controller a vector - and it does so while
/// holding whatever lock the read was taken under.
///
/// A second thread then wants that lock and spins for it. Inside a
/// syscall, with interrupts off, the timer cannot preempt it, so the
/// thread holding the lock is never scheduled back to release it, and
/// the machine stops. Found by asking the emulator's monitor for the
/// instruction pointer: `vfs::stat` plus fifty bytes, with RFLAGS
/// reading 0x2 - the interrupt flag clear.
///
/// Spinning needs the timer. Yielding does not: it is a voluntary
/// switch and works with interrupts off, which is exactly the situation
/// it has to work in. So a lock that can be held across a sleep is taken
/// with this instead.
#[track_caller]
pub fn hold<T>(lock: &crate::lock::Mutex<T>) -> crate::lock::MutexGuard<'_, T> {
    if let Some(held) = lock.try_lock() {
        return held;
    }
    // Not while pinned, and not before there is a scheduler: both mean
    // there is nobody to hand the core to, and the holder will have to
    // release it without our help. And not at once: most of these are
    // held for as long as it takes to copy a page, and giving the core
    // away for that was to come back milliseconds later and find
    // somebody else had it.
    let mut waiting = crate::lock::Waiting::new(lock.number(), core::panic::Location::caller());
    loop {
        if let Some(held) = lock.try_lock() {
            return held;
        }
        waiting.turn();
    }
}

/// Whether the core may be handed to another thread from here, whoever asks.
pub fn may_give_up() -> bool {
    ready() && preempt_off_here() == 0
}

/// `hold` with a deadline: None when the lock was not had in `ms`
/// milliseconds - for a path that must finish whether or not whoever
/// holds the lock ever lets go (poweroff).
pub fn hold_for<T>(lock: &crate::lock::Mutex<T>, ms: u64) -> Option<crate::lock::MutexGuard<'_, T>> {
    let began = crate::time::cycles();
    loop {
        if let Some(held) = lock.try_lock() {
            return Some(held);
        }
        if crate::time::ms_since(began) >= ms {
            return None;
        }
        if may_give_up() {
            yield_now();
        } else {
            crate::lock::wait_a_little();
        }
    }
}

impl Threads {
    /// A thread in the slot past the last. The caller has `FILLING`.
    fn fresh(&mut self, name: &'static str, entry: extern "C" fn() -> !, arg: u64, suspended: u32)
        -> Option<(usize, u32)>
    {
        use core::sync::atomic::Ordering;
        let slot = self.used.load(Ordering::Relaxed);
        if slot == PER_CORE {
            return None;
        }
        if self.list.0[slot / BLOCK].load(Ordering::Relaxed).is_null() {
            self.list.add(slot);
        }
        // One that `trim` let go of has a finished thread in it still.
        let generation = match self.list[slot].as_mut() {
            Some(th) => {
                th.free.store(false, Ordering::Relaxed);
                unsafe { th.renew(name, entry, arg, suspended) }
            }
            None => {
                let mut th = Thread::new(name, entry);
                th.start_arg = arg;
                th.suspended.reset(0, suspended);
                self.list[slot] = Some(th);
                0
            }
        };
        self.used.store(slot + 1, Ordering::Release);
        crate::idle::kick(self.cpu);
        Some((slot, generation))
    }

    /// Lets go of finished threads at the end of the slots, past the first
    /// block: every switch looks through all that are used, and every wake
    /// through all that every core has. After eight hundred threads had
    /// come and gone, setting an event took eight times what it had.
    ///
    /// By the owning core with interrupts off, so none of these is running.
    /// Another core may be reading one, and finds it as it was: finished.
    fn trim(&mut self) {
        use core::sync::atomic::Ordering;
        let gone = |t: &Threads, n: usize| {
            n > BLOCK && t.list[n - 1].as_ref().is_some_and(|th| th.free.load(Ordering::Acquire))
        };
        if !gone(self, self.used.load(Ordering::Relaxed)) {
            return;
        }
        // Whoever has it is giving some core a thread. There is always a
        // next time.
        let Some(_filling) = FILLING.try_lock() else { return };
        let mut n = self.used.load(Ordering::Relaxed);
        while gone(self, n) {
            n -= 1;
        }
        self.used.store(n, Ordering::Release);
    }

    /// Gives away the slot of the finished thread the last switch left.
    /// Called with interrupts off, by whatever is running since.
    fn retire(&mut self) {
        use core::sync::atomic::Ordering;
        let r = core::mem::replace(&mut self.retiring, NONE_RETIRING);
        if r == NONE_RETIRING || r == self.current {
            return;
        }
        if let Some(th) = self.list[r].as_ref() {
            if th.done.load(Ordering::Acquire) {
                th.free.store(true, Ordering::Release);
            }
        }
        self.trim();
    }

    /// The next thread along that can be given the core, other than
    /// `from` and the one that stops it: an urgent one if there is one and
    /// they have not had their share.
    fn another(&self, from: usize, n: usize) -> Option<usize> {
        let mut next = None;
        for i in (1..n).map(|step| (from + step) % n) {
            let Some(th) = self.list[i].as_ref() else { continue };
            let urgent = th.urgent.load(core::sync::atomic::Ordering::Relaxed) != 0;
            if i == self.idle || (next.is_some() && !urgent) || !th.runnable() {
                continue;
            }
            if urgent && self.urgent_may(crate::time::cycles()) {
                return Some(i);
            }
            next = next.or(Some(i));
        }
        next
    }

    /// Whether an urgent thread still goes ahead of the others.
    ///
    /// Any program can say that a thread of its is urgent, as on Windows,
    /// so it must not be worth lying about: they get half the core that way
    /// between them, and past that are threads like the rest until the
    /// turn is over. A sound thread needs a fraction of that.
    fn urgent_may(&self, now: u64) -> bool {
        let turn = crate::time::ms(URGENT_TURN_MS);
        now.saturating_sub(self.urgent_from) >= turn || self.urgent_had < turn / 2
    }

    /// Whether `i` is urgent and may still be.
    fn goes_first(&self, i: usize, now: u64) -> bool {
        self.list[i].as_ref().is_some_and(|th| th.urgent.load(core::sync::atomic::Ordering::Relaxed) != 0)
            && self.urgent_may(now)
    }

    /// Counts what an urgent thread has just had against their share.
    fn charge_urgent(&mut self, now: u64, had: u64) {
        if now.saturating_sub(self.urgent_from) >= crate::time::ms(URGENT_TURN_MS) {
            self.urgent_from = now;
            self.urgent_had = 0;
        }
        self.urgent_had += had;
    }

    /// The first moment any thread here waits for.
    fn first_deadline(&self, n: usize) -> u64 {
        use core::sync::atomic::Ordering;
        self.list
            .first(n)
            .flatten()
            .filter(|th| !th.done.load(Ordering::Acquire) && th.asleep.load(Ordering::Acquire))
            .map(|th| th.waiting_until)
            .min()
            .unwrap_or(u64::MAX)
    }
}

/// The longest a core stays stopped with no deadline of its own. Nothing
/// is known to need it: it is what a wake nobody sent would cost.
const LONGEST_STOP_MS: u64 = 10;

/// What a core does when it has nothing to do: gives itself to any thread
/// here that can run, and when there is none, and `wanted` is not so
/// either, stops until there may be (`idle.rs`).
///
/// For the loop at the bottom of each core, called over and over with
/// interrupts on. `wanted` is what else that loop looks for; whoever
/// brings it about says so with `idle::kick`.
pub fn idle_once(wanted: impl Fn() -> bool) {
    use x86_64::instructions::interrupts;
    interrupts::disable();
    let cpu = which_core();
    unsafe {
        let t = threads();
        t.idle = t.current;
    }
    interrupts::enable();
    // Back from here when no other thread on this core can run.
    yield_now();
    interrupts::disable();
    crate::song::idle();
    let spin = crate::idle::mode() == crate::idle::Mode::Spin || preempt_off_here() != 0;
    if !spin {
        crate::idle::lie_down(cpu);
        let until = unsafe {
            let t = threads();
            t.retire();
            t.trim();
            let n = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
            if t.another(t.current, n).is_some() || wanted() { 0 } else { t.first_deadline(n) }
        };
        let now = crate::time::cycles();
        let until = until.min(now + crate::time::ms(LONGEST_STOP_MS));
        if until > now && crate::apic::arm_in(until - now) {
            crate::idle::stop(cpu, until - now);
            interrupts::disable();
            // Whoever runs next is preempted at the usual interval.
            crate::apic::rearm();
        }
        crate::idle::get_up(cpu);
    }
    unsafe { threads().idle = NO_IDLE };
    interrupts::enable();
    if spin {
        for _ in 0..100 {
            core::hint::spin_loop();
        }
    }
}

/// The bottom of the boot processor, whose first thread went on to be the
/// shell. The other cores' first threads are their own bottoms.
extern "C" fn idle_thread() -> ! {
    loop {
        idle_once(|| false);
    }
}

/// Gives this core a thread for when it has nothing to do.
pub fn start_idle_thread() {
    spawn("idle", idle_thread);
}

/// For the middle of a long piece of work inside a system call, where
/// interrupts are off and nothing is locked: lets whatever has waited a
/// millisecond have the core. Laying out a program of two hundred megabytes
/// took more than a second, and kept the timer, the sound and every other
/// core's shootdowns waiting for all of it.
///
/// Costs a look at the clock, so it may be called often. Where interrupts
/// are on it does nothing: the timer does this.
pub fn give_way() {
    if x86_64::instructions::interrupts::are_enabled() || !can_wait() {
        return;
    }
    let shut_for = crate::time::cycles().saturating_sub(unsafe { threads().let_in });
    if shut_for > crate::time::ms(1) {
        yield_now();
    }
}

pub fn yield_now() {
    let was_on = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::disable();
    let flags = if was_on { FRESH_FLAGS } else { 0x002 };

    unsafe {
        let t = threads();
        // The finished thread the last switch left, if it left one. That
        // switch has completed - this code is running on whatever it
        // switched to, or on something later - so the finished thread's
        // context was saved for the last time and nothing will run on
        // its stacks again. Only now can its slot be given away.
        t.retire();
        let n = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
        if n < 2 {
            if was_on {
                x86_64::instructions::interrupts::enable();
            }
            return;
        }
        let from = t.current;
        // Anyone else who can use it; then the thread that stops the core
        // - which looks again before it does, so a thread that yields and
        // could go on comes straight back.
        //
        // That thread runs with interrupts on, and a thread asking inside
        // a system call has them off. Two of those polling in turn would
        // keep them off between them - no timer, no nudge, and another
        // core waiting half a second for a shootdown to be answered - so
        // once they have been off for a millisecond it goes first, and
        // hands the core on having let in whatever was waiting.
        let now = crate::time::cycles();
        let shut = !was_on && now.saturating_sub(t.let_in) > crate::time::ms(1);
        if was_on {
            t.let_in = now;
        }
        let bottom = (t.idle != NO_IDLE && t.idle != from).then_some(t.idle);
        let to = if shut { bottom.or_else(|| t.another(from, n)) } else { t.another(from, n).or(bottom) }
            .unwrap_or(from);
        if from == t.idle && to != from {
            crate::idle::get_up(which_core());
        }
        // Nothing else can run. The thread that asked to wait is woken
        // instead of the machine stopping: it asks its own question
        // again, which is the behaviour everything had before there was
        // any waiting at all.
        if to == from {
            if let Some(th) = t.list[from].as_ref() {
                th.waiting.store(0, core::sync::atomic::Ordering::Release);
                th.asleep.store(false, core::sync::atomic::Ordering::Release);
            }
            if was_on {
                x86_64::instructions::interrupts::enable();
            }
            return;
        }
        t.current = to;
        t.switches += 1;
        crate::trace!(Switch, from, to, t.switches);
        // Leaving a finished thread for the last time: its slot can be
        // reused once this switch is over, which the next one will know.
        if t.list[from]
            .as_ref()
            .is_some_and(|th| th.done.load(core::sync::atomic::Ordering::Acquire))
        {
            t.retiring = from;
        }

        // The ledger: the cycles since the last switch belong to the
        // thread that just spent them, and the incoming thread's turn
        // opens with its weight's worth of extra slices.
        let now = crate::time::cycles();
        if let Some(th) = t.list[from].as_ref() {
            th.ran_cycles.fetch_add(
                now.saturating_sub(t.last_switch),
                core::sync::atomic::Ordering::Relaxed);
            if th.urgent.load(core::sync::atomic::Ordering::Relaxed) != 0 {
                t.charge_urgent(now, now.saturating_sub(t.last_switch));
            }
        }
        t.last_switch = now;
        if let Some(th) = t.list[to].as_mut() {
            let w = th.weight.load(core::sync::atomic::Ordering::Relaxed);
            th.slice_left = w.saturating_sub(1).min(63);
        }

        // Everything the processor holds that belongs to a thread
        // rather than to the core, moved over before the stacks are.
        //
        // Done here rather than after the switch because a thread that
        // has never run does not come back through this function - it
        // lands on its entry point with whatever the processor was
        // left holding. Setting it up for the thread we are going to,
        // while still standing on the thread we are leaving, is the
        // only arrangement that covers both.
        // Raw pointers because both borrows are live across the switch,
        // and one of them is on a stack that is about to stop existing.
        // Taken before anything else touches the slots, so the borrow
        // checker is not asked to hold two mutable paths at once.
        let save: *mut Context = match t.list[from].as_mut() {
            Some(th) => {
                // Saved once per way in from ring 3: a thread that has
                // already saved them since (`hold_vectors`, at a sleep or
                // parking) holds exactly what the processor does, since
                // the kernel never touches a vector register. Anyone
                // else - a kernel thread, or one on its first switch
                // since it came in - saves them now, and for one that
                // came in from ring 3 they are the program's.
                let from_user = th.user_frame.load(core::sync::atomic::Ordering::Relaxed) != 0;
                if !(from_user && th.fx_held.load(core::sync::atomic::Ordering::Relaxed)) {
                    save_vectors(th);
                    if from_user {
                        th.fx_held.store(true, core::sync::atomic::Ordering::Release);
                    }
                }
                &mut th.ctx
            }
            None => return,
        };
        let load: *const Context = match t.list[to].as_ref() {
            Some(th) => {
                install(th);
                &th.ctx
            }
            None => return,
        };
        switch(save, load, flags);
    }
    // Interrupts are back to whatever `flags` promised: `popfq` on the
    // way back in restored them. Nothing to do here.
}

/// Tells the scheduler which process this thread is running, so that
/// switching away and back puts the right page tables and thread block
/// in place.
///
/// # Safety
/// `p` must stay where it is for as long as this thread runs it.
pub unsafe fn attach_process(p: *mut crate::process::Process) {
    unsafe {
        let t = threads();
        let i = t.current;
        let so_far = held_so_far(t, i);
        if let Some(th) = t.list[i].as_mut() {
            if !p.is_null() && th.process != p {
                th.counted_from.store(so_far, core::sync::atomic::Ordering::Relaxed);
            }
            th.process = p;
            if !p.is_null() {
                th.owner.store(p, core::sync::atomic::Ordering::Release);
            }
        }
    }
}

/// Attaches a process and hands back whatever was attached before.
///
/// For code that has to borrow a thread's attachment and give it back.
/// Laying out a process does: it needs the new process attached while it
/// writes into that address space, and the thread it runs on may already
/// be running a program of its own - which is exactly the case when one
/// program asks for another. Detaching unconditionally afterwards left
/// the caller with no process, so the next switch back to it loaded the
/// kernel's tables and it faulted in ring 3 with nothing mapped.
///
/// # Safety
/// As `attach_process`.
pub unsafe fn swap_process(p: *mut crate::process::Process) -> *mut crate::process::Process {
    unsafe {
        let t = threads();
        let i = t.current;
        let Some(th) = t.list[i].as_mut() else {
            return core::ptr::null_mut();
        };
        let was = th.process;
        th.process = p;
        // And the parked GS base along with it, so that it names the
        // block of whatever is attached now. `install` parks one on every
        // switch, chosen by the attachment at that moment - and in the
        // middle of a borrow that is the borrowed process, not this
        // thread's own. A program's CreateProcess lays its child out on
        // the program's thread; a switch during the layout, before the
        // child had a thread block, left this core's own block parked,
        // the borrow ended without putting the program's back, and the
        // system call returned to ring 3 with the kernel's block as GS.
        // The program's next `gs:[0x30]` faulted, and so did its
        // exception dispatcher, which reads the same field (2026-12-23).
        // The thread is in the kernel here, with this core's block
        // active, so the register written is the parked one.
        let restored = Thread::parked_block(th);
        x86_64::registers::model_specific::KernelGsBase::write(
            x86_64::VirtAddr::new(restored),
        );
        was
    }
}

/// Leaves the process this thread was in, and leaves it the time spent
/// there: a program's total is its living threads' and what its finished
/// ones left. Every caller still holds the process here - the thread that
/// frees it waits for this one, or is this one and frees it next.
pub fn detach_process() {
    unsafe {
        let t = threads();
        let i = t.current;
        let so_far = held_so_far(t, i);
        if let Some(th) = t.list[i].as_mut() {
            if !th.process.is_null() {
                let mine = so_far.saturating_sub(th.counted_from.load(core::sync::atomic::Ordering::Relaxed));
                (*th.process).spent.fetch_add(mine, core::sync::atomic::Ordering::Relaxed);
            }
            th.process = core::ptr::null_mut();
        }
    }
}

/// `Thread::urgent`: a program gave it the highest priority there is.
pub const TIME_CRITICAL: u32 = 1;
/// `Thread::urgent`: it said it is one of those that play (`avrt.dll`).
pub const PRO_AUDIO: u32 = 2;
/// It is the kernel's, and does what a device has just asked for.
pub const DEVICE: u32 = 4;

/// Gives a thread one of the reasons to be urgent, or takes it. The caller
/// has made sure that it may speak for that thread.
pub fn set_urgent(handle: Handle, why: u32, on: bool) {
    use core::sync::atomic::Ordering;
    with_thread(handle, |th| {
        if on { th.urgent.fetch_or(why, Ordering::Relaxed) } else { th.urgent.fetch_and(!why, Ordering::Relaxed) }
    });
}

/// The stack this thread lands on when it leaves ring 3.
pub fn landing_stack_top() -> u64 {
    unsafe {
        let t = threads();
        t.list[t.current].as_ref().map(|th| th.kernel_stack).unwrap_or(0)
    }
}

/// Writes this thread's vector registers somewhere they will survive.
fn save_vectors(t: &mut Thread) {
    unsafe { crate::xstate::save(&mut *t.vectors as *mut VectorState as *mut u8) };
}

/// Hands the processor everything that belongs to the thread about to
/// run.
///
/// Five things, and every one of them is a silent wrong answer rather
/// than a fault if it is left behind:
///
/// - the vector registers, which a user program uses constantly and
///   the kernel never touches, so nothing would notice them being
///   another program's;
/// - the stack the processor lands on when it leaves ring 3, which is
///   one per core in the task state segment and has to be one per
///   thread the moment two threads are in ring 3;
/// - the stack the system call stub switches to, for the same reason;
/// - the page tables, so a process reads its own memory;
/// - and the GS base, which is the thread block a Windows program
///   finds everything else through.
fn install(t: &Thread) {
    // Only ever written by `save_vectors` and `reset`, so loadable.
    unsafe { crate::xstate::restore(&*t.vectors as *const VectorState as *const u8) };

    if t.kernel_stack != 0 {
        crate::gdt::set_privilege_stack(t.kernel_stack);
        crate::percpu::set_syscall_stack(t.kernel_stack);
    }

    match unsafe { t.process.as_ref() } {
        Some(p) => unsafe {
            crate::process::become_current(t.process);
            crate::trace!(Tables, p.space.frame().start_address().as_u64(), p.id);
            // Tagged, and skipped entirely when the same space is
            // already loaded - which is every switch between two
            // threads of one process, and used to empty the whole
            // translation buffer for nothing.
            crate::tlb::load(p.space.loaded());
            // KERNEL_GS_BASE, not the active base. This runs in the
            // kernel, and in the kernel the active base is always this
            // core's block - the stub swaps it there on the way in and
            // the timer does the same when it arrives from ring 3. The
            // register holding the *program's* block while the kernel
            // runs is this one, and a `swapgs` on the way out makes it
            // active again.
            // The thread's own block if it has one, the process's
            // otherwise - which is the main thread's. Two threads
            // sharing one block would each read the other's stack
            // bounds and thread id.
            x86_64::registers::model_specific::KernelGsBase::write(
                x86_64::VirtAddr::new(Thread::parked_block(t)),
            );
            // And FS, which is where a Linux program keeps its
            // thread-local storage. Written directly rather than parked,
            // because unlike GS there is no second register holding the
            // kernel's own value - the kernel does not use FS at all, so
            // the program's base can simply stay in it.
            let fs = p.fs_base.load(core::sync::atomic::Ordering::Relaxed);
            if fs != 0 {
                x86_64::registers::model_specific::Msr::new(0xC000_0100).write(fs);
            }
        },
        None => unsafe {
            crate::process::become_current(core::ptr::null_mut());
            if let Some(kernel) = crate::process::kernel_loaded() {
                crate::tlb::load(kernel);
            }
            // A kernel thread has no block of its own to go back to,
            // and leaving a dead program's where the next `swapgs` will
            // find it is how an earlier bug here read.
            x86_64::registers::model_specific::KernelGsBase::write(
                x86_64::VirtAddr::new(Thread::parked_block(t)),
            );
        },
    }
}

// ---- preemption -----------------------------------------------------

/// How many reasons there are not to switch right now, on each core.
///
/// A spinlock on one core and a preemptive scheduler are a deadlock
/// looking for a place to happen: preempt a thread holding the screen
/// lock, schedule a thread that prints, and the second one spins on a
/// lock the first will never get back to release. So code that holds a
/// lock raises this, and the timer declines.
///
/// Per core, because that hazard is per core: what must not happen is
/// *this* core switching away from a thread holding a lock. It was one
/// count for the whole machine - "one core's worth of state; it becomes
/// per-CPU with the run queues", and the run queues became per-CPU
/// without it - and so a `NoPreempt` on one core stopped the timer on
/// every other. That froze the laptop whole. A program presenting
/// frames in a tight loop took the screen lock inside a `NoPreempt`
/// thousands of times a second on core 0; the compositor on core 1,
/// preempted for a moment while it held that lock without one, was
/// replaced by core 1's own loop, which never yields; and core 0, now
/// spinning for the lock with its count raised, kept core 1's timer
/// from ever preempting that loop. Neither core could move again, and
/// every other core that gave its thread up lost it to its own loop the
/// same way. `a_lock_held_on_another_core` in the boot checks does
/// exactly this, and failed every time until the count was per core.
///
/// Each on a cache line of its own. They lay side by side, and every lock
/// that is held with preemption off - the heap's, the frames', the
/// screen's - writes to its core's twice: with four cores allocating at
/// once an allocation cost fourteen times what it does alone, most of it
/// waiting for a line another core had just written (`bench`, 2026-12-30).
#[repr(align(64))]
struct Alone(core::sync::atomic::AtomicUsize);
static PREEMPT_OFF: [Alone; crate::percpu::MAX_CPUS] =
    [const { Alone(core::sync::atomic::AtomicUsize::new(0)) }; crate::percpu::MAX_CPUS];

/// Adds to one of them without the bus: only its own core ever writes it,
/// and an interrupt between two instructions of one core cannot come into
/// the middle of one. Nothing is moved past it by the compiler, and on this
/// processor nothing by the machine that would matter to the same core.
#[inline(always)]
fn count_here(slot: usize, by: isize) {
    let at = PREEMPT_OFF[slot].0.as_ptr();
    unsafe { core::arch::asm!("add qword ptr [{}], {}", in(reg) at, in(reg) by, options(nostack)) };
}

/// This core's count. Found without GS, which an interrupt handler
/// cannot trust - see `which_core`. Clamped, because the earliest
/// allocations of a boot take a `NoPreempt` before this core's number
/// has been set, and whatever the register holds then must still name
/// a slot; the guard remembers which, so it always gives back the one
/// it took.
fn preempt_off_slot() -> usize {
    which_core().min(crate::percpu::MAX_CPUS - 1)
}

fn preempt_off_here() -> usize {
    PREEMPT_OFF[preempt_off_slot()].0.load(core::sync::atomic::Ordering::Acquire) & !OWED
}

/// In the same word: the timer came round while the count was raised, and
/// went away again. It used to be left at that until the next tick, which
/// found the count raised as likely as not; a thread that does little but
/// print holds a lock nearly all of the time, and with one on every core a
/// sleeper due after a second and a half was still waiting ten seconds later
/// (`crash panic busy`, 2026-12-30). Now the last one to lower the count
/// makes the switch the timer could not.
///
/// The top bit, so that lowering the count says whether it is set.
const OWED: usize = 1 << 63;

/// The count was lowered, and a switch is owed.
#[cold]
#[inline(never)]
fn pay(slot: usize) {
    // Still held by somebody further out, who will come by here too; or
    // with interrupts off, where nothing may switch: the next one to lower
    // it, or the next tick.
    if PREEMPT_OFF[slot].0.load(core::sync::atomic::Ordering::Relaxed) != OWED
        || !x86_64::instructions::interrupts::are_enabled()
    {
        return;
    }
    x86_64::instructions::interrupts::disable();
    PAID.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    preempt();
    x86_64::instructions::interrupts::enable();
}

/// Switches made that way.
static PAID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub fn paid() -> u64 {
    PAID.load(core::sync::atomic::Ordering::Relaxed)
}

/// How many reasons this core has not to switch.
pub fn held_off() -> usize {
    preempt_off_here()
}

/// Set once the scheduler is ready to be interrupted into. Until then
/// the timer is just a clock.
static PREEMPTIBLE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Raised while a lock is held. Drop it and preemption on this core
/// resumes. Remembers its core: a thread holding one cannot be moved,
/// so it is the same core at the drop, and saying so costs nothing.
pub struct NoPreempt(usize);

impl NoPreempt {
    pub fn new() -> Self {
        let slot = preempt_off_slot();
        count_here(slot, 1);
        Self(slot)
    }

    /// The core it is held off on, which is this one.
    #[inline(always)]
    pub fn core(&self) -> usize {
        self.0
    }
}

impl Default for NoPreempt {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NoPreempt {
    #[inline(always)]
    fn drop(&mut self) {
        let slot = self.0;
        let at = PREEMPT_OFF[slot].0.as_ptr();
        unsafe {
            core::arch::asm!("sub qword ptr [{}], 1", "js {}", in(reg) at, label { pay(slot) }, options(nostack));
        }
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

/// Whether the caller can safely give up the core and be woken later.
///
/// Not the same question as whether the timer may preempt it. A driver
/// deciding between sleeping and spinning has to know whether there is
/// a scheduler to come back from - during bring-up there is not, and a
/// sleep then is a thread that never wakes - and whether anything has
/// pinned the current thread to this core. Something holding the screen
/// lock under `NoPreempt` must not wander off and be scheduled back
/// elsewhere mid-sentence.
pub fn can_wait() -> bool {
    PREEMPTIBLE.load(core::sync::atomic::Ordering::Acquire)
        && preempt_off_here() == 0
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
    let word = &PREEMPT_OFF[preempt_off_slot()].0;
    if preempt_off_here() != 0 {
        PREEMPTED_LATE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        word.fetch_or(OWED, core::sync::atomic::Ordering::Relaxed);
        return false;
    }
    word.store(0, core::sync::atomic::Ordering::Relaxed);
    if runnable() < 2 {
        return false;
    }
    // A weighted thread keeps its core for the extra slices its turn
    // came with, as long as it still has work. The timer still comes
    // round; it just concedes this tick - unless there is somebody
    // urgent, who does not wait for extra slices to run out. An urgent
    // one keeps its core for as long as they may.
    unsafe {
        let t = threads();
        let now = crate::time::cycles();
        let so_far = now.saturating_sub(t.last_switch);
        if t.goes_first(t.current, now) && t.urgent_had + so_far < crate::time::ms(URGENT_TURN_MS) / 2 {
            return false;
        }
        let n = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
        let urgent = t.another(t.current, n).is_some_and(|i| t.goes_first(i, now));
        if let Some(th) = t.list[t.current].as_mut() {
            if th.slice_left > 0 && th.runnable() && !urgent {
                th.slice_left -= 1;
                return false;
            }
        }
    }
    // Ring 3 is no longer exempt.
    //
    // It used to be, because a switch saved the callee-saved registers
    // and nothing else - and a user program has vector registers the
    // kernel never touches, a landing stack the task state segment
    // held one of, and page tables of its own. Switching away from one
    // would have resumed it holding another program's XMM state, which
    // is a wrong answer rather than a fault.
    //
    // Nobody to give it to: the thread goes on, rather than by way of
    // the one that would stop the core.
    unsafe {
        let t = threads();
        t.retire();
        let n = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
        if t.another(t.current, n).is_none() {
            return false;
        }
    }
    // All three now move with the thread. The counter stays, because
    // it costs nothing and the day one of them is missed again it will
    // be the only thing that noticed.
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
    unsafe {
        let t = threads();
        let used = t.used.load(core::sync::atomic::Ordering::Acquire).min(PER_CORE);
        t.list.first(used).filter(|th| th.as_ref().is_some_and(|th| !th.done.load(core::sync::atomic::Ordering::Acquire))).count()
    }
}

/// Every thread on every core: (core, slot, name, weight, cycles
/// held, done). Read without locks, which the slots are built for -
/// they never move, never get reused, and `used` is release-published
/// - so this is the same walk the wakers already do. The numbers are
/// a snapshot and claim nothing more.
pub fn roster() -> alloc::vec::Vec<(usize, usize, &'static str, u32, u64, bool)> {
    use core::sync::atomic::Ordering;
    let mut out = alloc::vec::Vec::new();
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        for slot in 0..used {
            if let Some(th) = t.list[slot].as_ref() {
                out.push((cpu, slot, th.name,
                          th.weight.load(Ordering::Relaxed),
                          th.ran_cycles.load(Ordering::Relaxed),
                          th.done.load(Ordering::Acquire)));
            }
        }
    }
    out
}

/// One thread as somebody outside it can see it: what it is called,
/// whether it has the core, what it is waiting for, and where its
/// landing stack ends - which is where the way in from ring 3 left the
/// program's registers.
///
/// A snapshot read without locks, like `roster`. The thread goes on
/// running while it is being described, so any two fields may be from
/// slightly different moments; for a thread that is stuck, which is
/// what this is for, they are not.
#[derive(Clone, Copy)]
pub struct Glimpse {
    pub handle: Handle,
    pub name: &'static str,
    /// Holding its core right now.
    pub on_core: bool,
    /// What it is waiting for, if anything, and whether it has actually
    /// given up the core for it or has only said it is about to.
    pub waiting: Option<Wait>,
    pub asleep: bool,
    /// The last wait it armed, and when - see `Thread::last_wait`.
    pub last_wait: Option<Wait>,
    pub last_armed: u64,
    /// Cycles it has held a core, all told.
    pub ran_cycles: u64,
    /// Its suspend count: above zero, it is held off ring 3.
    pub suspended: u32,
    /// The top of its landing stack, zero if it has none.
    pub landing_top: u64,
}

/// Every unfinished thread running `process`, on every core.
///
/// A thread belongs to a process by what it has attached, which is what
/// the scheduler itself goes by when it decides which page tables to
/// load - so this cannot disagree with what will actually run.
pub fn threads_of(process: *const crate::process::Process) -> Vec<Glimpse> {
    use core::sync::atomic::Ordering;
    let mut out = Vec::new();
    if process.is_null() {
        return out;
    }
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        // Read once: the owning core changes it at every switch.
        let current = unsafe { core::ptr::read_volatile(&raw const t.current) };
        for slot in 0..used {
            let Some(th) = t.list[slot].as_ref() else { continue };
            if th.done.load(Ordering::Acquire) {
                continue;
            }
            // Written by the owning core when a program is attached; a
            // plain field, so read as one word that may be stale but is
            // never torn.
            let owner = unsafe { core::ptr::read_volatile(&raw const th.process) };
            if owner as *const _ != process {
                continue;
            }
            let packed = th.waiting.load(Ordering::Acquire);
            let until = unsafe { core::ptr::read_volatile(&raw const th.waiting_until) };
            out.push(Glimpse {
                handle: Handle::new(cpu, slot, th.generation.load(Ordering::Acquire)),
                name: th.name,
                on_core: current == slot,
                waiting: Wait::unpack(packed, until),
                asleep: th.asleep.load(Ordering::Acquire),
                last_wait: Wait::unpack(th.last_wait.load(Ordering::Relaxed),
                                        th.last_until.load(Ordering::Relaxed)),
                last_armed: th.last_armed.load(Ordering::Relaxed),
                ran_cycles: th.ran_cycles.load(Ordering::Relaxed),
                suspended: th.suspended.get(),
                landing_top: th.kernel_stack,
            });
        }
    }
    out
}

/// Cancels whatever every thread of `process` is waiting for, so each
/// gets its core back and asks its own question again.
///
/// For ending a process. A thread asleep until a deadline a minute away,
/// or on a word nobody will ever change, would otherwise go on sleeping
/// after it has been told to stop - and the telling happens on its way
/// back to ring 3, which it has to be running to reach. Clearing the
/// same two atomics a waker clears is all a wake is, so this is safe
/// from any core for the same reasons `wake` is.
pub fn rouse(process: *const crate::process::Process) {
    use core::sync::atomic::Ordering;
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        for slot in 0..used {
            let Some(th) = t.list[slot].as_ref() else { continue };
            let owner = unsafe { core::ptr::read_volatile(&raw const th.process) };
            if owner as *const _ == process {
                th.waiting.store(0, Ordering::Release);
                th.asleep.store(false, Ordering::Release);
                crate::idle::kick(cpu);
            }
        }
    }
}

/// Nudges every core other than this one that holds a thread of
/// `process`, once each, so that a thread of it running the program
/// there comes into the kernel and finds out whatever the process now
/// wants of it. No allocation and no lock: `Process::end` calls this,
/// and it can be reached from a fault.
pub fn nudge_cores_of(process: *const crate::process::Process) {
    use core::sync::atomic::Ordering;
    let here = which_core();
    for cpu in 0..crate::percpu::MAX_CPUS {
        if cpu == here {
            continue;
        }
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        let holds = (0..used).any(|slot| {
            t.list[slot].as_ref().is_some_and(|th| {
                !th.done.load(Ordering::Acquire)
                    && unsafe { core::ptr::read_volatile(&raw const th.process) } as *const _ == process
            })
        });
        if holds {
            if let Some(block) = crate::percpu::get(cpu) {
                crate::apic::ipi_fixed(block.apic_id, crate::interrupts::NUDGE_VECTOR);
            }
        }
    }
}

/// Weights every live thread whose name contains `word`, any case.
/// An empty word matches everything, which is how `focus` with no
/// name makes the system even-handed again. Returns how many threads
/// it touched. Clamped to a range where the arithmetic above cannot
/// misbehave and a typo cannot park the machine.
pub fn set_weight(word: &str, weight: u32) -> usize {
    use core::sync::atomic::Ordering;
    let want = word.to_ascii_lowercase();
    let w = weight.clamp(1, 64);
    let mut touched = 0;
    for cpu in 0..crate::percpu::MAX_CPUS {
        let at = unsafe { (*(&raw const THREADS))[cpu] };
        if at.is_null() {
            continue;
        }
        let t = unsafe { &*at };
        let used = t.used.load(Ordering::Acquire).min(PER_CORE);
        for slot in 0..used {
            if let Some(th) = t.list[slot].as_ref() {
                if th.done.load(Ordering::Acquire) {
                    continue;
                }
                if th.name.to_ascii_lowercase().contains(&want) {
                    th.weight.store(w, Ordering::Relaxed);
                    touched += 1;
                }
            }
        }
    }
    touched
}

pub fn finish() -> ! {
    unsafe {
        let t = threads();
        if let Some(th) = t.list[t.current].as_mut() {
            th.done.store(true, core::sync::atomic::Ordering::Release);
        }
    }
    // Whoever was waiting for this one. Without it a joiner sleeps until
    // the scheduler's no-runnable-threads escape wakes it, which works
    // and takes a whole timeslice to notice.
    // Named by core as well as slot: whoever is waiting may be on a
    // different core, and a bare slot there names somebody else's
    // thread.
    wake(Wait::Thread(current_handle()));
    // Interrupts on for the halt. A thread reaches here from wherever it
    // ended - a program's last system call, a fault, the end of a
    // process - and most of those run with interrupts off. If nothing
    // else on this core can run, `yield_now` comes straight back, and a
    // `hlt` with interrupts off waits for an interrupt that cannot be
    // delivered: the core is gone, and every thread later given to it
    // with it. With them on, the next timer tick wakes it and the
    // scheduler gets another look.
    loop {
        yield_now();
        x86_64::instructions::interrupts::enable_and_hlt();
    }
}

pub fn switches() -> u64 {
    unsafe { threads().switches }
}

pub fn count() -> usize {
    unsafe { threads().used.load(core::sync::atomic::Ordering::Relaxed) }
}

/// Which slot the running thread occupies. For the trace, which wants a
/// number rather than a name.
pub fn current_slot() -> usize {
    unsafe { threads().current }
}

/// This thread, named so that another core can find it.
pub fn current_handle() -> Handle {
    unsafe {
        let t = threads();
        let generation = t.list[t.current]
            .as_ref()
            .map_or(0, |th| th.generation.load(core::sync::atomic::Ordering::Relaxed));
        Handle::new(which_core(), t.current, generation)
    }
}

/// Where to write this thread's ring 3 return point, as an address.
pub fn return_slot() -> u64 {
    unsafe {
        let t = threads();
        let i = t.current;
        match t.list[i].as_ref() {
            Some(th) => &th.return_rsp as *const u64 as u64,
            None => 0,
        }
    }
}

/// What it holds, or zero if this thread never entered ring 3.
pub fn return_point() -> u64 {
    unsafe {
        let t = threads();
        t.list[t.current].as_ref().map(|th| th.return_rsp).unwrap_or(0)
    }
}
