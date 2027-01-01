//! Ring 3: a program the kernel cannot be hurt by.
//!
//! Everything up to here has run at the highest privilege the processor
//! offers, which means every bug has been free to scribble on anything.
//! What makes a program *unprivileged* is not that we ask it nicely. It
//! is that the hardware refuses on our behalf: a page it may read, a
//! page it may not, one instruction it is allowed to use to ask for
//! anything else, and a fault if it tries any other way.
//!
//! The window is fixed and small. A real process gets its own address
//! space; this gets a hole in the kernel's, marked user-accessible,
//! which is enough to prove the boundary works and is honestly less
//! than isolation.

use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, Mapper, Page, PageTableFlags, Size4KiB,
};
use x86_64::VirtAddr;

use crate::memory::FrameAlloc;
use crate::process::AddressSpace;

/// Where ring 3 lives: the bottom of the top-level slot that belongs
/// to the process and to nothing else.
///
/// These were low addresses in the kernel's own tables once, which
/// worked for exactly one program at exactly one place. A slot of its
/// own is what makes a second one possible.
pub const CODE: u64 = crate::process::USER_BASE;
pub const DATA: u64 = CODE + 0x1000;
pub const STACK: u64 = CODE + 0x2000;
pub const STACK_TOP: u64 = STACK + 0x1000;

/// Selector values with the requested privilege level already in them.
pub const USER_CS: u64 = 0x23;
pub const USER_SS: u64 = 0x1b;

/// Whether an address range is inside the window ring 3 was given.
///
/// Every pointer that arrives from a system call goes through here
/// before anything dereferences it. A user program that passes a kernel
/// address is not making a mistake to be forgiven; it is asking the
/// kernel to read its own memory on its behalf, which is the oldest
/// hole there is.
pub fn is_user_range(start: u64, end: u64) -> bool {
    start >= crate::process::USER_BASE
        && end <= crate::process::USER_BASE + crate::process::SLOT_SIZE
        && start < end
}

/// Whether the kernel can safely read a range ring 3 handed it.
///
/// Being inside user space is not enough. An address in the slot that
/// nothing is mapped at faults when the kernel dereferences it - and
/// that fault is a ring 0 fault, which halts the machine. So a program
/// could stop the kernel by passing a pointer to a page it never had,
/// which is precisely the thing phase 4 claims cannot happen.
///
/// Every page in the range is walked before anything reads it.
pub fn readable(start: u64, len: u64) -> bool {
    let Some(end) = start.checked_add(len) else {
        return false;
    };
    if !is_user_range(start, end) {
        return false;
    }
    // Asked of `vm`, which also gives a committed page its frame if the
    // program has not touched it yet - a buffer fresh from VirtualAlloc
    // is committed and has no frame until somebody writes to it, and the
    // kernel writing to it on the program's behalf counts.
    crate::vm::probe(start, end, false)
}

/// Whether the kernel can safely *write* a range ring 3 handed it.
///
/// Stricter than `readable`, and it has to be. CR0.WP is set, so a
/// write from ring 0 to a page marked read-only faults exactly as a
/// ring 3 write would - and that fault happens at ring 0, which halts.
/// A program could otherwise stop the machine by asking the kernel to
/// read a file into its own instructions.
///
/// The flags are checked and not just the mapping: present, writable,
/// and user-accessible. The last matters even though the range is
/// already known to be inside user space, because a kernel bug that
/// mapped something of its own there would otherwise be a hole with
/// no symptom.
pub fn writable(start: u64, len: u64) -> bool {
    let Some(end) = start.checked_add(len) else {
        return false;
    };
    if !is_user_range(start, end) {
        return false;
    }
    crate::vm::probe(start, end, true)
}

/// The program. Position-independent on purpose: it is copied to an
/// address it was not linked for, so it may not refer to anything by a
/// name the linker would have had to fill in.
///
/// It is handed the address of its message in rdi, because working out
/// where its own data landed would mean exactly the relocation this
/// avoids.
#[unsafe(naked)]
unsafe extern "C" fn program() {
    core::arch::naked_asm!(
        // write(message, len)
        "mov rsi, {len}",
        "mov rax, {write}",
        "syscall",
        // uptime() - a call that returns something, to prove the answer
        // comes back across as well as the request going out
        "mov rax, {uptime}",
        "syscall",
        // exit(7)
        "mov rdi, 7",
        "mov rax, {exit}",
        "syscall",
        // Unreachable. If exit ever returns, fault rather than wander.
        "ud2",
        len = const MESSAGE.len() as u64,
        write = const crate::syscall::SYS_WRITE,
        uptime = const crate::syscall::SYS_UPTIME,
        exit = const crate::syscall::SYS_EXIT,
    )
}

/// A program that reaches for something that is not its.
///
/// Handed a kernel address in rdi and told to read it. The page is
/// mapped and perfectly readable - from ring 0. From here the
/// processor should refuse, and if it does this program never reaches
/// its next instruction.
///
/// If it does reach it, it says so, and the check fails. A boundary
/// that is only believed in is not a boundary.
#[unsafe(naked)]
unsafe extern "C" fn trespasser() {
    core::arch::naked_asm!(
        "mov rax, [rdi]",
        // Still here: the read was allowed, which it must not be.
        "mov rdi, 99",
        "mov rax, {exit}",
        "syscall",
        "ud2",
        exit = const crate::syscall::SYS_EXIT,
    )
}

/// Which program to load.
#[derive(Clone, Copy, PartialEq)]
pub enum Program {
    /// Says hello, asks the time, exits with 7.
    Hello,
    /// Tries to read the kernel.
    Trespasser,
}

/// Whether ring 3 has the core, which is the same question as whether
/// there is a process. It used to be a flag kept beside the state it
/// described; now the state has an owner and the flag is that owner
/// existing.

/// Called when a program exits of its own accord.
pub fn stopped() {
    // Nothing to do. The process stays current until whoever started
    // it takes it back, which is the only code that knows when the
    // memory behind it is safe to free.
}

/// Whether a ring 3 fault should print everything it knows.
///
/// Off for the programs this kernel ships, which fault on purpose and
/// would bury the boot in registers. On while running somebody else's
/// binary, where the one line is never the answer.
static VERBOSE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

pub fn verbose_faults() -> bool {
    VERBOSE.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn explain_faults(on: bool) {
    VERBOSE.store(on, core::sync::atomic::Ordering::Relaxed);
}

pub fn running() -> bool {
    crate::process::running()
}

/// The top-level table the last program ran under, so the kernel can
/// say whether it was actually a different one.
///
/// Per core, like everything else that describes what a core was just
/// doing. With programs on more than one core, a single one of these
/// would have the check for "a process has its own tables" reading
/// whichever core wrote last - still a program's table, so still
/// passing, while checking a different program than the one it meant.
/// A check that passes for the wrong reason is worse than one that
/// fails.
static LAST_CR3: [core::sync::atomic::AtomicU64; crate::percpu::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::percpu::MAX_CPUS];

fn last_cr3_here() -> &'static core::sync::atomic::AtomicU64 {
    let cpu = crate::percpu::core_index();
    &LAST_CR3[if cpu < crate::percpu::MAX_CPUS { cpu } else { 0 }]
}

pub fn last_cr3() -> u64 {
    last_cr3_here().load(core::sync::atomic::Ordering::Acquire)
}

/// What `run` reports when the processor stopped the program.
pub const FAULTED: u64 = u64::MAX - 1;

/// What a program reports when it was stopped from outside - by the
/// autorun giving up on it, or by `kill` - rather than ending itself.
pub const KILLED: u64 = u64::MAX - 2;

/// How long the end of a process waits for its threads to leave. Each
/// one leaves at its next way back to ring 3, which for a thread in the
/// program is the next timer tick and for one in a system call is that
/// call's end; every wait a program can make from the kernel gives up
/// early for a process that is ending. Two seconds is a great deal of
/// either.
const LEAVING_MS: u64 = 2000;

/// Ends a user program that faulted, and returns to the kernel.
///
/// This is what "cannot crash the kernel" actually means. Up to here a
/// fault halted the machine, which is the correct response to a kernel
/// bug and the wrong one to a user program doing what user programs
/// do. The program is over; the kernel is not.
///
/// # Safety
/// Only from a fault handler, and only when `running` is true.
pub unsafe fn kill(what: &str) -> ! {
    unsafe { kill_with(what, FAULTED) }
}

/// The same, ending the process with a status of the caller's choosing.
///
/// # Safety
/// As `kill`.
pub unsafe fn kill_with(what: &str, status: u64) -> ! {
    crate::serial_println!("  ring 3 stopped: {}", what);
    if let Some(p) = crate::process::current() {
        p.end(status);
    }
    unsafe { crate::syscall::leave_user() }
}

// ---- imports nothing provides ------------------------------------------

/// What a process ends with when it calls an import nothing provides.
///
/// STATUS_ENTRYPOINT_NOT_FOUND, which is the status Windows itself
/// reports when a program names a procedure its DLL does not export (the
/// "The procedure entry point ... could not be located" dialog; NTSTATUS
/// values, [MS-ERREF] 2.3.1). Windows refuses at load; this loads and
/// stops at the first call, because programs routinely import functions
/// they never call - but the status says the same thing.
pub const UNRESOLVED_IMPORT: u64 = 0xC000_0139;

/// Where unresolved imports point.
///
/// Every import the loader cannot bind gets an address of its own in
/// this range, a page apart, and nothing is ever mapped here. A
/// call through one faults fetching its first instruction, with the
/// faulting address saying which import it was and the word at the
/// stack pointer saying who called - which is everything the report
/// needs, at the cost of no memory at all. Before this an unresolved
/// slot kept the file's own bytes, an RVA of a name, and calling it
/// jumped somewhere small and said nothing about what had been wanted.
///
/// A page apart rather than closer, because an imported *variable* is
/// read through its slot too, often at an offset - a field of an
/// imported structure - and an offset inside the page still names the
/// right import.
///
/// Near the top of the process's slot, well away from every region the
/// loader or `VirtualAlloc` hands out, so that growing any of them does
/// not walk into it unnoticed: the slot is 512 GiB and this is the
/// quarter-gigabyte at the start of its last gigabyte.
pub const PE_TRAPS: u64 = crate::process::USER_BASE + 0x7F_0000_0000;
pub const PE_TRAP_STRIDE: u64 = 0x1000;
pub const PE_TRAP_COUNT: u64 = 65536;

/// The last import a program was stopped for calling, as
/// `library!function` - kept so a check can say which one it was.
pub static LAST_TRAP: crate::lock::Mutex<alloc::string::String> =
    crate::lock::Mutex::new(alloc::string::String::new());
/// And where it was called from, as `image + offset`.
pub static LAST_TRAP_FROM: crate::lock::Mutex<alloc::string::String> =
    crate::lock::Mutex::new(alloc::string::String::new());

/// An address for an import nothing provides, in the current process.
/// The same import named twice - by two libraries, say - shares one.
pub fn trap_for(library: &str, label: &str) -> Option<u64> {
    let process = crate::process::current()?;
    let mut held = process.unresolved.lock();
    let wanted = alloc::format!("{}!{}", library, label);
    let index = match held.iter().position(|n| n.eq_ignore_ascii_case(&wanted)) {
        Some(i) => i,
        None => {
            if held.len() as u64 >= PE_TRAP_COUNT {
                return None;
            }
            held.push(wanted);
            held.len() - 1
        }
    };
    Some(PE_TRAPS + index as u64 * PE_TRAP_STRIDE)
}

/// Which import an address in the trap range stands for, if it is one.
pub fn trapped(at: u64) -> Option<alloc::string::String> {
    if at < PE_TRAPS || at >= PE_TRAPS + PE_TRAP_COUNT * PE_TRAP_STRIDE {
        return None;
    }
    let index = ((at - PE_TRAPS) / PE_TRAP_STRIDE) as usize;
    let process = crate::process::current()?;
    let held = process.unresolved.lock();
    held.get(index).cloned()
}

fn is_trap(at: u64) -> bool {
    at >= PE_TRAPS && at < PE_TRAPS + PE_TRAP_COUNT * PE_TRAP_STRIDE
}

/// How much of `program` to copy. It is a naked function, so this is
/// just its instructions; sixty-four bytes is comfortably more than
/// they occupy and copying spare bytes costs nothing.
const PROGRAM_BYTES: usize = 64;

const MESSAGE: &[u8] = b"  hello from ring 3\n";

/// Hands the core to ring 3 and takes it back when the program exits.
///
/// Returns what the program passed to `exit`.
/// Which instruction to leave ring 0 with.
#[derive(Clone, Copy, PartialEq)]
pub enum Door {
    Iret,
    Sysret,
}

pub fn run(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    door: Door,
    which: Program,
) -> Option<u64> {
    let mut process = alloc::boxed::Box::new(crate::process::Process::new(
        crate::process::next_id(),
        AddressSpace::new(phys_offset, frames)?,
        0,
    ));

    // Writable first, because the kernel has to put the program there.
    let rw = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;

    {
        let mut m = unsafe { process.space.mapper() };
        for addr in [CODE, DATA, STACK] {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(addr));
            let frame = frames.allocate_frame()?;
            unsafe {
                m.map_to_with_table_flags(
                    page,
                    frame,
                    rw,
                    AddressSpace::parent_flags(),
                    frames,
                )
                .ok()?
                // Nothing to invalidate: this space has never been
                // loaded, so nothing of it is in the TLB.
                .ignore()
            };
        }
    }

    let (code_from, arg) = match which {
        Program::Hello => (program as *const u8, DATA),
        // Somewhere certainly mapped and certainly not ours to read:
        // the kernel's own instructions.
        Program::Trespasser => (trespasser as *const u8, program as usize as u64),
    };

    // From here the process's tables are the ones loaded. The kernel is
    // in them too - every slot but one was copied - so the code doing
    // the copying carries on working.
    // Before the page tables change, not after.
    //
    // The thread has to know which process it is running before it
    // starts running in that process's address space. Attaching
    // afterwards leaves a window where a timer interrupt switches
    // away, the scheduler puts the kernel's tables back because this
    // thread claims no process, and the loader comes back to carry on
    // writing into an address space it no longer has. That window was
    // nanoseconds wide and it was hit on the first boot that armed the
    // timer.
    let process = alloc::boxed::Box::into_raw(process);
    unsafe {
        crate::process::become_current(process);
        crate::thread::attach_process(process);
        // An interrupt from ring 3 lands on this thread's own stack
        // rather than on whichever one the boot set up, which is the
        // same stack for every thread.
        crate::gdt::set_privilege_stack(crate::thread::landing_stack_top());
        crate::percpu::set_syscall_stack(crate::thread::landing_stack_top());
    }

    let kernel_space = unsafe { (*process).space.activate() };
    last_cr3_here().store(
        x86_64::registers::control::Cr3::read().0.start_address().as_u64(),
        core::sync::atomic::Ordering::Release,
    );

    unsafe {
        core::ptr::copy_nonoverlapping(code_from, CODE as *mut u8, PROGRAM_BYTES);
        core::ptr::copy_nonoverlapping(
            MESSAGE.as_ptr(),
            DATA as *mut u8,
            MESSAGE.len(),
        );
    }

    // Now take the write permission off the code. A program that can
    // rewrite its own instructions is a program whose instructions are
    // whatever anyone who can reach its input decides.
    {
        let mut m = unsafe { (*process).space.mapper() };
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(CODE));
        unsafe {
            m.update_flags(
                page,
                PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE,
            )
            .ok()?
            .flush()
        };
    }

    // A process, for as long as the program runs. Leaked deliberately
    // while it is current: the system call path reaches it by raw
    // pointer from ring 3 and must not find it moved.
    // Out of the box only for the length of the descent: the system
    // call path reaches it by raw pointer and it must not move while
    // ring 3 can ask for it.
    unsafe {
        match door {
            Door::Iret => enter(CODE, STACK_TOP, arg, crate::syscall::return_slot()),
            Door::Sysret => enter_via_sysret(CODE, STACK_TOP, arg, crate::syscall::return_slot()),
        }
    };
    unsafe { crate::process::become_current(core::ptr::null_mut()) };
    crate::thread::detach_process();
    let process = unsafe { alloc::boxed::Box::from_raw(process) };
    let finished = process.exited.load(core::sync::atomic::Ordering::Acquire);

    // Back in the kernel's own tables before anything else happens,
    // and then the process's pages go back to the pool. Its frames,
    // its tables, and nothing shared.
    unsafe {
        AddressSpace::restore(kernel_space);
        // Its frames and its tables, and nothing shared. Taken out of
        // the process rather than beside it, so a process that is not
        // released is a process that is not dropped.
        let crate::process::Process { space, .. } = *process;
        space.release(frames);
    }

    match finished {
        u64::MAX => None,
        status => Some(status),
    }
}

/// The other way down.
///
/// `sysret` exists to return from a system call, but nothing requires
/// that a call actually happened - it loads CS and SS from STAR, rip
/// from rcx and flags from r11, and drops to ring 3. Which makes it a
/// second, independent route to the same place, built on different
/// machinery: STAR rather than the stack frame, and the processor's own
/// idea of the user selectors rather than ours.
///
/// Both exist because when one of them is refused, the other says
/// whether the problem is the descriptors or the descent.
#[unsafe(naked)]
unsafe extern "C" fn enter_via_sysret(rip: u64, rsp: u64, arg: u64, ret_slot: u64) {
    core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "lea rax, [rip + 2f]",
        "push rax",
        "mov [rcx], rsp",

        "mov r8, rsi",           // user rsp, out of the way
        "mov rcx, rdi",          // sysret takes the target rip here
        "mov rdi, rdx",          // the program's argument
        "mov r11, 0x202",        // and the flags here
        "mov rsp, r8",           // onto the user stack

        "xor rax, rax", "xor rbx, rbx", "xor rdx, rdx",
        "xor rsi, rsi", "xor rbp, rbp",
        "xor r8, r8", "xor r9, r9", "xor r10, r10",
        "xor r12, r12", "xor r13, r13", "xor r14, r14", "xor r15, r15",
        "sysretq",

        "2:",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Where a loaded program's stack goes: a megabyte above its image,
/// which no program this kernel will load is anywhere near filling.
pub const LOADED_STACK: u64 = crate::process::USER_BASE + 0x0010_0000;
pub const LOADED_STACK_TOP: u64 = LOADED_STACK + 0x1000;

/// Memory a program can ask for, and how much of it there is.
///
/// Mapped when the program is loaded rather than when it asks. The
/// alternative is allocating frames inside the system call, which
/// needs the frame allocator reachable from there, which means it
/// stops being something passed down the boot and becomes global
/// state. That is a real change and worth making deliberately rather
/// than as a side effect of wanting `alloc` to work.
///
/// So: a region, mapped up front, handed out by a pointer that only
/// moves one way. `free` is not implemented, and a program that
/// exhausts this gets zero rather than more. Honest about what it is.
pub const HEAP: u64 = crate::process::USER_BASE + 0x0050_0000;
pub const HEAP_SIZE: u64 = 2 * 1024 * 1024;

/// How much of it has been handed out, reset for each program.
// The cursor lives on the process. It was a static, and a static
// cursor over a per-process region is a program handed memory the
// previous one was using - which is why both loaders had to remember
// to reset it, and why one of them forgetting would have been silent.

/// `alloc(bytes)` - an address, or zero.
///
/// Rounded to sixteen, which is what the ABI wants for anything that
/// might hold a type with an alignment, and cheap enough not to think
/// about.
/// Where the program's heap currently ends.
///
/// `brk` asks for this and, given it unchanged, concludes that the call
/// is not available and falls back to `mmap` - which is the behaviour
/// wanted here, because the heap this kernel hands out is a bump
/// allocator with no way to give the end back.
pub fn heap_break() -> u64 {
    match crate::process::current() {
        Some(p) => PE_GROW + p.heap_used.load(core::sync::atomic::Ordering::Relaxed),
        None => 0,
    }
}

/// Hands a program more address space, mapping it as it goes.
///
/// This is `sbrk`, not `malloc`: it returns a run of pages and keeps no
/// record of what is inside them. Deciding which parts are in use is the
/// program's job, done in the program's own memory by the allocator in
/// the shim - which is how every system arranges it, and which means
/// each program pays for its own bookkeeping instead of the kernel
/// sizing a table for the worst program anybody might run.
///
/// What this replaces moved a cursor through two megabytes that were
/// mapped when the process was laid out, and nothing was ever returned.
/// Programs worked because they allocate a little and exit; anything
/// that loops got a null on a machine with four gigabytes free.
pub fn alloc(bytes: u64) -> u64 {
    if bytes == 0 || bytes > PE_GROW_MAX {
        return 0;
    }
    let Some(process) = crate::process::current() else {
        return 0;
    };

    let want = bytes.next_multiple_of(0x1000);
    // Claimed before anything is mapped, so two threads asking at once
    // get different runs rather than the same one.
    let mut used = process.heap_used.load(core::sync::atomic::Ordering::Relaxed);
    let at = loop {
        let Some(end) = used.checked_add(want) else { return 0 };
        if end > PE_GROW_MAX {
            return 0;
        }
        match process.heap_used.compare_exchange(
            used,
            end,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => break PE_GROW + used,
            Err(now) => used = now,
        }
    };

    // Mapped into the process that asked, through its own tables. The
    // frames come one at a time from the global handle, which holds its
    // lock for one frame rather than for the length of this loop - a
    // loop that can be preempted, by a thread that also wants frames.
    let rw = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;
    let process = crate::process::current_ptr();
    let mut frames = crate::memory::GlobalFrames;
    unsafe {
        let mut m = (*process).space.mapper();
        let mut page_at = at;
        while page_at < at + want {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(page_at));
            let Some(frame) = <crate::memory::GlobalFrames as FrameAllocator<Size4KiB>>::allocate_frame(&mut frames) else {
                return 0;
            };
            if m.map_to_with_table_flags(
                page, frame, rw, AddressSpace::parent_flags(), &mut frames,
            )
            .map(|f| f.flush())
            .is_err()
            {
                return 0;
            }
            page_at += 0x1000;
        }
        // Zeroed, because a program must never be handed a page holding
        // what some other process last put in it.
        core::ptr::write_bytes(at as *mut u8, 0, want as usize);
    }
    at
}

/// Loads a program from an image and runs it.
///
/// The difference from `run` is the whole of this phase's last item:
/// the program is not in the kernel. It was compiled on its own,
/// linked for the address it is mapped at, and read off a disk.
pub fn run_image(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    door: Door,
    image: &crate::exec::Image,
    bytes: &[u8],
) -> Option<u64> {
    let mut process = alloc::boxed::Box::new(crate::process::Process::new(
        crate::process::next_id(),
        AddressSpace::new(phys_offset, frames)?,
        0,
    ));

    let rw = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;

    // Everything writable to begin with, because the kernel has to put
    // the program there. The permissions the image asked for go on
    // afterwards, once there is nothing left to write.
    {
        let mut m = unsafe { process.space.mapper() };
        for seg in image.segments.iter() {
            let mut at = seg.vaddr & !0xFFF;
            let end = seg.vaddr + seg.mem_size;
            while at < end {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                let frame = frames.allocate_frame()?;
                unsafe {
                    m.map_to_with_table_flags(
                        page, frame, rw, AddressSpace::parent_flags(), frames,
                    )
                    .ok()?
                    .ignore()
                };
                at += 0x1000;
            }
        }
        for at in core::iter::once(LOADED_STACK)
            .chain((0..HEAP_SIZE).step_by(0x1000).map(|o| HEAP + o))
        {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
            let frame = frames.allocate_frame()?;
            unsafe {
                m.map_to_with_table_flags(
                    page, frame, rw, AddressSpace::parent_flags(), frames,
                )
                .ok()?
                .ignore()
            };
        }
    }

    // Before the page tables change, not after.
    //
    // The thread has to know which process it is running before it
    // starts running in that process's address space. Attaching
    // afterwards leaves a window where a timer interrupt switches
    // away, the scheduler puts the kernel's tables back because this
    // thread claims no process, and the loader comes back to carry on
    // writing into an address space it no longer has. That window was
    // nanoseconds wide and it was hit on the first boot that armed the
    // timer.
    let process = alloc::boxed::Box::into_raw(process);
    unsafe {
        crate::process::become_current(process);
        crate::thread::attach_process(process);
        // An interrupt from ring 3 lands on this thread's own stack
        // rather than on whichever one the boot set up, which is the
        // same stack for every thread.
        crate::gdt::set_privilege_stack(crate::thread::landing_stack_top());
        crate::percpu::set_syscall_stack(crate::thread::landing_stack_top());
    }

    let kernel_space = unsafe { (*process).space.activate() };
    last_cr3_here().store(
        x86_64::registers::control::Cr3::read().0.start_address().as_u64(),
        core::sync::atomic::Ordering::Release,
    );

    for seg in image.segments.iter() {
        let from = seg.file_offset as usize;
        let n = seg.file_size as usize;
        unsafe {
            core::ptr::write_bytes(seg.vaddr as *mut u8, 0, seg.mem_size as usize);
            core::ptr::copy_nonoverlapping(
                bytes[from..from + n].as_ptr(),
                seg.vaddr as *mut u8,
                n,
            );
        }
    }

    // And now what the image actually asked for. A segment is never
    // given both WRITE and EXECUTE - `exec::parse` refuses an image
    // that asks - so this can only ever narrow what was granted above.
    {
        let mut m = unsafe { (*process).space.mapper() };
        for seg in image.segments.iter() {
            let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
            if seg.writable() {
                flags |= PageTableFlags::WRITABLE;
            }
            if !seg.executable() {
                flags |= PageTableFlags::NO_EXECUTE;
            }
            let mut at = seg.vaddr & !0xFFF;
            let end = seg.vaddr + seg.mem_size;
            while at < end {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                unsafe { m.update_flags(page, flags).ok()?.flush() };
                at += 0x1000;
            }
        }
        // The stack and the heap are data. Nothing is ever executed
        // from either, and a program that wants to run what it just
        // wrote is a program doing the thing this kernel refuses to
        // let an image ask for either.
        let data = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE;
        for at in core::iter::once(LOADED_STACK)
            .chain((0..HEAP_SIZE).step_by(0x1000).map(|o| HEAP + o))
        {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
            unsafe { m.update_flags(page, data).ok()?.flush() };
        }
    }

    // A process, for as long as the program runs. Leaked deliberately
    // while it is current: the system call path reaches it by raw
    // pointer from ring 3 and must not find it moved.
    // Out of the box only for the length of the descent: the system
    // call path reaches it by raw pointer and it must not move while
    // ring 3 can ask for it.
    unsafe {
        match door {
            Door::Iret => enter(image.entry, LOADED_STACK_TOP, 0, crate::syscall::return_slot()),
            Door::Sysret => enter_via_sysret(image.entry, LOADED_STACK_TOP, 0, crate::syscall::return_slot()),
        }
    };
    unsafe { crate::process::become_current(core::ptr::null_mut()) };
    crate::thread::detach_process();
    let process = unsafe { alloc::boxed::Box::from_raw(process) };
    let finished = process.exited.load(core::sync::atomic::Ordering::Acquire);

    unsafe {
        AddressSpace::restore(kernel_space);
        // Its frames and its tables, and nothing shared. Taken out of
        // the process rather than beside it, so a process that is not
        // released is a process that is not dropped.
        let crate::process::Process { space, .. } = *process;
        space.release(frames);
    }

    match finished {
        u64::MAX => None,
        status => Some(status),
    }
}

// ---- windows ---------------------------------------------------------

/// How much room a Linux program gets at the bottom of its process.
///
/// Windows programs were here too, in four megabytes, until one came that
/// is two hundred and twenty-six in a single file: a browser. They go
/// where their libraries do now, first in that gigabyte and only as much
/// of it as the image is (`PE_PROGRAM`).
///
/// The addresses are one table
/// on purpose: they have to be mutually non-overlapping and the only way
/// to see that is to read them together.
///
///   0x00000000  a Linux program    4 MiB
///   0x00400000  kernel32 shim      1 MiB
///   0x00500000  heap               2 MiB
///   0x00700000  stack              256 KiB  (a Linux program's; see below)
///   0x00800000  process blocks     32 KiB   (PEB, parameters, command line)
///   0x01000000  growable heap      64 MiB
///   0x06000000  window buffers     64 MiB
///   0x0A000000  VirtualAlloc       to 2 GiB  (vm.rs)
///   0x80000000  the program, then its libraries   1 GiB
///  0x100000000  thread slots       64 x 32 MiB
///  0x180000000  VirtualAlloc       to 488 GiB (vm.rs)
/// 0x7A00000000  card memory        16 GiB   (gpu::MEMORY_AT)
/// 0x7E00000000  nothing            4 GiB
/// 0x7F00000000  import traps       to the end of the slot
///
/// Card memory was a gigabyte at 0x40000000 until a game needed more
/// than that and the libraries above it left no room to grow; it moved
/// to the top, where sixteen gigabytes cost nothing, and the gigabyte
/// it left went back to `VirtualAlloc`.
///
/// The last two moved out of the bottom sixteen megabytes, where they
/// had four megabytes of libraries and sixteen 64 KiB stacks between
/// them. DXVK's d3d11.dll alone is seven and a half megabytes and asks
/// for megabyte stacks on threads it starts by the dozen; there was no
/// rearranging of the old space that fitted that, and the slot a
/// process has is half a terabyte.
pub const PE_WINDOW: u64 = 0x0040_0000;
/// Where a Linux program's window is.
pub const PE_BASE: u64 = crate::process::USER_BASE;
/// The kernel32 shim, just above it.
pub const PE_SHIM: u64 = PE_BASE + PE_WINDOW;

/// The thread and process blocks every Windows program assumes.
///
/// A Windows binary reaches its own state through GS: `gs:[0x30]` is
/// the thread block's own address, and everything else is found from
/// there. Not a convention the program can be talked out of - it is
/// compiled into the first instructions of the C runtime, which reads
/// `gs:[0x30]` and dereferences what it finds. With GS pointing at the
/// kernel's per-core block, that is a kernel pointer read as a thread
/// block, and the second instruction faults.
///
/// So ring 3 gets a GS of its own. This is what `swapgs` in the system
/// call stub has always been for: the kernel's block lives in
/// KERNEL_GS_BASE, which ring 3 has no instruction to reach, and is
/// swapped in on the way through the boundary.
/// Where loaded libraries go.
///
/// Far enough above everything else that running off the end of one
/// region lands in nothing mapped rather than quietly in the next, which
/// is the same reasoning as the rest of this layout. Only as much of it
/// is mapped as the libraries a program actually imports from need -
/// unlike the heap and the stack, whose sizes are fixed in advance,
/// this one is not known until the import table has been read.
///
/// Libraries loaded at run time come here too, after the ones placed at
/// startup, mapped as they arrive. They used to come out of the
/// program's growable heap, which meant a seven-megabyte library was
/// seven megabytes the program's `malloc` could no longer have.
pub const PE_DLLS: u64 = crate::process::USER_BASE + 0x8000_0000;
pub const PE_DLL_WINDOW: u64 = 0x4000_0000;
/// Where a Windows program is mapped: at the start of that region, its
/// libraries after it. Not where it was linked - these images want
/// 0x140000000, which is in the slot the kernel occupies, and the
/// image is relocated or RIP-relative enough not to mind.
pub const PE_PROGRAM: u64 = PE_DLLS;

/// Where the process-wide blocks are: what used to be the main thread's
/// thread block as well, before every thread had its own (see
/// `PE_THREADS`). The first page is now only a Linux program's
/// thread-local block, `TLS_BLOCK` below.
pub const PE_TEB: u64 = crate::process::USER_BASE + 0x0080_0000;
pub const PE_PEB: u64 = PE_TEB + 0x1000;
/// Room for the process block - and, for a Linux program, its thread-local
/// block in the first page.
pub const PE_BLOCKS: u64 = 0x8000;
/// RTL_USER_PROCESS_PARAMETERS, which the PEB points at from 0x20, and the
/// strings it names: the command line, the environment and the rest of
/// what a program is started with (`start.rs`). As much is mapped as they
/// take. A C runtime reads it on the way out as well - PuTTY's faulted
/// reading its Flags through a null pointer when it did not exist.
pub const PE_START: u64 = PE_TEB + 0x1_0000;
/// What there is room for, below the heap.
pub const PE_START_MOST: u64 = PE_GROW - PE_START;

/// The heap a program grows into, mapped a piece at a time.
///
/// Separate from `HEAP` above, which is two megabytes mapped when the
/// process is laid out and boxed in by the stack immediately after it -
/// there is nowhere for it to grow to. This one has room and nothing
/// mapped until it is asked for, which is what the frame allocator
/// becoming reachable from a system call bought.
///
/// Handed out strictly in order, so that what a program receives is one
/// contiguous run. That matters to whoever is keeping track on the other
/// side: an allocator that walks block headers from the start cannot
/// walk across a gap, and the shim's does.
// `VirtualAlloc` used to have a window here of its own, a quarter of a
// gigabyte at +0x2000_0000. It is now everything the layout below does
// not fix in place - about 503 GiB - and is kept by `vm.rs`.

/// Where a view of a shared region lands.
///
/// Above the growable heap's whole extent, so the two cannot meet: a
/// heap that grew into a mapped view would be handing a program memory
/// another process is writing.
pub const PE_VIEWS: u64 = crate::process::USER_BASE + 0x0600_0000;
// Sixty-four megabytes, because a window's back buffer comes out of
// here and a full-screen one at 1920x1080 is eight of them. Sixteen was
// enough for a shared region and not for two windows.
pub const PE_VIEW_SPAN: u64 = 64 * 1024 * 1024;

/// The program's own events, semaphores and mutexes, which kernel32 changes
/// and the kernel reads (signals.rs). Between the heap and the views, with
/// nothing mapped on either side.
pub const PE_SIGNALS: u64 = crate::process::USER_BASE + 0x0580_0000;

pub const PE_GROW: u64 = crate::process::USER_BASE + 0x0100_0000;
pub const PE_GROW_MAX: u64 = 64 * 1024 * 1024;

/// A stack a C runtime can start on - a Linux program's.
///
/// The first version gave a PE one page, which is what a program that
/// does nothing needs. A runtime that sets up locales, argv, an
/// environment, thread-local storage and a formatted print goes a long
/// way deeper than four kilobytes before it reaches main, and runs off
/// the bottom into whatever is below.
///
/// A Windows program's main thread no longer starts here. It has a
/// thread slot like every other thread (see `PE_THREADS`), with a stack
/// as large as its image asks for - which this quarter of a megabyte,
/// boxed in by the heap below it, could never grow to be.
pub const PE_STACK: u64 = crate::process::USER_BASE + 0x0070_0000;
pub const PE_STACK_SIZE: u64 = 256 * 1024;
pub const PE_STACK_TOP: u64 = PE_STACK + PE_STACK_SIZE;

/// Thread slots: everything one thread of a Windows program has that no
/// other thread may share.
///
/// That is three things, and they used to be in three places with three
/// limits. The thread block was one per process, so every thread read
/// the main thread's stack bounds and wrote the main thread's TLS slots;
/// implicit thread-local storage was one block, for the program only;
/// and stacks were sixteen 64 KiB pieces mapped up front. DXVK breaks all
/// three at once: its spinlocks and its `pthread_self` keep per-thread
/// state in TLS slots, its libraries carry TLS directories of their own,
/// and it compiles shaders on worker threads it asks a megabyte of stack
/// for.
///
/// So each thread gets a slot, at a fixed stride, laid out as
///
///   +0x000000  thread block            two pages (the block is 0x1838 bytes)
///   +0x002000  TLS expansion slots     1024 more TlsAlloc slots
///   +0x004000  ThreadLocalStoragePointer, one entry per module with TLS
///   +0x005000  fibre-local values      FlsAlloc's slots, behind 0x17C8
///   +0x006000  each module's TLS block, placed as modules arrive
///   +0x100000  unmapped                guard below the stack
///   ...        the stack, mapped down from the top, as large as asked
///   +top-64K   unmapped                gap before the next slot
///
/// and only what is used is mapped. Slot zero is the main thread. A slot
/// is given back when its thread ends and keeps its mappings for the next
/// thread to have it, which is what makes a program that starts and joins
/// threads in a loop cost nothing after the first round.
///
/// A thousand and twenty-four slots: a browser has hundreds of threads, and
/// at sixty-four, which was a bit mask in one word, it was refused one
/// (2026-12-30). Thirty-two megabytes each, because that is a stack no toolchain's
/// default comes near, with the rest of the slot unmapped and costing
/// address space only.
pub const PE_THREADS: u64 = crate::process::USER_BASE + 0x1_0000_0000;
pub const PE_THREAD_SLOT: u64 = 32 * 1024 * 1024;
pub const PE_MAX_THREADS: u64 = 1024;

/// Which thread slots of a process are taken. Each bit is claimed and given
/// back on its own, by whatever core the thread starts or ends on.
pub struct SlotSet([core::sync::atomic::AtomicU64; PE_MAX_THREADS as usize / 64]);

impl SlotSet {
    pub const fn new() -> Self {
        Self([const { core::sync::atomic::AtomicU64::new(0) }; PE_MAX_THREADS as usize / 64])
    }

    /// The first one's, before there is anybody else.
    pub fn begin(&self) {
        self.0[0].store(1, core::sync::atomic::Ordering::Release);
    }

    pub fn claim(&self) -> Option<u64> {
        use core::sync::atomic::Ordering;
        for (n, word) in self.0.iter().enumerate() {
            let mut held = word.load(Ordering::Relaxed);
            while held != u64::MAX {
                let free = (!held).trailing_zeros();
                match word.compare_exchange(held, held | 1 << free, Ordering::AcqRel, Ordering::Relaxed) {
                    Ok(_) => return Some(n as u64 * 64 + free as u64),
                    Err(now) => held = now,
                }
            }
        }
        None
    }

    pub fn give_back(&self, slot: u64) {
        self.0[slot as usize / 64].fetch_and(!(1 << (slot % 64)), core::sync::atomic::Ordering::Release);
    }

    pub fn taken(&self, slot: u64) -> bool {
        self.0[slot as usize / 64].load(core::sync::atomic::Ordering::Acquire) & 1 << (slot % 64) != 0
    }

    /// How many there are besides the first.
    pub fn others(&self) -> u32 {
        self.0.iter().map(|w| w.load(core::sync::atomic::Ordering::Acquire).count_ones()).sum::<u32>()
            - self.taken(0) as u32
    }

    /// What somebody waits on for there to be fewer.
    pub fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

/// Where each part is inside a slot.
pub const SLOT_TEB: u64 = 0;
pub const SLOT_TLS_EXPANSION: u64 = 0x2000;
pub const SLOT_TLS_ARRAY: u64 = 0x4000;
pub const SLOT_FLS: u64 = 0x5000;
pub const SLOT_TLS_BLOCKS: u64 = 0x6000;
/// Where thread-local blocks must end: a megabyte of them per thread,
/// which is orders of magnitude more than any module asks for - DXVK's
/// libraries ask for thirty-two bytes each.
pub const SLOT_TLS_END: u64 = 0x10_0000;
/// Where every stack in a slot starts, sixty-four kilobytes short of the
/// next slot so that running off the top lands in nothing.
pub const SLOT_STACK_TOP: u64 = PE_THREAD_SLOT - 0x1_0000;
/// How many modules can have implicit thread-local storage: as many
/// pointers as fit between the array and the blocks.
pub const MAX_TLS_MODULES: usize = ((SLOT_FLS - SLOT_TLS_ARRAY) / 8) as usize;

/// The smallest and largest stack a thread is given. The smallest is
/// Windows' own allocation granularity; the largest leaves sixty-four
/// kilobytes unmapped between the stack and the thread-local blocks, so
/// that overflowing it faults rather than writing over them.
pub const PE_STACK_LEAST: u64 = 64 * 1024;
pub const PE_STACK_MOST: u64 = SLOT_STACK_TOP - SLOT_TLS_END - 0x1_0000;
/// What a thread gets when neither its creator nor the image says - a
/// megabyte, which is what Windows' linker writes when nobody asks.
pub const PE_STACK_DEFAULT: u64 = 1024 * 1024;

/// Fields of the thread block, by offset, that this kernel fills in.
/// These are the x64 layout's and are what compiled code reads through
/// GS: the C runtime, the compiler's stack probes, and every
/// `__declspec(thread)` variable.
mod teb {
    pub const STACK_BASE: u64 = 0x08;
    pub const STACK_LIMIT: u64 = 0x10;
    pub const SELF: u64 = 0x30;
    pub const CLIENT_PROCESS: u64 = 0x40;
    pub const CLIENT_THREAD: u64 = 0x48;
    pub const TLS_POINTER: u64 = 0x58;
    pub const PEB: u64 = 0x60;
    pub const DEALLOCATION_STACK: u64 = 0x1478;
    pub const TLS_EXPANSION: u64 = 0x1780;
    pub const FLS_DATA: u64 = 0x17C8;
}

/// Loads a Windows executable and runs it.
///
/// Phase 6's milestone, which is also the point at which "it is an
/// operating system" stops being a claim about the code and becomes
/// something anybody can check: a binary this project did not compile,
/// built by a toolchain that has never heard of it, running.
/// Lays a Windows program out in an address space of its own and
/// stops there.
///
/// Everything that needs the frame allocator happens here, on whatever
/// thread is doing the arranging. Running it needs none of that, which
/// is what lets a different thread do it - and lets two programs be
/// laid out before either starts.
///
/// Returns the process, which the caller owns and must eventually
/// hand to `release`.
pub fn prepare_pe<B: crate::pe::Bytes + ?Sized>(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    image: &crate::pe::Image,
    bytes: &B,
) -> Option<u64> {
    // Read what it imports from before anything is mapped, because how
    // much of the library region to map depends on the answer and there
    // is no process yet to be careful about.
    let program_span = (image.size_in_memory as u64).next_multiple_of(crate::vad::GRANULE);
    let mut libraries = gather_libraries(&image.imports, PE_PROGRAM + program_span);
    // The program and the libraries it starts with: one run.
    let dll_span = library_span(&libraries).max(program_span);

    let mut process = alloc::boxed::Box::new(crate::process::Process::new(
        crate::process::next_id(),
        AddressSpace::new(phys_offset, frames)?,
        0,
    ));

    let rw = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;

    // Writable everywhere first. The loader has to put the image
    // there, fix addresses in it and fill in an import table, and all
    // three write to pages the program will not be allowed to.
    // However big the shim image is, rounded up. It is read off a
    // disk, so the kernel finds out rather than being told.
    // How much room the shim needs, which is not how big its file is.
    //
    // Everything the shim zero-initialises - the last error, the
    // fibre-local slots, where the image landed - is in .bss, and .bss
    // is not in the file. Sizing this by the file leaves the slots
    // partly unmapped and the rest holding whatever the frame held
    // before, which is a fault in one direction and the previous
    // process's memory in the other. The linker says where the image
    // really ends and the table carries it.
    let shim_pages = crate::win32::with(|s| {
        let file = s.bytes.len() as u64;
        let extent = s.find("__shim_end").map_or(file, |e| e - PE_SHIM);
        extent.max(file)
    })
    .unwrap_or(0)
    .next_multiple_of(0x1000)
    .max(0x1000);
    // Separate regions, not one run: the shim, the heap `alloc` hands out
    // of, the process's blocks, and the program with its libraries.
    // They are far enough apart that running off the end of one lands
    // in nothing mapped, which is a fault that says where rather than
    // quiet corruption of the next. The main thread's stack and thread
    // block are not here: they are thread slot zero, laid out below once
    // the modules whose thread-local storage goes in it are known.
    {
        let mut m = unsafe { process.space.mapper() };
        let regions = [
            (PE_SHIM, shim_pages),
            (HEAP, HEAP_SIZE),
            (PE_TEB, PE_BLOCKS),
            (PE_PROGRAM, program_span),
        ];
        for (start, len) in regions {
            let mut at = start;
            while at < start + len {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                let frame = frames.allocate_frame()?;
                unsafe {
                    m.map_to_with_table_flags(
                        page, frame, rw, AddressSpace::parent_flags(), frames,
                    )
                    .ok()?
                    .ignore()
                };
                at += 0x1000;
                if at % (1 << 20) == 0 {
                    crate::thread::give_way();
                }
            }
        }
    }

    // Before the page tables change, not after.
    //
    // The thread has to know which process it is running before it
    // starts running in that process's address space. Attaching
    // afterwards leaves a window where a timer interrupt switches
    // away, the scheduler puts the kernel's tables back because this
    // thread claims no process, and the loader comes back to carry on
    // writing into an address space it no longer has. That window was
    // nanoseconds wide and it was hit on the first boot that armed the
    // timer.
    // What a fault report needs to walk this program's stack. Recorded
    // here because this is where the image is understood; by the time
    // something faults the only things left are the process and its
    // pages, and the table is in those pages - so a walk needs no file
    // and no second copy, only knowing where to look.
    process.functions_rva = image.functions_rva;
    process.functions_size = image.functions_size;
    process.image_size = image.size_in_memory;
    // What a thread created with a stack size of zero gets, which on
    // Windows is whatever the program's own image says.
    process.stack_reserve = image.stack_reserve;
    // The program and its startup libraries have the first run of the
    // region;
    // anything loaded later goes after them.
    process.dll_used.store(dll_span, core::sync::atomic::Ordering::Relaxed);
    let process = alloc::boxed::Box::into_raw(process);
    unsafe {
        if !map_signals(process, frames) {
            crate::serial_println!("  no memory for the program's events");
            release(process as u64, frames);
            return None;
        }
    }
    // Borrowed, not taken. The thread laying a program out may already
    // be running one - which is exactly what happens when a program asks
    // for another program - and handing its attachment back at the end
    // is the difference between that caller carrying on and resuming in
    // ring 3 under the kernel's page tables with nothing of its own
    // mapped. Detaching unconditionally here is what made the first
    // `CreateProcess` fault in the *parent* after the child succeeded.
    let was_current = unsafe { crate::process::become_current(process) };
    let was_attached = unsafe { crate::thread::swap_process(process) };
    unsafe {
        // An interrupt from ring 3 lands on this thread's own stack
        // rather than on whichever one the boot set up, which is the
        // same stack for every thread.
        crate::gdt::set_privilege_stack(crate::thread::landing_stack_top());
        crate::percpu::set_syscall_stack(crate::thread::landing_stack_top());
    }

    let kernel_space = unsafe { (*process).space.activate() };
    last_cr3_here().store(
        x86_64::registers::control::Cr3::read().0.start_address().as_u64(),
        core::sync::atomic::Ordering::Release,
    );

    // The core given away here, once, when the suite asks: the new
    // process attached to this thread and its tables loaded, but no
    // thread block made for it yet - where reading the image off a disk
    // gives the core away on its own, and the switch that used to leave
    // the kernel's own GS base parked for a program that called
    // CreateProcess.
    if LAYOUT_GIVES_WAY.swap(false, core::sync::atomic::Ordering::AcqRel)
        && crate::thread::can_wait()
    {
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(2).max(1)));
        crate::thread::sleep();
        LAYOUT_GAVE_WAY.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }

    // Every page the process can see, before it can see any of it.
    //
    // The frame allocator hands out whatever was last in a frame, and
    // what was last in one is the previous process or the kernel. A
    // stack that arrives holding kernel addresses is a leak across the
    // boundary this whole phase is about, and it showed up as exactly
    // that: a kernel pointer visible in a user stack frame in a fault
    // dump. It was not being read, and that is luck rather than
    // design.
    unsafe {
        for (start, len) in [
            (HEAP, HEAP_SIZE),
            (PE_TEB, PE_BLOCKS),
            (PE_SHIM, shim_pages),
            (PE_PROGRAM, program_span),
        ] {
            for at in (start..start + len).step_by(1 << 20) {
                core::ptr::write_bytes(at as *mut u8, 0, (start + len - at).min(1 << 20) as usize);
                crate::thread::give_way();
            }
        }

        // The headers, because a program is entitled to read its own,
        // and the sections, from the file into place.
        if !crate::image::place_sections(bytes, image, PE_PROGRAM) {
            crate::serial_println!("  the program could not be read whole into place");
        }
    }

    // Everything the image expects to be at its linked address, moved
    // by however far it actually landed.
    let delta = PE_PROGRAM.wrapping_sub(image.preferred_base);
    let (fixed, skipped) = crate::pe::relocations(bytes, image, |rva| {
        if rva as u64 + 8 <= program_span {
            let at = (PE_PROGRAM + rva as u64) as *mut u64;
            unsafe { at.write_unaligned(at.read_unaligned().wrapping_add(delta)) };
        }
    });

    // The thunks, and then the import table pointed at them.
    let mut resolved = 0usize;
    let mut missing: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    // Libraries go in before the program's imports are resolved, since
    // resolving them means reading where each export landed.
    if !libraries.iter_mut().all(map_library) {
        crate::serial_println!("  no memory for the program's libraries");
        unsafe {
            AddressSpace::restore(kernel_space);
            crate::process::become_current(was_current);
            crate::thread::swap_process(was_attached);
            release(process as u64, frames);
        }
        return None;
    }
    unsafe { place_libraries(&libraries) };

    crate::win32::with(|shim| unsafe {
        core::ptr::copy_nonoverlapping(
            shim.bytes.as_ptr(),
            PE_SHIM as *mut u8,
            shim.bytes.len(),
        );
    });
    // The process block and the parameters it points at. Only the
    // fields something actually reads are filled; the rest stays zero,
    // which is a valid value for every one of them and more honest than
    // inventing numbers.
    unsafe {
        core::ptr::write_bytes(PE_TEB as *mut u8, 0, PE_BLOCKS as usize);

        let peb = PE_PEB as *mut u64;
        peb.add(2).write(PE_PROGRAM);              // 0x10 image base
        // 0x20, the process parameters, which are written when the
        // program is run (`write_start`).
        peb.add(4).write(PE_START);
    }

    // The order the libraries have to be started in: each after the
    // ones it imports from. Worked out once and used twice - for which
    // thread-local index each library gets, and for the order the shim
    // runs their entry points in.
    let order = initialisation_order(&libraries);

    // Implicit thread-local storage, which is not optional the moment a
    // C runtime is involved.
    //
    // A module holds an index, each thread block holds an array, and a
    // variable is `array[index]` plus its offset. With the array empty
    // that is a null pointer dereferenced one instruction later - which
    // is where this stopped before the directory was read at all.
    //
    // Every module with a directory gets an index, not only the program:
    // DXVK's libraries each carry one, MinGW's runtime puts it there, and
    // leaving theirs at zero made every library's variables the
    // program's. The program first, so it has index zero as on Windows.
    //
    // The addresses in each directory are absolute and were in the
    // relocation table, so by now they point where the image actually
    // landed and can simply be followed.
    let mut with_storage = 0usize;
    unsafe {
        if image.tls_rva != 0
            && add_tls_module(process, PE_PROGRAM, image.tls_rva, frames).is_some()
        {
            with_storage += 1;
        }
        for &i in order.iter() {
            let lib = &libraries[i];
            if lib.image.tls_rva != 0
                && add_tls_module(process, lib.base, lib.image.tls_rva, frames).is_some()
            {
                with_storage += 1;
            }
        }
    }
    if with_storage > 0 {
        crate::serial_println!("  {} module{} with thread-local storage",
                               with_storage, if with_storage == 1 { "" } else { "s" });
    }

    // The main thread's slot: its thread block, a block of storage for
    // every module above, and a stack as large as the image asks for.
    // After the modules rather than before, so that laying it out places
    // every block in one pass, exactly as it does for a thread created
    // later.
    let Some((main_teb, main_top)) = (unsafe {
        lay_out_thread(process, 0, image.stack_reserve, frames)
    }) else {
        crate::serial_println!("  no room for the main thread's stack and blocks");
        unsafe {
            AddressSpace::restore(kernel_space);
            crate::process::become_current(was_current);
            crate::thread::swap_process(was_attached);
            release(process as u64, frames);
        }
        return None;
    };
    unsafe {
        (*process).threads_used.begin();
        // And the process records where it is, because the scheduler
        // puts GS back on every switch and a process whose thread
        // block is zero gets the kernel's own block instead. Ring 3
        // then reads kernel memory through GS, which faults - and
        // faults in the program rather than anywhere near the cause.
        (*process).teb = main_teb;
    }

    // A program asking for its own module handle is asking for this,
    // and the shim has no other way to know it.
    if let Some(at) = crate::win32::with(|s| s.find("IMAGE_BASE")).flatten() {
        unsafe { (at as *mut u64).write_unaligned(PE_PROGRAM) };
    }

    for imp in image.imports.iter() {
        // A loaded library first, matched on the name the import gives.
        // The shim only answers for kernel32, and asking it for a name
        // that belongs to another library would find the wrong function
        // whenever two libraries happen to export the same one.
        match function_for(&libraries, false, imp) {
            Some(address) => {
                let slot = (PE_PROGRAM + imp.slot_rva as u64) as *mut u64;
                unsafe { slot.write_unaligned(address) };
                resolved += 1;
            }
            None => {
                // Bound to a trap rather than left as whatever the file
                // had. The program still loads - most programs import
                // things they never call - and the one that does call
                // it is stopped with the import's name and its caller
                // rather than jumping into the middle of nowhere.
                if let Some(trap) = trap_for(&imp.library, &imp.label()) {
                    let slot = (PE_PROGRAM + imp.slot_rva as u64) as *mut u64;
                    unsafe { slot.write_unaligned(trap) };
                }
                missing.push(alloc::format!("{}!{}", imp.library, imp.label()));
            }
        }
    }

    crate::serial_println!("  mapped at {:#x} (linked for {:#x}), {} fixups{}",
                           PE_PROGRAM, image.preferred_base, fixed,
                           if skipped > 0 { ", some of a kind we do not apply" } else { "" });
    crate::serial_println!("  {} imports resolved against the shim", resolved);

    // Hand the shim the libraries it has to initialise, and make ring 3
    // begin in the shim rather than in the program.
    //
    // Windows guarantees that every statically linked library's
    // `DllMain` has run before the program's first instruction, and a C
    // runtime depends on exactly that: `ucrtbase` and `vcruntime140` do
    // all of their setup there. A program started without it runs with
    // an uninitialised runtime and fails somewhere bearing no
    // relationship to the cause.
    //
    // In dependency order, not in the order the import tables happened
    // to name them. A library's `DllMain` may call into the libraries it
    // imports from, and MinGW's runs every static constructor in the
    // library from there - so d3d11.dll started before dxgi.dll would be
    // calling into a dxgi whose constructors had not run.
    let with_entry = unsafe { tell_the_shim(&libraries, &order) };
    if !libraries.is_empty() {
        crate::serial_println!("  {} librar{} to initialise, {} with a DllMain",
                               libraries.len(),
                               if libraries.len() == 1 { "y" } else { "ies" },
                               with_entry);
    }

    // Read back what was written, rather than trusting that writing it
    // worked. A slot that still holds a file offset, or zero, is an
    // import that resolved in the log and will not resolve in the
    // processor - and the fault it produces is a jump to an address
    // with no relationship to the function that was wanted.
    let mut wrong = 0usize;
    for imp in image.imports.iter() {
        let slot = (PE_PROGRAM + imp.slot_rva as u64) as *const u64;
        let value = unsafe { slot.read_unaligned() };
        // In the shim, or in a library that was loaded for it. The
        // second half was missing and made every correctly resolved
        // library import look like a failure - "3 of 6 slots did not
        // take" about three slots holding exactly the right addresses.
        // A check that reports working code as broken is worse than no
        // check, because it is the thing that gets believed.
        let inside = (value >= PE_SHIM && value < PE_SHIM + shim_pages)
            || (value >= PE_DLLS + program_span && value < PE_DLLS + dll_span)
            || is_trap(value);
        if !inside {
            if wrong < 6 {
                crate::serial_println!("  slot for {} holds {:#x}, which is in neither the shim nor a library",
                                       imp.label(), value);
            }
            wrong += 1;
        }
    }
    if wrong > 0 {
        crate::serial_println!("  {} of {} slots did not take",
                               wrong, image.imports.len());
    }
    for m in missing.iter() {
        crate::serial_println!("  no shim for {} - bound to a trap that stops the program if it is called", m);
    }

    // Now the permissions the image asked for.
    {
        let mut m = unsafe { (*process).space.mapper() };
        // The headers are for reading.
        let mut at = PE_PROGRAM;
        while at < PE_PROGRAM + image.headers_size as u64 {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::USER_ACCESSIBLE
                | PageTableFlags::NO_EXECUTE;
            unsafe { m.update_flags(page, flags).ok()?.flush() };
            at += 0x1000;
        }
        for sec in image.sections.iter() {
            let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
            if sec.writable() {
                flags |= PageTableFlags::WRITABLE;
            }
            if !sec.executable() {
                flags |= PageTableFlags::NO_EXECUTE;
            }
            let mut at = PE_PROGRAM + (sec.rva as u64 & !0xFFF);
            let end = PE_PROGRAM + sec.rva as u64 + sec.virtual_size.max(1) as u64;
            while at < end {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                unsafe { m.update_flags(page, flags).ok()?.flush() };
                at += 0x1000;
                if at % (1 << 20) == 0 {
                    crate::thread::give_way();
                }
            }
        }
        // The libraries placed with it, the same: nothing else is
        // running yet, so the tables are changed where they stand.
        for lib in libraries.iter() {
            for (from, to, protect) in section_protections(lib.base, &lib.image) {
                crate::vm::settle(unsafe { &*process }, from, to, protect);
                crate::thread::give_way();
            }
        }
        // The shim the same: its headers and its export directory to be
        // read, its code to be run and not written, and what it keeps - the
        // last error, the fibre-local slots - to be written and not run.
        crate::win32::with(|shim| {
            let read = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
            let headers = (PE_SHIM, PE_SHIM + 0x1000, read | PageTableFlags::NO_EXECUTE);
            let sections = shim.sections.iter().map(|s| {
                let mut flags = read;
                flags.set(PageTableFlags::WRITABLE, s.writable());
                flags.set(PageTableFlags::NO_EXECUTE, !s.executable());
                (PE_SHIM + s.rva as u64, PE_SHIM + s.rva as u64 + s.virtual_size as u64, flags)
            });
            for (from, to, flags) in core::iter::once(headers).chain(sections) {
                for at in (from..to).step_by(0x1000) {
                    unsafe { m.update_flags(Page::<Size4KiB>::containing_address(VirtAddr::new(at)), flags).ok()?.flush() };
                }
            }
            Some(())
        })??;
        // The heap is data and never executable. The thread slots were
        // mapped that way to begin with.
        let data = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | PageTableFlags::NO_EXECUTE;
        for (start, len) in [(HEAP, HEAP_SIZE)] {
            let mut at = start;
            while at < start + len {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                unsafe { m.update_flags(page, data).ok()?.flush() };
                at += 0x1000;
            }
        }
    }

    let stack_top = main_top;
    // A process, for as long as the program runs. Leaked deliberately
    // while it is current: the system call path reaches it by raw
    // pointer from ring 3 and must not find it moved.
    // Out of the box only for the length of the descent: the system
    // call path reaches it by raw pointer and it must not move while
    // ring 3 can ask for it.

    // GS is not touched here. Handing it to the program belongs to
    // running the program, which is `run_prepared`, and doing it here
    // as well left the kernel holding a program's thread block after
    // merely laying that program out - so the next thing to read GS
    // and call it the kernel's wrote a program's thread block into
    // both GS registers, and `swapgs` then swapped a thread block for
    // the same thread block. The stub read its kernel stack pointer
    // out of the program's StackBase field and built its frame on the
    // program's own stack.
    //
    // Left over from when laying out and running were one function.
    // Splitting them is what made it visible.
    unsafe {
        // The entry point is entered as though it were called, so the
        // stack pointer has to look like a call just happened:
        // sixteen-byte aligned at the call, which is eight past a
        // boundary at the callee. Handing it a sixteen-byte-aligned
        // pointer instead puts every frame in the program eight bytes
        // out, and the first thing that stores a vector to a local
        // finds out about it.
        //
        // Thirty-two bytes of room above it as well, which is the
        // shadow space the convention says a caller leaves for its
        // callee to spill the four register arguments into.
        let rsp = ((stack_top - 64) & !0xF) - 8;
        // Through the shim, so that every library is initialised before
        // the program's first instruction. If the shim has no startup
        // function - an image built before it existed - fall back to the
        // program's own entry rather than refusing to run.
        (*process).entry_arg = PE_PROGRAM + image.entry_rva as u64;
        (*process).entry = crate::win32::with(|w| w.find("muninn_start"))
            .flatten()
            .unwrap_or((*process).entry_arg);
        (*process).stack = rsp;
    };

    // Laid out, and not yet running. Whoever wants it running calls
    // `run_prepared`, which may be a different thread at a later
    // moment - which is the whole difference between one program and
    // several.
    unsafe {
        AddressSpace::restore(kernel_space);
        crate::process::become_current(was_current);
        crate::thread::swap_process(was_attached);
    }
    // Findable from now on - by the shell asking what it is doing, or
    // stopping it - until `release` takes it off the list.
    crate::process::register(process);
    Some(process as u64)
}

/// Set by the suite to have the next `prepare_pe` give up the core
/// partway, where a disk read or a held lock sometimes makes it give it
/// up anyway - so that what follows such a switch is checked every run
/// rather than on the runs that happen to hit it. Cleared by the layout
/// that obeys it; `LAYOUT_GAVE_WAY` counts the times one did.
pub static LAYOUT_GIVES_WAY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
pub static LAYOUT_GAVE_WAY: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Runs a program that has already been laid out.
///
/// Nothing here needs the frame allocator or the image, which is what
/// makes it callable from a thread that has neither. It attaches the
/// process to whichever thread calls it, so the scheduler can put the
/// right page tables, thread block and landing stack back every time
/// it switches here.
///
/// # Safety
/// `process` must have come from `prepare_pe` and must not be running
/// anywhere else.
pub unsafe fn run_prepared(process: u64) -> Option<u64> {
    let process = process as *mut crate::process::Process;
    let kernel_gs = x86_64::registers::model_specific::GsBase::read();

    unsafe {
        crate::process::become_current(process);
        crate::thread::attach_process(process);
        (*process).strand.placed(crate::thread::current_handle());
        crate::gdt::set_privilege_stack(crate::thread::landing_stack_top());
        crate::percpu::set_syscall_stack(crate::thread::landing_stack_top());
        (*process).space.activate();

        if (*process).teb != 0 {
            // The command line and the rest of what it is started with,
            // for a program the kernel runs itself. For one another
            // started they are there already: that one may look at them,
            // or be told that there is no memory for them.
            let written = (*process).start_written.swap(true, core::sync::atomic::Ordering::AcqRel);
            if !written && !map_start(process) {
                crate::serial_println!("  no memory for what process {} is started with", (*process).id);
                crate::process::become_current(core::ptr::null_mut());
                crate::thread::detach_process();
                if let Some(kernel) = crate::process::kernel_loaded() {
                    AddressSpace::restore(kernel);
                }
                return None;
            }
            if !written {
                write_start(process);
            }
            // Which thread this is, in the block, as the same number
            // `GetCurrentThreadId` asks the kernel for. Only known now:
            // the thread that runs a program is not the one that laid
            // it out.
            name_thread_in_block((*process).teb);
        }
        // Checked rather than assumed, because the failure this
        // catches does not look like itself. A zero entry point sends
        // ring 3 to address zero, which arrives as a page fault at an
        // instruction that was never executed, in a program whose
        // registers are all zero and whose stack pointer points at
        // memory it never wrote - and the obvious reading of all that
        // is memory corruption, which is a long way from here. A
        // process that is not ready to run should say so in those
        // words, once, at the point where it is still true.
        let (entry, stack) = ((*process).entry, (*process).stack);
        if entry == 0 || stack == 0 {
            crate::serial_println!(
                "  process {} is not runnable: entry {:#x} stack {:#x}",
                (*process).id, entry, stack);
            crate::trace::dump(64);
            crate::process::become_current(core::ptr::null_mut());
            crate::thread::detach_process();
            x86_64::registers::model_specific::GsBase::write(kernel_gs);
            x86_64::registers::model_specific::KernelGsBase::write(kernel_gs);
            if let Some(kernel) = crate::process::kernel_loaded() {
                AddressSpace::restore(kernel);
            }
            return None;
        }
        // Created suspended: held here, as `user_thread_start` holds its
        // threads and for the reasons given there.
        let frame = first_registers(entry, stack, (*process).entry_arg);
        crate::thread::park_while_suspended();
        if let Some(code) = crate::thread::told_to_end() {
            crate::thread::set_status(crate::thread::current_handle(), code as u64);
        }
        if !crate::thread::leaving() {
            // The one place that writes the active base. `enter_frame`
            // crosses into ring 3 without a `swapgs`, so the pair is
            // arranged here the way ring 3 expects it: the program's block
            // active, this core's parked for the stub to swap back.
            //
            // The second line is not redundant. `install` leaves the
            // program's block in KERNEL_GS_BASE, which is what the
            // kernel wants while the program is merely scheduled.
            // Entering ring 3 without putting this core's block back
            // means the stub's `swapgs` exchanges a thread block for
            // the same thread block, and the parked stack pointer is
            // read out of the program's own memory.
            //
            // And with interrupts off from here to the `iretq`, which
            // turns them back on in ring 3. A thread started to run a
            // program begins with them on, and a timer tick between this
            // and the descent switched threads with the program's block
            // as the active base: `install` only ever writes the parked
            // one, so the next thread to come back through a `swapgs`
            // got the program's block parked where this core's belonged.
            x86_64::instructions::interrupts::disable();
            if (*process).teb != 0 {
                x86_64::registers::model_specific::GsBase::write(
                    VirtAddr::new((*process).teb),
                );
                x86_64::registers::model_specific::KernelGsBase::write(
                    VirtAddr::new(crate::percpu::block_address()),
                );
            }
            crate::trace!(Enter, (*frame).rip, (*frame).rsp, (*process).id);
            enter_frame(frame, crate::syscall::return_slot());
        }
    }

    let (code, spent) = unsafe { left(&*process) };
    unsafe { (*process).first_ran.store(spent, core::sync::atomic::Ordering::Relaxed) };

    unsafe {
        crate::process::become_current(core::ptr::null_mut());
        crate::thread::detach_process();
        // Both GS registers, because `exit` leaves ring 3 without the
        // system call stub's trailing `swapgs` and KERNEL_GS_BASE is
        // left holding the dead program's thread block for the next
        // program's first system call to pick up.
        x86_64::registers::model_specific::GsBase::write(kernel_gs);
        x86_64::registers::model_specific::KernelGsBase::write(kernel_gs);
        if let Some(kernel) = crate::process::kernel_loaded() {
            AddressSpace::restore(kernel);
        }
    }

    // The program goes on for as long as it has other threads and has not
    // been ended. A thread waiting for this one need not wait for that.
    let p = unsafe { &*process };
    let goes_on = || {
        p.exited.load(core::sync::atomic::Ordering::Acquire) == u64::MAX
            && p.threads_used.others() != 0
    };
    if goes_on() {
        p.signals.thread_over(p, p.strand.tid());
        p.strand.end(code, spent);
        while goes_on() {
            crate::thread::arm(p.fewer());
            if goes_on() {
                crate::thread::sleep_at_most(1000);
            }
            crate::thread::disarm();
        }
    }
    // Out of threads is ended, with the last one's code.
    p.end(p.left_with.load(core::sync::atomic::Ordering::Acquire));
    Some(p.exited.load(core::sync::atomic::Ordering::Acquire))
}

/// Runs `f` inside another process's address space, from a kernel
/// thread, and puts everything back afterwards.
///
/// For looking at a program from outside it - its stacks, its unwind
/// tables - which live in its memory and nowhere else. The thread is
/// attached as well as the tables loaded, the same borrow `prepare_pe`
/// makes, so that a switch away and back in the middle puts the right
/// tables back rather than the kernel's.
///
/// # Safety
/// `process` must stay live throughout (`process::with_live` holds it
/// so), and `f` must only read the program's memory, through
/// `readable`.
pub unsafe fn borrow_space<T>(process: *mut crate::process::Process, f: impl FnOnce() -> T) -> T {
    let was_current = unsafe { crate::process::become_current(process) };
    let was_attached = unsafe { crate::thread::swap_process(process) };
    let before = unsafe { (*process).space.activate() };
    let answer = f();
    unsafe {
        AddressSpace::restore(before);
        crate::process::become_current(was_current);
        // Which also parks this thread's own GS base again: a switch in
        // the middle parked the borrowed program's.
        crate::thread::swap_process(was_attached);
    }
    answer
}

/// The manifest a program carries in its own file, as text: read out of
/// its resources where the file lies, before any of the program is laid
/// out. None for a program with no resources, or none of that kind.
fn manifest_of<B: crate::pe::Bytes + ?Sized>(source: &B, image: &crate::pe::Image) -> Option<alloc::string::String> {
    if image.resources_rva == 0 || image.resources_size == 0 {
        return None;
    }
    let at = |rva: u32, into: &mut [u8]| -> bool {
        crate::pe::file_offset(&image.sections, rva).is_some_and(|offset| source.read(offset, into))
    };
    let read = |past: u32, into: &mut [u8]| -> bool {
        image.resources_rva.checked_add(past).is_some_and(|rva| at(rva, into))
    };
    let (rva, length) = crate::manifest::place(image.resources_size, &read)?;
    // at most manifest::LONGEST, a quarter of a megabyte: `place` gives no longer one
    let mut bytes = alloc::vec![0u8; length as usize];
    at(rva, &mut bytes).then(|| crate::manifest::text(&bytes))
}

/// Hands a finished process's memory back. True when all of it is back
/// as this returns; false when a thread of it had not left yet, and what
/// it holds goes back when that thread has (`late_release`).
///
/// # Safety
/// It must not be running, and must not be current on any core.
pub unsafe fn release(
    process: u64,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
) -> bool {
    let raw = process as *mut crate::process::Process;
    crate::dllpath::forget(unsafe { (*raw).id });
    // Its other threads, gone before anything they run on is.
    //
    // The thread that started a program is the one that frees it, and
    // it gets here the moment its own part ends - which, before a
    // process ended as a whole, could be with the program's other
    // threads still running in the memory about to be handed back. Now
    // the process is ended first (a no-op if it already was), every
    // thread of it leaves at its next way back to ring 3, and each
    // clears its slot's bit as the last thing it does in the process.
    // Bit zero is the main thread's and is never cleared - the main
    // thread is the one here.
    let p = unsafe { &*raw };
    p.end(KILLED);
    let (body, strand) = (p.body.clone(), p.strand.clone());
    let code = p.exited.load(core::sync::atomic::Ordering::Acquire) as u32;
    let began = crate::time::cycles();
    while p.threads_used.others() != 0 {
        if crate::time::ms_since(began) > LEAVING_MS {
            // A thread that has not left is one inside the kernel, not in
            // the program. Freeing the memory under it would turn a slow
            // thread into a corrupted machine, so nothing is freed yet -
            // but nothing is given up either. The process used to be
            // kept, all of it, for good: a browser stopped at its time
            // limit had a thread six seconds in a write to the stick, and
            // its window stayed on the desktop and its lock file open
            // for the rest of the boot, so the next two starts of it
            // found their profile in use and went away. Whoever waits
            // for its end is told now; what it holds goes back the
            // moment the last thread has left.
            crate::log_println!(
                "  process {} ({}): {} thread(s) had not left within {} ms of its end; \
                 what it holds is released when they have",
                p.id, p.name(), p.threads_used.others(),
                LEAVING_MS);
            strand.end(code, 0);
            body.end(code, 0);
            LATE.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
            crate::thread::spawn_with("late release", late_release, raw as u64);
            return false;
        }
        crate::thread::yield_now();
    }
    let (spent, first_ran) = unsafe { give_back(raw, frames) };
    // The last of it, so that whoever waits for its end finds its files
    // closed and its memory free.
    strand.end(code, first_ran);
    body.end(code, spent);
    true
}

/// A process whose threads were slow to leave, finished off: waited for
/// without limit, and then given back like any other. Whoever waited
/// for its end was told when the waiting for it was given up.
extern "C" fn late_release() -> ! {
    let raw = crate::thread::start_arg() as *mut crate::process::Process;
    let p = unsafe { &*raw };
    let (id, name) = (p.id, alloc::string::String::from(p.name()));
    let began = crate::time::cycles();
    let mut said = 0;
    while p.threads_used.others() != 0 {
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(10)));
        crate::thread::sleep();
        crate::thread::disarm();
        // A thread that never leaves is stuck, and is said to be, every
        // half minute, with what is still held on its account.
        let waited = crate::time::ms_since(began) / 30_000;
        if waited > said {
            said = waited;
            crate::log_println!(
                "  process {} ({}): {} thread(s) still have not left, {} s after its end; \
                 its files, its windows and its memory are still held",
                id, name, p.threads_used.others(), crate::time::ms_since(began) / 1000 + LEAVING_MS / 1000);
        }
    }
    unsafe { give_back(raw, &mut crate::memory::GlobalFrames) };
    LATE.fetch_sub(1, core::sync::atomic::Ordering::AcqRel);
    crate::log_println!(
        "  process {} ({}): its last thread left {} ms after its end; everything it held is released",
        id, name, crate::time::ms_since(began) + LEAVING_MS);
    crate::thread::finish()
}

/// How many ended processes still hold what they held, a thread of each
/// not having left yet.
static LATE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Whether some ended process has yet to be given back (`late_release`).
pub fn late() -> usize {
    LATE.load(core::sync::atomic::Ordering::Acquire)
}

/// Everything an ended process holds, given back: its handles, regions,
/// windows, sounds, sockets, files, pipes and its memory. Its threads
/// have all left. How long it ran on a core and when it first ran, for
/// whoever is told of its end.
///
/// # Safety
/// As `release`: no thread of it is running, and it is current nowhere.
unsafe fn give_back(
    raw: *mut crate::process::Process,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
) -> (u64, u64) {
    let p = unsafe { &*raw };
    let spent = crate::process::spent_in(raw).unwrap_or(0);
    let first_ran = p.first_ran.load(core::sync::atomic::Ordering::Relaxed);
    crate::process::unregister(raw);
    let process = unsafe { alloc::boxed::Box::from_raw(raw) };
    crate::handles::close_all(&process);
    // Whatever it still holds on a shared region, dropped - before the
    // address space goes, because closing the last handle is what frees
    // the frames and the page tables are about to stop referring to
    // them. A process that exits without closing is the normal case.
    for held in process.mappings.lock().iter().filter(|h| h.region != 0) {
        crate::shm::close(held.region);
    }
    for region in process.view_holds.lock().iter() {
        crate::shm::close(*region);
    }
    // And any pipe end it still held. A program that exits without
    // closing is the normal case, and a writer whose count never
    // reaches zero leaves its reader waiting for bytes that are not
    // coming.
    // Any window it owned. The frames go back with the window; the
    // process's mapping of them goes with its tables, which are about
    // to be released - and those pages are marked shared, so the walk
    // that frees the process leaves them for this.
    // Its graphics channel first: the card is stopped and the firmware
    // lets go before any page the card could still reach is freed.
    crate::gpu::close_all(process.id);
    crate::window::close_all(process.id);
    crate::sound::close_all(process.id);
    crate::socket::close_all(process.id);
    // Its files: a handle left open for writing and sharing nothing
    // would otherwise keep the file from being opened by anybody again.
    crate::vfs::close_all(process.id);
    crate::pipe::close_all(process.id);
    // Taken out of the process rather than beside it, so a process
    // that is not released is a process that is not dropped.
    // What it committed and never touched is no longer promised.
    crate::vm::forget(&process);
    let crate::process::Process { space, image_holds, .. } = *process;
    unsafe { space.release(frames) };
    drop(image_holds);
    (spent, first_ran)
}

/// Lay one out, run it, and give the memory back. What a single
/// program wants, and what every caller wanted before there could be
/// two.
pub fn run_pe(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    image: &crate::pe::Image,
    bytes: &[u8],
) -> Option<u64> {
    run_pe_with(phys_offset, frames, image, bytes, "")
}

/// The same, with a command line to tell the program.
///
/// Separate rather than a fifth argument on `run_pe`, because most
/// callers have nothing to say and an empty string threaded through
/// every one of them is noise that hides the one place it matters.
pub fn run_pe_with<B: crate::pe::Bytes + ?Sized>(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    image: &crate::pe::Image,
    bytes: &B,
    command_line: &str,
) -> Option<u64> {
    let process = prepare_pe(phys_offset, frames, image, bytes)?;
    unsafe {
        (*(process as *mut crate::process::Process)).command_line =
            alloc::string::String::from(command_line);
    }
    let status = unsafe { run_prepared(process) };
    unsafe { release(process, frames) };
    status
}

/// Drops to ring 3, and is returned to by `syscall::leave_user`.
///
/// There is no instruction for "call this at a lower privilege". The
/// way down is to build the stack frame an interrupt *return* expects -
/// ss, rsp, rflags, cs, rip - and then return from an interrupt that
/// never happened. The processor does not check that it did.
///
/// Coming back is not a return. The user stack is simply abandoned:
/// `leave_user` restores the kernel rsp parked below and executes the
/// `ret` that was pushed before the descent.
#[unsafe(naked)]
unsafe extern "C" fn enter(rip: u64, rsp: u64, arg: u64, ret_slot: u64) {
    core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // Where to resume, left on the stack for `leave_user`'s `ret`.
        "lea rax, [rip + 2f]",
        "push rax",
        // The fourth argument is where to park this, and it arrives in
        // rcx - so it is used before rcx is reused for the program's
        // own argument.
        "mov [rcx], rsp",

        "mov rcx, rdx",          // the program's argument, out of the way
        "push {uss}",
        "push rsi",              // user rsp
        "push 0x202",            // rflags: interrupts on, nothing else
        "push {ucs}",
        "push rdi",              // user rip
        "mov rdi, rcx",          // and into the register it will read

        // Nothing the kernel was holding goes down with us. Every one
        // of these would otherwise be a kernel address ring 3 could
        // read straight out of a register.
        "xor rax, rax", "xor rbx, rbx", "xor rcx, rcx", "xor rdx, rdx",
        "xor rsi, rsi", "xor rbp, rbp",
        "xor r8, r8", "xor r9, r9", "xor r10, r10", "xor r11, r11",
        "xor r12, r12", "xor r13, r13", "xor r14, r14", "xor r15, r15",
        "iretq",

        "2:",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        uss = const USER_SS,
        ucs = const USER_CS,
    )
}

/// Drops to ring 3 from a trap frame, and is returned to by
/// `syscall::leave_user`, the same as `enter`.
///
/// For a thread whose first registers were laid out as a frame so they
/// could be read and changed before it ran. Every register comes from
/// the frame - nothing the kernel was holding goes down - and `iretq`
/// takes the rest.
#[unsafe(naked)]
unsafe extern "C" fn enter_frame(frame: *const crate::interrupts::Frame, ret_slot: u64) {
    core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "lea rax, [rip + 2f]",
        "push rax",
        "mov [rsi], rsp",

        "mov rsp, rdi",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        "add rsp, 8",
        "iretq",

        "2:",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

// ---- Linux programs --------------------------------------------------

/// Where a Linux program's thread-local block goes.
///
/// The same region the Windows thread block uses, because a program is
/// one or the other and never both.
const TLS_BLOCK: u64 = PE_TEB;

/// Lays out a statically linked ELF and makes it runnable.
///
/// Deliberately a separate function from `prepare_pe` rather than a
/// branch inside it. They share the region layout and nothing else: a PE
/// needs base relocations applied, an import table filled in against a
/// shim, and a thread block built; an ELF needs its segments copied to
/// the addresses its own headers name and a stack laid out the way a C
/// runtime expects to find one. Folding both into one function would
/// mean a long sequence of `if windows` inside steps that have nothing
/// to do with each other.
///
/// What a program finds at `_start`, which is the part that is easy to
/// get subtly wrong: `rsp` points at `argc`, followed by that many
/// argument pointers, a NULL, the environment pointers, another NULL,
/// and then the auxiliary vector as type/value pairs ending in a zero
/// type. A program with no C runtime ignores all of it; a static musl
/// binary reads the auxiliary vector before it will run `main`, which is
/// why the entries are here rather than left for later.
pub fn prepare_elf(
    phys_offset: VirtAddr,
    frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    image: &crate::elf::Image,
    bytes: &[u8],
) -> Option<u64> {
    let (low, high) = image.extent();

    // Where it ends up, and by how much every address inside it moves.
    //
    // A position-independent executable is linked against zero and
    // expects the loader to choose; adding `PE_BASE - low` puts its
    // lowest page at the start of the window and keeps the distances
    // between its segments exactly as linked, which matters because the
    // program computes addresses from those distances.
    //
    // A fixed executable cannot be moved at all. Its absolute addresses
    // are compiled in with no relocation entries describing them, so
    // there is nothing to adjust and the only correct action is to map
    // it where it asks. That works when it asks for somewhere inside the
    // window and not otherwise - a binary linked at 0x400000, which is
    // the old default, needs user mappings in a different top-level slot
    // than the one an address space currently owns.
    let base = if image.relocatable {
        PE_BASE.wrapping_sub(low)
    } else {
        0
    };
    let span = high - low;
    if span > PE_WINDOW {
        crate::serial_println!(
            "  elf needs {:#x} bytes of window and there are {:#x}", span, PE_WINDOW);
        return None;
    }
    if !image.relocatable && (low < PE_BASE || high > PE_BASE + PE_WINDOW) {
        crate::serial_println!(
            "  elf is fixed at {:#x}..{:#x} and cannot be moved; the window is {:#x}..{:#x}",
            low, high, PE_BASE, PE_BASE + PE_WINDOW);
        crate::serial_println!(
            "  a fixed binary outside the window needs its own top-level slot mapped");
        return None;
    }
    if image.ifuncs > 0 || image.unknown_relocs > 0 {
        crate::serial_println!(
            "  elf has {} ifunc and {} unknown relocation(s) - it will not run correctly",
            image.ifuncs, image.unknown_relocs);
    }

    let mut process = alloc::boxed::Box::new(crate::process::Process::new(
        crate::process::next_id(),
        AddressSpace::new(phys_offset, frames)?,
        0,
    ));
    process.abi = crate::process::Abi::Linux;

    let rw = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;

    {
        let mut m = unsafe { process.space.mapper() };
        for (start, len) in [
            (PE_BASE, PE_WINDOW),
            (HEAP, HEAP_SIZE),
            (PE_STACK, PE_STACK_SIZE),
            (TLS_BLOCK, PE_BLOCKS),
        ] {
            let mut at = start;
            while at < start + len {
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                let frame = frames.allocate_frame()?;
                unsafe {
                    m.map_to_with_table_flags(
                        page, frame, rw, AddressSpace::parent_flags(), frames,
                    )
                    .ok()?
                    .ignore()
                };
                at += 0x1000;
            }
        }
    }

    let kernel_space = unsafe { process.space.activate() };

    let stack_top = unsafe {
        // Zeroed before the program can see any of it. A segment's
        // memory size above its file size is `.bss` and has to read as
        // zero; so does a stack, because a C runtime walks the auxiliary
        // vector until it finds a zero type.
        for (start, len) in [
            (PE_BASE, PE_WINDOW),
            (HEAP, HEAP_SIZE),
            (PE_STACK, PE_STACK_SIZE),
            (TLS_BLOCK, PE_BLOCKS),
        ] {
            core::ptr::write_bytes(start as *mut u8, 0, len as usize);
        }

        for s in &image.segments {
            let from = s.file_offset as usize;
            let n = s.file_size as usize;
            core::ptr::copy_nonoverlapping(
                bytes[from..from + n].as_ptr(),
                s.vaddr.wrapping_add(base) as *mut u8,
                n,
            );
        }

        // Then every address the program holds about itself.
        //
        // These are the entries a position-independent executable cannot
        // do without: each one names a word inside the program that was
        // written as though the program began at zero. Without them a
        // static binary reaches its first indirect call and jumps to a
        // small number. Applied in place, after the segments are copied
        // and under the program's own page tables, because the words
        // being written are in the program's memory.
        for r in &image.relatives {
            let at = r.at.wrapping_add(base);
            if at < PE_BASE || at + 8 > PE_BASE + PE_WINDOW {
                continue;
            }
            (at as *mut u64).write(r.addend.wrapping_add(base));
        }

        // The thread-local block, if it has one. Laid out the way the
        // x86-64 ABI says: the block sits *below* the thread pointer and
        // the thread pointer itself holds its own address, because
        // thread-local variables are addressed as negative offsets from
        // FS and the runtime reads `fs:[0]` to get the pointer back.
        if let Some(tls) = image.tls {
            let size = tls.mem_size.next_multiple_of(tls.align.max(16));
            let pointer = TLS_BLOCK + size;
            if size + 16 <= PE_BLOCKS {
                let from = tls.file_offset as usize;
                let n = tls.file_size as usize;
                core::ptr::copy_nonoverlapping(
                    bytes[from..from + n].as_ptr(),
                    (pointer - tls.mem_size) as *mut u8,
                    n,
                );
                (pointer as *mut u64).write(pointer);
                process.fs_base.store(pointer, core::sync::atomic::Ordering::Relaxed);
            }
        }

        build_initial_stack(
            image.entry.wrapping_add(base),
            image.phdr_vaddr.wrapping_add(base),
            image.phentsize,
            image.phnum,
        )
    };

    unsafe { AddressSpace::restore(kernel_space) };

    process.entry = image.entry.wrapping_add(base);
    process.stack = stack_top;
    process.teb = 0;
    let process = alloc::boxed::Box::into_raw(process);
    crate::process::register(process);
    Some(process as u64)
}

/// Writes argc, argv, envp and the auxiliary vector, and returns the
/// stack pointer a program should start on.
///
/// # Safety
/// The target's page tables must be active.
unsafe fn build_initial_stack(entry: u64, phdr: u64, phent: u64, phnum: u64) -> u64 {
    const AT_NULL: u64 = 0;
    const AT_PHDR: u64 = 3;
    const AT_PHENT: u64 = 4;
    const AT_PHNUM: u64 = 5;
    const AT_PAGESZ: u64 = 6;
    const AT_BASE: u64 = 7;
    const AT_ENTRY: u64 = 9;
    const AT_UID: u64 = 11;
    const AT_EUID: u64 = 12;
    const AT_GID: u64 = 13;
    const AT_EGID: u64 = 14;
    const AT_HWCAP: u64 = 16;
    const AT_CLKTCK: u64 = 17;
    const AT_SECURE: u64 = 23;
    const AT_RANDOM: u64 = 25;

    unsafe {
        let top = PE_STACK + PE_STACK_SIZE;

        // Sixteen bytes of seed for the stack guard, which AT_RANDOM
        // points at. Not random; see `getrandom` for why saying so
        // matters.
        let seed_at = top - 32;
        let mut seed = crate::time::cycles();
        for i in 0..16u64 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed_at + i) as *mut u8).write((seed >> 33) as u8);
        }

        // The program's own name, for argv[0].
        let name = b"program\0";
        let name_at = seed_at - name.len() as u64;
        core::ptr::copy_nonoverlapping(name.as_ptr(), name_at as *mut u8, name.len());

        // argc, one pointer, a NULL, an empty environment, and four
        // auxiliary pairs plus the terminator: thirteen words. Rounded
        // so that `rsp` lands on sixteen, which is what the ABI promises
        // and what a C runtime's SSE prologue assumes.
        // Everything musl's startup reads, and a few it merely prefers
        // to find. The three header entries are the load-bearing ones:
        // without them it cannot locate its own thread-local segment,
        // and the first thread-local access then reads through whatever
        // a zero pointer happened to land on.
        // Length inferred, so that adding an entry cannot disagree with a
        // number written beside it.
        let words: [u64; _] = [
            1,            // argc
            name_at,      // argv[0]
            0,            // argv terminator
            0,            // envp terminator
            AT_PHDR, phdr,
            AT_PHENT, phent,
            AT_PHNUM, phnum,
            AT_PAGESZ, 0x1000,
            // Zero means "no interpreter was loaded", which is true.
            AT_BASE, 0,
            AT_ENTRY, entry,
            AT_UID, 0,
            AT_EUID, 0,
            AT_GID, 0,
            AT_EGID, 0,
            AT_SECURE, 0,
            AT_CLKTCK, 100,
            AT_HWCAP, 0,
            AT_RANDOM, seed_at,
            AT_NULL, 0,
        ];
        let bytes = core::mem::size_of_val(&words) as u64;
        let at = (name_at - bytes) & !0xF;
        core::ptr::copy_nonoverlapping(words.as_ptr(), at as *mut u64, words.len());
        at
    }
}

// ---- loaded libraries ------------------------------------------------

/// A library that has been read, parsed and placed, but not yet copied
/// into a process - that happens once the process's tables are active.
pub struct Library {
    pub name: alloc::string::String,
    /// Where it was found, as a rooted kernel path (`rooted`).
    pub path: alloc::string::String,
    /// The file, kept open: sections are read from it straight into the
    /// process when the library is placed, never held whole here.
    pub source: crate::image::Source,
    pub image: crate::pe::Image,
    /// Where it will sit in the process.
    pub base: u64,
    /// The copy every process has, once this one has it too (`map_library`).
    pub shared: Option<alloc::sync::Arc<crate::imgcache::Template>>,
}

/// Gives a library its pages in the process whose tables are loaded: those of
/// the copy everybody has, or empty ones that `place_libraries` fills.
pub fn map_library(lib: &mut Library) -> bool {
    let Some(p) = crate::process::current() else { return false };
    let to = lib.base + (lib.image.size_in_memory as u64).next_multiple_of(0x1000);
    if let Some(t) = crate::imgcache::of(&lib.path, &lib.source, &lib.image, lib.base) {
        // What the loader is about to write into.
        let mut own: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
        let mut page = |rva: u32| if own.last() != Some(&(rva >> 12)) { own.push(rva >> 12) };
        for i in lib.image.imports.iter() {
            page(i.slot_rva);
            page(i.slot_rva + 7);
        }
        own.sort_unstable();
        own.dedup();
        // First, so that they are let go only after the tables are.
        p.image_holds.lock().push(t.clone());
        let ok = crate::vm::attach(p, lib.base, &t, &own);
        lib.shared = Some(t);
        return ok;
    }
    // Writable and executable while the loader writes relocations and
    // import slots into pages that are code; each section gets its own
    // protection when that is done.
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE;
    unsafe { map_fresh(crate::process::current_ptr(), lib.base, to, flags, &mut crate::memory::GlobalFrames) }
}

impl Library {
    /// One of its exports, once it is placed.
    fn lookup(&self, name: &str, ordinal: Option<u32>) -> Option<Exported> {
        exported(self.base, &self.image.exports, &self.image.forwarders, name, ordinal)
    }
}

/// What a library has under a name: a function of its own, or word that
/// it is another library's, as `OTHER.Function` or `OTHER.#12`.
enum Exported {
    At(u64),
    Elsewhere(alloc::string::String),
}

fn exported(
    base: u64, exports: &[crate::pe::Export], forwarders: &[crate::pe::Forwarder], name: &str, ordinal: Option<u32>,
) -> Option<Exported> {
    let wanted = |n: &str, o: u32| if name.is_empty() { ordinal == Some(o) } else { n == name };
    if let Some(e) = exports.iter().find(|e| wanted(&e.name, e.ordinal)) {
        return Some(Exported::At(base + e.rva as u64));
    }
    forwarders.iter().find(|f| wanted(&f.name, f.ordinal)).map(|f| Exported::Elsewhere(f.target.clone()))
}

/// How many libraries may each say a function is the next one's.
const MOST_FORWARDS: usize = 8;

/// The import a forwarded export amounts to. The library's name is all
/// before the last dot, and has no `.dll`.
fn forwarded(target: &str) -> Option<crate::pe::Import> {
    let (library, function) = target.rsplit_once('.')?;
    let ordinal = match function.strip_prefix('#') {
        Some(digits) => Some(digits.parse::<u16>().ok()?),
        None => None,
    };
    Some(crate::pe::Import {
        library: alloc::format!("{}.dll", library),
        name: alloc::string::String::from(if ordinal.is_some() { "" } else { function }),
        ordinal,
        slot_rva: 0,
    })
}

/// The function an import means, however many libraries pass it on: from
/// `libs`, then from what the running process has if `held`, then from
/// the shim.
fn function_for(libs: &[Library], held: bool, imp: &crate::pe::Import) -> Option<u64> {
    let mut wanted = imp.clone();
    for _ in 0..MOST_FORWARDS {
        // Matched on the name of what was loaded, which for a modern
        // binary's C runtime is not the name it asked for - it wants
        // `ucrtbase` or one of the `api-ms-win-crt-*` pieces, and what
        // answers is `msvcrt`.
        let lower = wanted.library.to_ascii_lowercase();
        let from = stand_in_for(&lower).unwrap_or_else(|| wanted.library.clone());
        let ordinal = wanted.ordinal.map(u32::from);
        let found = libs
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(&from))
            .and_then(|l| l.lookup(&wanted.name, ordinal))
            .or_else(|| if held { held_export(&from, &wanted.name, ordinal) } else { None });
        match found {
            Some(Exported::At(address)) => return Some(address),
            Some(Exported::Elsewhere(target)) => wanted = forwarded(&target)?,
            None => return shim_named(&wanted.name),
        }
    }
    None
}

/// Reads the libraries a program imports from and decides where each
/// goes, without touching the process - which does not exist yet when
/// this is called.
///
/// `kernel32` is skipped on purpose. The shim provides it, and it is
/// already mapped in its own region with its own table; loading a second
/// copy from disk would give a program two different `kernel32`s and no
/// way to tell which one it got.
///
/// Libraries are stacked at page-aligned bases in the order they are
/// first mentioned. A real loader would honour each one's preferred
/// base and only relocate on a collision; this one relocates everything,
/// which is simpler and which every DLL must support anyway - a library
/// that cannot be moved cannot be loaded beside another that wants the
/// same address.
/// Which library on this disk answers for a name a program asked for.
///
/// Every Windows binary built in the last decade imports its C runtime
/// from `ucrtbase.dll`, usually through one of the `api-ms-win-crt-*`
/// forwarder libraries that Microsoft split it into. There are dozens of
/// those and each one forwards a slice of the same set of functions to
/// the same place, so shipping dozens of near-empty files here would be
/// copying a decision that was made for a reason this system does not
/// have - Windows splits them so a component can be serviced
/// independently, and nothing here is serviced.
///
/// So they all answer to `msvcrt.dll`, which is the one C runtime this
/// system has. That is what Wine does and for the same reason. The
/// functions genuinely differ in places - `ucrtbase`'s `printf` is
/// standards-conforming where `msvcrt`'s is not, and its `_time64` is
/// `time` under another name - and where that matters it is a bug to be
/// found rather than a reason to refuse to load.
///
/// API sets whose functions are the shim's are skipped entirely, the
/// same way kernel32 is (`is_the_shims`): those resolve against it.
fn stand_in_for(lower: &str) -> Option<alloc::string::String> {
    let crt = lower.starts_with("ucrtbase")
        || lower.starts_with("api-ms-win-crt")
        || lower.starts_with("vcruntime")
        // The C++ standard library, which is a different library from
        // the C one everywhere but here. One letter from `msvcr`, and
        // the letter is the difference between the two languages - so
        // it was not matched, and a program asking for
        // `_Xout_of_range` found nothing while the function sat in the
        // library next to it.
        || lower.starts_with("msvcp")
        || lower.starts_with("msvcr");
    if crt && !lower.starts_with("msvcrt") {
        return Some(alloc::string::String::from("msvcrt.dll"));
    }
    // An API set the shim does not answer for: the library that does,
    // from Windows' own schema translated to this system's libraries
    // (apiset.rs). The COM set is combase's, the registry set advapi32's,
    // the WinRT sets combase's, shcore's scaling set shcore's.
    if let Some(crate::apiset::Host::Library(name)) = crate::apiset::host(lower) {
        return Some(alloc::string::String::from(name));
    }
    None
}

/// Whether a library name is answered by the shim rather than loaded:
/// kernel32, kernelbase and ntdll themselves, and every API set whose
/// functions are theirs (apiset.rs).
pub fn is_the_shims(lower: &str) -> bool {
    let bare = lower.rsplit(['\\', '/']).next().unwrap_or(lower);
    bare.starts_with("kernel32")
        || bare.starts_with("kernelbase")
        || bare.starts_with("ntdll")
        || crate::apiset::host(bare) == Some(crate::apiset::Host::Shim)
}

fn gather_libraries(imports: &[crate::pe::Import], from: u64) -> alloc::vec::Vec<Library> {
    // At start, libraries go one after another behind the program, in the
    // window set aside for both, which is mapped as a whole once their
    // total is known.
    let mut next = from;
    let mut in_the_window = |span: u64| -> Option<u64> {
        if next + span > PE_DLLS + PE_DLL_WINDOW {
            return None;
        }
        let base = next;
        next += span;
        Some(base)
    };
    gather_libraries_with(imports, &[], &mut in_the_window)
}

/// The libraries a set of imports needs - and the libraries those need,
/// and so on - read from the disk and given bases by `place`, skipping
/// any whose names are in `already`. Nothing is copied into memory yet;
/// that is `place_libraries`.
pub fn gather_libraries_with(
    imports: &[crate::pe::Import],
    already: &[alloc::string::String],
    place: &mut dyn FnMut(u64) -> Option<u64>,
) -> alloc::vec::Vec<Library> {
    let mut out: alloc::vec::Vec<Library> = alloc::vec::Vec::new();
    let mut missing_libraries: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // A worklist rather than one pass over the program's imports, because
    // a library has imports of its own and they are not the program's.
    // `user32` imports from `gdi32`, and `gdi32` was never loaded -
    // busybox does not ask for it - so the call could not resolve
    // against anything and said so on every start. A loader that only
    // follows the program's own list stops one level too early.
    let mut wanted_by: alloc::vec::Vec<crate::pe::Import> = imports.to_vec();
    let mut at = 0usize;
    let mut forwards = 0usize;
    const MOST_FORWARDED: usize = 4096;
    while at < wanted_by.len() {
        let imp = wanted_by[at].clone();
        at += 1;
        let imp = &imp;
        let lower = imp.library.to_ascii_lowercase();
        // Resolved against the shim rather than loaded: the shim is
        // kernel32 and ntdll both, which is not how Windows splits them
        // and is how this system has always had them - `NtWriteFile` and
        // `RtlNtStatusToDosError` have been in there from the start.
        // `__C_specific_handler` is the one that made it matter: the
        // compiler names ntdll for it in every `__try` it emits.
        // And every API set whose functions are the shim's - most of the
        // `api-ms-win-core` sets, and the application model's runtime set
        // (appmodel.rs). The ones that belong to another library are
        // loaded by that library's name: `stand_in_for` names it.
        if is_the_shims(&lower) {
            continue;
        }
        // Which file to actually open, which is not always the name the
        // program asked for.
        let wanted = stand_in_for(&lower).unwrap_or(imp.library.clone());
        // One that is here already, and says that this function is
        // another library's: that one is wanted too, and only then, as on
        // Windows - most of what a library forwards nobody asks it for.
        let here = out.iter().find(|l| l.name.eq_ignore_ascii_case(&wanted));
        let is_already = already.iter().any(|n| n.eq_ignore_ascii_case(&wanted));
        let ordinal = imp.ordinal.map(u32::from);
        let passed_on = match here {
            Some(l) => l.lookup(&imp.name, ordinal),
            None if is_already => held_export(&wanted, &imp.name, ordinal),
            None => None,
        };
        if let Some(Exported::Elsewhere(target)) = passed_on {
            forwards += 1;
            // Two libraries that each say it is the other's have no end.
            if forwards <= MOST_FORWARDED {
                wanted_by.extend(forwarded(&target));
            }
        }
        if here.is_some() || is_already || missing_libraries.iter().any(|n| n.eq_ignore_ascii_case(&wanted)) {
            continue;
        }
        let imp = &crate::pe::Import { library: wanted, ..imp.clone() };
        // Recorded before the read, so a library that is not there is
        // reported once rather than once per function that wanted it -
        // busybox asks ADVAPI32 for fifteen things and said so fifteen
        // times, which buries the second missing library under the
        // first.
        // Beside the program first, then the system directory - Windows'
        // order, `dllpath` has the whole of it.
        let Some((source, from)) = crate::dllpath::open_library(&imp.library) else {
            missing_libraries.push(imp.library.clone());
            continue;
        };
        if from.contains(['\\', '/']) {
            crate::log_println!("  {} from {}", imp.library, from);
        }
        let image = match crate::pe::parse(&source) {
            Ok(i) => i,
            Err(why) => {
                crate::log_println!("  {} refused: {}", imp.library, why.why());
                continue;
            }
        };
        if !image.is_dll {
            crate::log_println!("  {} is not a library", imp.library);
            continue;
        }
        let span = (image.size_in_memory as u64).next_multiple_of(0x1000);
        let Some(base) = place(span) else {
            crate::log_println!("  no room left for {}", imp.library);
            continue;
        };
        crate::log_println!("  {} at {:#x}, {} export(s), {} byte(s)",
                               imp.library, base, image.exports.len(), span);
        // Whatever this library imports from, added to the list - minus
        // anything already there, which the loop's own check handles.
        for of_its_own in image.imports.iter() {
            wanted_by.push(of_its_own.clone());
        }
        out.push(Library {
            name: imp.library.clone(),
            path: rooted(&from),
            source,
            image,
            base,
            shared: None,
        });
        // Once more, now that it can be asked whether it has the function
        // or passes it on.
        if !out[out.len() - 1].image.forwarders.is_empty() {
            wanted_by.push(imp.clone());
        }
    }
    if !missing_libraries.is_empty() {
        crate::log_println!("  it wants {} librar{} that are not here:",
                               missing_libraries.len(),
                               if missing_libraries.len() == 1 { "y" } else { "ies" });
        for name in missing_libraries.iter() {
            let wanted = imports
                .iter()
                .filter(|i| i.library.eq_ignore_ascii_case(name))
                .count();
            crate::log_println!("      {:<16} {} function(s)", name, wanted);
        }
    }
    out
}

/// A path the loader opened, as the one spelling a module's file name is
/// given in: rooted, with `\` between the parts. The loader opens names
/// relative to the volume roots - a library found in the system directory
/// is opened as its bare name - and `GetModuleFileName` must not hand a
/// program a name without its directory.
pub fn rooted(path: &str) -> alloc::string::String {
    // At most a path.
    let mut out = alloc::string::String::with_capacity(path.len() + 1);
    if !path.starts_with(['\\', '/']) {
        out.push('\\');
    }
    for c in path.chars() {
        out.push(if c == '/' { '\\' } else { c });
    }
    out
}

/// How much of the library region the gathered libraries reach into,
/// what is before them included.
pub fn library_span(libs: &[Library]) -> u64 {
    libs.iter()
        .map(|l| l.base + (l.image.size_in_memory as u64).next_multiple_of(0x1000))
        .max()
        .map(|end| end - PE_DLLS)
        .unwrap_or(0)
}

/// Copies each library into the process and fixes its addresses.
///
/// # Safety
/// The process's tables must be active and its library region mapped
/// writable.
pub unsafe fn place_libraries(libs: &[Library]) {
    // Written down before anything is copied, so that a fault while
    // placing one is still walkable.
    if let Some(process) = crate::process::current() {
        // Into the first free slots, not the first slots: a library
        // loaded at run time joins the ones from the start.
        let mut modules = process.modules.lock();
        let mut free = modules.iter_mut().filter(|m| m.base == 0);
        for lib in libs.iter() {
            if let Some(slot) = free.next() {
                *slot = crate::process::Module {
                    base: lib.base,
                    size: lib.image.size_in_memory,
                    functions_rva: lib.image.functions_rva,
                    functions_size: lib.image.functions_size,
                };
            }
        }
        drop(modules);
        process.images_changed.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
        let mut libraries = process.libraries.lock();
        for lib in libs.iter() {
            libraries.push(crate::process::Loaded {
                name: lib.name.clone(),
                path: lib.path.clone(),
                base: lib.base,
                exports: lib.image.exports.iter().map(|e| crate::pe::Export {
                    name: e.name.clone(),
                    ordinal: e.ordinal,
                    rva: e.rva,
                }).collect(),
                forwarders: lib.image.forwarders.clone(),
            });
        }
    }
    for lib in libs {
        unsafe {
            // Headers first, because a library is entitled to read its
            // own, and then each section where its own header says - read
            // from the file into the process a megabyte at a time.
            // Unless all that was done once for everybody.
            if lib.shared.is_none() && !crate::image::place_sections(&lib.source, &lib.image, lib.base) {
                crate::log_println!("  {} could not be read whole into place", lib.name);
            }

            // Then every address inside it, because it was linked for
            // somewhere else and is now somewhere else again.
            let moved = lib.base.wrapping_sub(lib.image.preferred_base);
            let put_right = || crate::pe::relocations(&lib.source, &lib.image, |rva| {
                // Inside the library, or not at all. The table comes from
                // the file, and an entry past the image's end would be the
                // kernel writing into whatever is placed after it - the
                // next library, now that they sit end to end.
                if rva as u64 + 8 > lib.image.size_in_memory as u64 {
                    return;
                }
                let at = (lib.base + rva as u64) as *mut u64;
                let was = at.read_unaligned();
                at.write_unaligned(was.wrapping_add(moved));
            });
            let fixed = match &lib.shared {
                Some(t) => t.fixed,
                None => put_right().0,
            };

            // A library has imports of its own - usually on kernel32,
            // which the shim provides, and sometimes on another library.
            let mut resolved = 0usize;
            let mut missing = 0usize;
            for imp in lib.image.imports.iter() {
                // Another library first, then the shim. A library may
                // import from a library - `user32` calls into `gdi32`
                // for the one thing that is GDI work behind a user32
                // name - and asking the shim for that found nothing.
                match function_for(libs, true, imp) {
                    Some(address) => {
                        let slot = (lib.base + imp.slot_rva as u64) as *mut u64;
                        slot.write_unaligned(address);
                        resolved += 1;
                    }
                    None => {
                        missing += 1;
                        // Named, not counted - and bound to a trap that
                        // names it again if it is ever called, with the
                        // caller. An unresolved slot used to keep the
                        // file offset the library was built with, so
                        // calling it jumped to a small number that said
                        // nothing about which function was wanted.
                        if let Some(trap) = trap_for(&imp.library, &imp.label()) {
                            let slot = (lib.base + imp.slot_rva as u64) as *mut u64;
                            slot.write_unaligned(trap);
                        }
                        crate::log_println!("    {} wants {}!{} and nothing provides it",
                                               lib.name, imp.library, imp.label());
                    }
                }
            }
            crate::log_println!(
                "  {} placed: {} relocation(s), {} import(s) resolved{}",
                lib.name, fixed, resolved,
                if missing > 0 {
                    alloc::format!(", {} missing", missing)
                } else {
                    alloc::string::String::new()
                });
        }
    }
}

// ---- libraries a running program asks for ---------------------------

/// A function by name in a library this process already has, by the
/// library's name - how a library placed later finds one placed before.
fn held_export(library: &str, name: &str, ordinal: Option<u32>) -> Option<Exported> {
    let process = crate::process::current()?;
    let held = process.libraries.lock();
    let lib = held.iter().find(|l| l.name.eq_ignore_ascii_case(library))?;
    exported(lib.base, &lib.exports, &lib.forwarders, name, ordinal)
}

/// A function the shim provides, by name. The shim is kernel32 and
/// answers only to names, so an import by ordinal never finds anything
/// here.
fn shim_named(name: &str) -> Option<u64> {
    if name.is_empty() {
        return None;
    }
    crate::win32::with(|s| s.find(name)).flatten()
}

/// The bare file name a program asked for: no directory, and the
/// stand-in this system uses for it, if it has one.
fn library_file_name(asked: &str) -> alloc::string::String {
    let bare = asked.rsplit(|c| c == '\\' || c == '/').next().unwrap_or(asked);
    let lower = bare.to_ascii_lowercase();
    let mut name = stand_in_for(&lower).unwrap_or_else(|| alloc::string::String::from(bare));
    if !name.contains('.') {
        name.push_str(".dll");
    }
    name
}

/// Where a library this process already has is based, by name.
pub fn library_named(asked: &str) -> Option<u64> {
    let process = crate::process::current()?;
    let name = library_file_name(asked);
    let held = process.libraries.lock();
    held.iter().find(|l| l.name.eq_ignore_ascii_case(&name)).map(|l| l.base)
}

/// A library a running program asks for by name: the one it already
/// has, or one read from the disk now - with whatever it imports from
/// that the process does not have yet - placed in the library region,
/// relocated, with its own imports resolved and its thread-local storage
/// given to every thread. The program's shim runs the entry points
/// afterwards, from the table this appends to; the kernel only puts the
/// libraries there and says in which order they must start.
pub fn load_library_now(asked: &str) -> Option<u64> {
    if let Some(base) = library_named(asked) {
        return Some(base);
    }
    // By full path: that file, and its imports looked for beside it.
    let _search = asked.contains(['\\', '/']).then(|| crate::dllpath::loading_from(asked));
    let process = crate::process::current()?;
    let name = library_file_name(asked);
    let already: alloc::vec::Vec<alloc::string::String> = {
        let held = process.libraries.lock();
        held.iter().map(|l| l.name.clone()).collect()
    };
    let want = crate::pe::Import {
        library: name.clone(),
        name: alloc::string::String::new(),
        ordinal: None,
        slot_rva: 0,
    };
    let mut room = |span: u64| -> Option<u64> { library_room(span) };
    let mut libs = gather_libraries_with(core::slice::from_ref(&want), &already, &mut room);
    // One of Microsoft's own, out of the Windows that is on the disk, is made
    // for what is under Windows. It is had if everything it asks for is
    // there, and otherwise is not there itself, which is what a program is
    // ready for: Windows as well loads no library that wants a function
    // nobody has. Chromium found `wlanapi.dll` that way, 67 functions short,
    // and was stopped at the first of them.
    if let Some(lib) = libs.iter().find(|l| crate::dllpath::in_system32(&l.path)) {
        let short = lib.image.imports.iter().filter(|i| function_for(&libs, true, i).is_none()).count();
        if short != 0 {
            crate::log_println!("  {}: Windows' own, and {} function(s) it wants are not here - not loaded", lib.path, short);
            return None;
        }
    }
    if !libs.iter_mut().all(map_library) {
        crate::log_println!("  {}: no memory for it", name);
        return None;
    }
    let base = libs.iter().find(|l| l.name.eq_ignore_ascii_case(&name))?.base;
    unsafe { place_libraries(&libs) };

    // Every library this brought in, not only the one asked for. The
    // shim used to run the requested library's entry point and nothing
    // else, so a dependency loaded alongside it - dxgi.dll, for a program
    // that loads d3d11.dll - never had its runtime started at all.
    let order = initialisation_order(&libs);
    let process = crate::process::current_ptr();
    for &i in order.iter() {
        let lib = &libs[i];
        if lib.image.tls_rva != 0 {
            unsafe {
                add_tls_module(process, lib.base, lib.image.tls_rva, &mut crate::memory::GlobalFrames);
            }
        }
    }
    // Placed, moved, bound and given their thread-local storage: all of
    // which the kernel wrote through the program's own pages. Now each
    // section is what its header says and no more - code that cannot be
    // written, data that cannot be run - as the program's own are, and
    // every core is told.
    if let Some(p) = crate::process::current() {
        for lib in libs.iter() {
            for (from, to, protect) in section_protections(lib.base, &lib.image) {
                if let Err(code) = crate::vm::protect(p, from, to - from, protect) {
                    crate::log_println!("  {}: its pages from {:#x} could not be protected ({})", lib.name, from, code);
                }
            }
        }
    }
    unsafe { tell_the_shim(&libs, &order) };
    Some(base)
}

/// The pages of an image's headers and of each of its sections, with the
/// protection its section header asks for, as `VirtualProtect` names
/// them. None for an image whose sections do not start on pages of
/// their own: two with different wants would share one.
fn section_protections(base: u64, image: &crate::pe::Image) -> alloc::vec::Vec<(u64, u64, u32)> {
    use crate::vad::{PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READONLY, PAGE_READWRITE};
    let mut all = alloc::vec::Vec::new();
    if image.section_alignment < 0x1000 || image.sections.iter().any(|s| s.rva & 0xFFF != 0) {
        return all;
    }
    all.push((base, base + (image.headers_size as u64).next_multiple_of(0x1000), PAGE_READONLY));
    for sec in image.sections.iter() {
        let from = base + sec.rva as u64;
        let to = (from + sec.virtual_size.max(sec.file_size) as u64).next_multiple_of(0x1000);
        if to == from || to > base + (image.size_in_memory as u64).next_multiple_of(0x1000) {
            continue;
        }
        let protect = match (sec.executable(), sec.writable()) {
            (true, true) => PAGE_EXECUTE_READWRITE,
            (true, false) => PAGE_EXECUTE_READ,
            (false, true) => PAGE_READWRITE,
            (false, false) => PAGE_READONLY,
        };
        all.push((from, to, protect));
    }
    all
}

/// A run of the library region for a library loaded at run time, mapped
/// and zeroed. Claimed before it is mapped, so two threads loading at
/// once get different runs.
fn library_room(span: u64) -> Option<u64> {
    let process = crate::process::current()?;
    let mut used = process.dll_used.load(core::sync::atomic::Ordering::Relaxed);
    loop {
        let end = used.checked_add(span)?;
        if end > PE_DLL_WINDOW {
            return None;
        }
        match process.dll_used.compare_exchange(
            used,
            end,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return Some(PE_DLLS + used),
            Err(now) => used = now,
        }
    }
}

/// The order a set of libraries has to be started in: every library
/// after the ones it imports from, as indices into `libs`.
///
/// Only imports among `libs` count. A library this one imports from that
/// was placed earlier has started already, and one that is not here at
/// all was never found, which was reported when it was looked for.
///
/// Two libraries that import from each other have no right order, and
/// Windows does not pretend otherwise: the one reached first starts
/// second. That is what stopping at a library already being visited
/// does here.
pub fn initialisation_order(libs: &[Library]) -> alloc::vec::Vec<usize> {
    const UNSEEN: u8 = 0;
    const VISITING: u8 = 1;
    const DONE: u8 = 2;

    fn visit(i: usize, libs: &[Library], state: &mut [u8], order: &mut alloc::vec::Vec<usize>) {
        if state[i] != UNSEEN {
            return;
        }
        state[i] = VISITING;
        for imp in libs[i].image.imports.iter() {
            let lower = imp.library.to_ascii_lowercase();
            let wanted = stand_in_for(&lower).unwrap_or_else(|| imp.library.clone());
            if let Some(j) = libs.iter().position(|l| l.name.eq_ignore_ascii_case(&wanted)) {
                visit(j, libs, state, order);
            }
        }
        state[i] = DONE;
        order.push(i);
    }

    let mut state = alloc::vec![UNSEEN; libs.len()];
    let mut order = alloc::vec::Vec::with_capacity(libs.len());
    for i in 0..libs.len() {
        visit(i, libs, &mut state, &mut order);
    }
    order
}

/// How many libraries the shim's table holds: how many may be placed at
/// once, since the shim empties it each time it has started what is
/// there. Two places know this number - here and `MAX_LIBRARIES` in
/// userland/kernel32 - and there is no third to check them against.
const SHIM_LIBRARIES: usize = 256;

/// Appends libraries to the shim's table of what to start, in `order`.
/// Returns how many have an entry point.
///
/// Every library goes in, not only those with a `DllMain`: one without
/// may still have thread-local callbacks, and the shim finds those from
/// the library's base.
///
/// # Safety
/// The process's tables must be active, with the shim in them.
unsafe fn tell_the_shim(libs: &[Library], order: &[usize]) -> usize {
    let (Some(table), Some(count)) = (
        crate::win32::with(|s| s.find("DLL_TABLE")).flatten(),
        crate::win32::with(|s| s.find("DLL_COUNT")).flatten(),
    ) else {
        return 0;
    };
    // Under the process's library lock, so that two threads loading at
    // once append one after the other rather than into the same entry.
    let process = crate::process::current();
    let _held = process.map(|p| p.libraries.lock());
    let mut n = unsafe { (count as *const u64).read_unaligned() } as usize;
    let mut with_entry = 0usize;
    for &i in order {
        let lib = &libs[i];
        if n >= SHIM_LIBRARIES {
            crate::serial_println!("  the shim's table is full - {} will not be started", lib.name);
            continue;
        }
        // A library need not have an entry point at all, and zero means
        // "nothing to call" rather than "call address zero".
        let entry = if lib.image.entry_rva == 0 {
            0
        } else {
            lib.base + lib.image.entry_rva as u64
        };
        if entry != 0 {
            with_entry += 1;
        }
        unsafe {
            let slot = (table + (n * 16) as u64) as *mut u64;
            slot.write_unaligned(lib.base);
            slot.add(1).write_unaligned(entry);
        }
        n += 1;
    }
    unsafe { (count as *mut u64).write_unaligned(n as u64) };
    with_entry
}

/// `GetProcAddress`: a function in the library based at `base`, by name,
/// or by number where the name is empty. One that is another library's
/// loads that library, if it is not here; the shim starts it.
pub fn export_address(base: u64, name: &str, ordinal: Option<u32>) -> Option<u64> {
    let process = crate::process::current()?;
    let found = {
        let held = process.libraries.lock();
        let lib = held.iter().find(|l| l.base == base)?;
        exported(lib.base, &lib.exports, &lib.forwarders, name, ordinal)?
    };
    let mut target = match found {
        Exported::At(address) => return Some(address),
        Exported::Elsewhere(target) => target,
    };
    for _ in 0..MOST_FORWARDS {
        let wanted = forwarded(&target)?;
        if is_the_shims(&wanted.library.to_ascii_lowercase()) {
            return shim_named(&wanted.name);
        }
        load_library_now(&wanted.library)?;
        match held_export(&library_file_name(&wanted.library), &wanted.name, wanted.ordinal.map(u32::from))? {
            Exported::At(address) => return Some(address),
            Exported::Elsewhere(next) => target = next,
        }
    }
    None
}

// ---- threads a program creates ---------------------------------------

/// What a newly spawned thread needs to know to reach ring 3.
///
/// Leaked on purpose. It is read once, by the thread it belongs to,
/// which has not started when it is written - so there is nobody to own
/// it and no moment at which freeing it would be safe without a handshake
/// that would cost more than the bytes.
struct ThreadStart {
    process: *mut crate::process::Process,
    entry: u64,
    arg: u64,
    stack_top: u64,
    /// Which slot this thread was given, so it can be given back.
    slot: u64,
    /// Its own thread block, in that slot.
    teb: u64,
    /// What a handle to it names.
    strand: alloc::sync::Arc<crate::life::Strand>,
}

/// Where a thread created by a program begins, on the kernel side.
///
/// A fresh thread does not come back through `yield_now`, so nothing has
/// set its page tables up for it - `install` ran before the switch, when
/// this thread had no process attached, and put the kernel's tables in
/// place. Attaching the process and activating its tables is therefore
/// this function's first job, exactly as it is for the main thread.
extern "C" fn user_thread_start() -> ! {
    let start = crate::thread::start_arg() as *mut ThreadStart;
    // Taken back, so the description is finished with. It was leaked, one
    // per thread for the life of the process.
    let ThreadStart { process, entry, arg, stack_top, slot, teb, strand } =
        *unsafe { alloc::boxed::Box::from_raw(start) };
    strand.placed(crate::thread::current_handle());

    unsafe {
        crate::process::become_current(process);
        crate::thread::attach_process(process);
        crate::gdt::set_privilege_stack(crate::thread::landing_stack_top());
        crate::percpu::set_syscall_stack(crate::thread::landing_stack_top());
        (*process).space.activate();

        // Its own block, recorded on the kernel's thread so that every
        // switch back here puts this block behind GS rather than the main
        // thread's - which is what every thread got before, and why two
        // threads' TLS slots were one set of slots.
        crate::thread::set_teb(teb);
        name_thread_in_block(teb);

        // Created suspended: held here, before its first instruction,
        // until it is resumed - which is what lets a creator fill in
        // what the thread will read before it can read it. And not at
        // all if its process ended meanwhile.
        //
        // Here, attached to its process so a report can find it, and
        // *before* GS is arranged for ring 3 below. Parking sleeps, and
        // sleeping lets other kernel threads run on this core - which
        // read this core's block through the active GS base. With the
        // program's block there instead, the next of them to ask for
        // its system call stack got the program's stack, and the kernel
        // went on running on it under its own page tables.
        //
        let frame = first_registers(entry, stack_top, arg);
        crate::thread::park_while_suspended();
        // A thread terminated before its first instruction runs none, and
        // still has the exit code it was given.
        if let Some(code) = crate::thread::told_to_end() {
            crate::thread::set_status(crate::thread::current_handle(), code as u64);
        }
        if !crate::thread::leaving() {
            // Interrupts off until the descent, for the reason given in
            // `run_prepared`: this thread starts with them on.
            x86_64::instructions::interrupts::disable();
            x86_64::registers::model_specific::GsBase::write(VirtAddr::new(teb));
            x86_64::registers::model_specific::KernelGsBase::write(
                VirtAddr::new(crate::percpu::block_address()),
            );
            crate::trace!(Enter, (*frame).rip, (*frame).rsp, (*process).id);
            enter_frame(frame, crate::syscall::return_slot());
        }
    }

    // Before it is out of the process, which is where the time goes.
    let (code, spent) = unsafe { left(&*process) };

    // Back from ring 3, by this thread's own exit, by a fault, or
    // because the process ended. Out of the process first, the way the
    // main thread leaves in `run_prepared`: the kernel's tables loaded
    // and the thread claiming no process. Until then this core is still
    // running on the process's page tables - and the thread that frees
    // them is waiting only for the bit below, so clearing it first
    // would let them be freed out from under this core while it still
    // had them loaded.
    unsafe {
        crate::process::become_current(core::ptr::null_mut());
        crate::thread::detach_process();
        x86_64::registers::model_specific::KernelGsBase::write(
            VirtAddr::new(crate::percpu::block_address()),
        );
        if let Some(kernel) = crate::process::kernel_loaded() {
            AddressSpace::restore(kernel);
        }
    }
    // The slot is nobody's now, so the next thread can have it - which
    // is the whole difference between a limit on threads at once and a
    // limit on threads ever.
    unsafe {
        // Asked before: the process may be freed as soon as the bit is off.
        let fewer = (*process).fewer();
        // Not where everything of it is going.
        if !(*process).ending.load(core::sync::atomic::Ordering::Acquire) {
            (*process).signals.thread_over(&*process, strand.tid());
        }
        (*process).threads_used.give_back(slot);
        crate::thread::wake(fewer);
    }

    // The process is not over - another thread may still be running it -
    // so only this thread finishes. Whoever waits for it finds everything
    // above done.
    strand.end(code, spent);
    drop(strand);
    crate::thread::finish()
}

/// A thread's first registers, in a trap frame at the top of its landing
/// stack, the one every later way into the kernel builds
/// (`interrupts::Frame`). It descends from that frame, so a thread held
/// before its first instruction is a stopped thread like any other:
/// `GetThreadContext` reads where it will start, and `SetThreadContext`
/// changes it. Every other register is zero: nothing the kernel was
/// holding goes down.
fn first_registers(entry: u64, stack: u64, arg: u64) -> *mut crate::interrupts::Frame {
    let frame = crate::interrupts::frame_on(crate::thread::landing_stack_top());
    unsafe {
        frame.write(crate::interrupts::Frame {
            r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0,
            rbp: 0, rdi: arg, rsi: 0, rdx: 0, rcx: 0, rbx: 0, rax: 0,
            error: 0,
            rip: entry,
            cs: USER_CS,
            rflags: 0x202,
            rsp: stack,
            ss: USER_SS,
        });
    }
    crate::thread::came_from_user(frame);
    frame
}

/// The running thread has left its program for good: its exit code, which
/// is the program's where the program is over, and the cycles it ran.
fn left(process: &crate::process::Process) -> (u32, u64) {
    use core::sync::atomic::Ordering;
    let me = crate::thread::current_handle();
    let code = match process.exited.load(Ordering::Acquire) {
        u64::MAX => crate::thread::status(me),
        code => code,
    };
    process.left_with.store(code, Ordering::Release);
    (code as u32, crate::thread::ran(me).unwrap_or(0))
}

/// Creates a thread in the running process. Returns what a handle to it
/// is to name.
///
/// `stack` is how many bytes of stack it asked for, zero meaning what
/// the program's image says - the same default Windows applies.
/// `suspended` starts it with a suspend count of one, so it runs nothing
/// of the program's until it is resumed.
///
/// # Safety
/// Called from a system call, with a process current.
pub unsafe fn spawn_thread(entry: u64, arg: u64, stack: u64, suspended: bool,
                           core: Option<usize>)
    -> Option<alloc::sync::Arc<crate::life::Strand>>
{
    let process = crate::process::current_ptr();
    if process.is_null() {
        return None;
    }
    let p = unsafe { &*process };

    // The entry has to be inside the program, or this is a request to
    // run whatever happens to be at an address the program chose.
    if !readable(entry, 1) {
        crate::serial_println!("  a thread was asked to start at {:#x}, which is not mapped", entry);
        return None;
    }

    // One bit per slot, claimed and given back, rather than a count
    // that only ever rose. Bit zero is the main thread's.
    let Some(slot) = p.threads_used.claim() else {
        crate::serial_println!("  no thread slots left - {} at once is the limit", PE_MAX_THREADS);
        return None;
    };

    let wanted = if stack == 0 { p.stack_reserve } else { stack };
    let Some((teb, top)) = (unsafe {
        lay_out_thread(process, slot, wanted, &mut crate::memory::GlobalFrames)
    }) else {
        crate::serial_println!("  no memory for a thread's stack and blocks");
        p.threads_used.give_back(slot);
        return None;
    };

    // Entered as though called, like the main thread: rsp eight past a
    // sixteen-byte boundary at the first instruction, with the shadow
    // space a caller leaves above it.
    let rsp = ((top - 64) & !0xF) - 8;

    let strand = crate::life::Strand::new(p.body.clone());
    let start = alloc::boxed::Box::leak(alloc::boxed::Box::new(ThreadStart {
        process,
        entry,
        arg,
        stack_top: rsp,
        slot,
        teb,
        strand: strand.clone(),
    }));

    // On the core the program asked for, if it asked and that core can
    // take a thread; otherwise on the core with the fewest program
    // threads. A thread lives where it starts - nothing migrates - so
    // where it starts is where its share of the machine is decided:
    // beside its creator, a game's every thread shared one core.
    let cpu = match core {
        Some(cpu) if cpu < crate::percpu::MAX_CPUS && crate::thread::has_list(cpu) => cpu,
        _ => crate::thread::quietest_core(),
    };
    let which = crate::thread::spawn_held_on(
        cpu,
        "program thread",
        user_thread_start,
        start as *mut ThreadStart as u64,
        suspended,
    );
    if which.is_none() {
        // Every slot on this core holds a live thread. Nothing will ever
        // run the description or give the slot back, so both go now,
        // and the caller is told no - not handed a thread that never
        // runs, which a waiter would take for one that had finished.
        crate::serial_println!("  no room for another thread on core {} - {} at once", cpu,
                               crate::thread::PER_CORE);
        drop(unsafe { alloc::boxed::Box::from_raw(start) });
        p.threads_used.give_back(slot);
        return None;
    }
    // Its process, now: the program has its handle as soon as this call
    // returns, and may suspend it before it has ever run.
    crate::thread::set_process(which, process);
    strand.placed(which);
    // Created suspended, it was placed with its count already at one -
    // before any core could schedule it, which on another core a suspend
    // from here afterwards could not promise.
    crate::serial_println!("  thread {} starts at {:#x} in slot {} ({} KiB of stack)",
                           which, entry, slot,
                           (top - (teb_read(teb, teb::STACK_LIMIT))) / 1024);
    Some(strand)
}

// ---- thread slots and implicit thread-local storage --------------------

/// One module's implicit thread-local storage: what every thread's copy
/// of it starts as.
#[derive(Clone, Copy)]
pub struct TlsTemplate {
    /// Where the initial bytes are, in the module, already relocated.
    start: u64,
    /// How many of them there are, and how many zeroes follow.
    raw: u64,
    zero_fill: u64,
    /// What each copy has to be aligned to.
    align: u64,
}

/// What every thread slot of a process has mapped, and the thread-local
/// storage its modules ask for.
///
/// The extents are kept rather than looked up because a slot keeps its
/// pages from one thread to the next: a thread that ends leaves its
/// stack and blocks mapped, and the next thread in the slot reuses
/// them, mapping more only if it needs more.
pub struct ThreadSlots {
    /// Modules with implicit thread-local storage, by their index.
    templates: alloc::vec::Vec<TlsTemplate>,
    /// Each slot that has ever been used.
    of: alloc::vec::Vec<Extent>,
}

/// What of one slot is mapped.
#[derive(Clone, Copy, Default)]
struct Extent {
    /// How far from its start: the thread block, the TLS arrays and the
    /// blocks.
    area: u64,
    /// How much of its block area the current thread uses.
    blocks: u64,
    /// How much stack below its stack top.
    stack: u64,
}

impl ThreadSlots {
    pub const fn new() -> Self {
        Self {
            templates: alloc::vec::Vec::new(),
            of: alloc::vec::Vec::new(),
        }
    }

    /// Makes a place to keep what `slot` has. False without the memory.
    fn know(&mut self, slot: usize) -> bool {
        let more = (slot + 1).saturating_sub(self.of.len());
        if self.of.try_reserve(more).is_err() {
            return false;
        }
        // At most PE_MAX_THREADS, and asked for above.
        self.of.resize(self.of.len() + more, Extent::default());
        true
    }

    /// Makes sure a slot's area is mapped as far as `upto`, from its start.
    unsafe fn reach<F>(
        &mut self,
        process: *mut crate::process::Process,
        slot: usize,
        upto: u64,
        frames: &mut F,
    ) -> bool
    where
        F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
    {
        let want = upto.next_multiple_of(0x1000);
        let have = self.of[slot].area;
        if want <= have {
            return true;
        }
        let base = slot_base(slot as u64);
        if !unsafe { map_fresh(process, base + have, base + want, data_flags(), frames) } {
            return false;
        }
        self.of[slot].area = want;
        true
    }

    /// Gives the thread in `slot` its own copy of module `index`'s
    /// storage, and points its array's entry at it.
    unsafe fn place_block<F>(
        &mut self,
        process: *mut crate::process::Process,
        slot: usize,
        index: usize,
        frames: &mut F,
    ) -> bool
    where
        F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
    {
        let t = self.templates[index];
        let base = slot_base(slot as u64);
        let offset = (SLOT_TLS_BLOCKS + self.of[slot].blocks).next_multiple_of(t.align);
        // At least one byte, so that two modules never share an address:
        // a module whose storage is empty still has a block to point at.
        let size = (t.raw + t.zero_fill).max(1);
        let end = offset + size;
        if end > SLOT_TLS_END {
            crate::serial_println!("  thread-local storage for slot {} would pass {:#x} bytes",
                                   slot, SLOT_TLS_END);
            return false;
        }
        if !unsafe { self.reach(process, slot, end, frames) } {
            return false;
        }
        let at = base + offset;
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, size as usize);
            core::ptr::copy_nonoverlapping(t.start as *const u8, at as *mut u8, t.raw as usize);
            ((base + SLOT_TLS_ARRAY + index as u64 * 8) as *mut u64).write(at);
        }
        self.of[slot].blocks = end - SLOT_TLS_BLOCKS;
        true
    }
}

/// Where thread slot `slot` begins.
pub const fn slot_base(slot: u64) -> u64 {
    PE_THREADS + slot * PE_THREAD_SLOT
}

/// Data: readable, writable, never executed.
fn data_flags() -> PageTableFlags {
    PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
}

/// One word of a thread block.
fn teb_read(teb: u64, field: u64) -> u64 {
    unsafe { ((teb + field) as *const u64).read() }
}

fn teb_write(teb: u64, field: u64, value: u64) {
    unsafe { ((teb + field) as *mut u64).write(value) }
}

/// Writes the running thread's id into its block: ClientId's thread
/// half, which is where `GetCurrentThreadId` reads it. One higher than the
/// thread's handle, so that zero names nobody; and the handle rather than
/// the slot, which another thread has after this one, on every core.
///
/// # Safety
/// The block must be mapped in the active tables.
unsafe fn name_thread_in_block(teb: u64) {
    teb_write(teb, teb::CLIENT_THREAD, crate::thread::current_handle().as_u64() + 1);
}

/// Maps fresh, zeroed pages over `[start, end)` in a process, leaving any
/// page already mapped as it is.
///
/// Zeroed through the physical map rather than through the new mapping,
/// so it does not matter which tables are active - only that the frame
/// never reaches the process holding what it held before.
///
/// # Safety
/// `process` must be live, and the range inside its user slot.
unsafe fn map_fresh<F>(
    process: *mut crate::process::Process,
    start: u64,
    end: u64,
    flags: PageTableFlags,
    frames: &mut F,
) -> bool
where
    F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
{
    use x86_64::structures::paging::mapper::MapToError;
    let mut m = unsafe { (*process).space.mapper() };
    let mut at = start & !0xFFF;
    while at < end {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
        let Some(frame) = frames.allocate_frame() else { return false };
        unsafe {
            core::ptr::write_bytes(
                (crate::memory::phys_offset() + frame.start_address().as_u64()).as_mut_ptr::<u8>(),
                0,
                0x1000,
            );
        }
        match unsafe {
            m.map_to_with_table_flags(page, frame, flags, AddressSpace::parent_flags(), frames)
        } {
            Ok(f) => f.flush(),
            // There already, which is fine: the frame goes back.
            Err(MapToError::PageAlreadyMapped(_)) => unsafe { frames.deallocate_frame(frame) },
            // Anything else is a hole the kernel would later write into
            // and fault on in ring 0, so it is a failure now.
            Err(_) => {
                unsafe { frames.deallocate_frame(frame) };
                return false;
            }
        }
        at += 0x1000;
    }
    true
}

/// Maps a program's tables of events, semaphores and mutexes, and keeps
/// where they are in the kernel's own view of memory: another program's
/// thread reads them there.
///
/// # Safety
/// `process` is a live process of ours that has not run.
unsafe fn map_signals<F>(process: *mut crate::process::Process, frames: &mut F) -> bool
where
    F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
{
    let end = PE_SIGNALS + crate::signals::TABLES_SIZE;
    if !unsafe { map_fresh(process, PE_SIGNALS, end, data_flags(), frames) } {
        return false;
    }
    let m = unsafe { (*process).space.mapper() };
    let pages: Option<alloc::vec::Vec<u64>> = (PE_SIGNALS..end).step_by(0x1000)
        .map(|at| {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
            let frame = m.translate_page(page).ok()?;
            Some((crate::memory::phys_offset() + frame.start_address().as_u64()).as_u64())
        })
        .collect();
    let Some(pages) = pages else { return false };
    unsafe { (*process).signals = crate::signals::Tables::at(pages) };
    true
}

/// Gives a module's implicit thread-local storage an index, writes the
/// index where the module reads it, and gives every thread that exists a
/// block of it. Returns the index.
///
/// The directory is read from the module as it sits in memory, because
/// its addresses are absolute and were relocated with everything else.
/// What the module asks for is checked before it is followed: a
/// template outside what the process has mapped is refused rather than
/// copied, since copying it would be the kernel reading wherever the
/// file said.
///
/// # Safety
/// The process's tables must be active and the module placed.
pub unsafe fn add_tls_module<F>(
    process: *mut crate::process::Process,
    base: u64,
    tls_rva: u32,
    frames: &mut F,
) -> Option<usize>
where
    F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
{
    let dir = base + tls_rva as u64;
    if !readable(dir, 40) {
        return None;
    }
    let (start, end, index_at, zero_fill, characteristics) = unsafe {
        let d = dir as *const u64;
        (
            d.read_unaligned(),
            d.add(1).read_unaligned(),
            d.add(2).read_unaligned(),
            ((dir + 32) as *const u32).read_unaligned() as u64,
            ((dir + 36) as *const u32).read_unaligned(),
        )
    };
    let raw = end.checked_sub(start)?;
    if raw + zero_fill > SLOT_TLS_END - SLOT_TLS_BLOCKS || (raw > 0 && !readable(start, raw)) {
        crate::serial_println!("  a thread-local directory at {:#x} asks for what is not there", dir);
        return None;
    }
    // The section-alignment field of the characteristics: a power of two
    // in bits 20-23, as in a section header. Sixteen at least, which is
    // what anything holding a vector wants and costs nothing here.
    let align = match (characteristics >> 20) & 0xF {
        0 => 16,
        n => (1u64 << (n - 1)).max(16),
    };

    let p = unsafe { &*process };
    let mut slots = p.thread_slots.lock();
    if slots.templates.len() >= MAX_TLS_MODULES {
        crate::serial_println!("  more than {} modules with thread-local storage", MAX_TLS_MODULES);
        return None;
    }
    let index = slots.templates.len();
    slots.templates.push(TlsTemplate { start, raw, zero_fill, align });

    // Where the module looks for its index. Zero is a module that never
    // asks, which is legal.
    if index_at != 0 {
        if !writable(index_at, 4) {
            crate::serial_println!("  a module's TLS index at {:#x} cannot be written", index_at);
        } else {
            unsafe { (index_at as *mut u32).write_unaligned(index as u32) };
        }
    }

    // Every thread that is running gets its block now - the thing Windows
    // only started doing for libraries loaded late in Vista, and the
    // thing a library loaded after its program started threads needs.
    // A slot being laid out at this moment is laid out again in full
    // under this lock, so it cannot come out without this block.
    for slot in 0..slots.of.len() {
        if p.threads_used.taken(slot as u64) && slots.of[slot].area >= SLOT_TLS_BLOCKS {
            unsafe { slots.place_block(process, slot, index, frames) };
        }
    }
    Some(index)
}

/// Lays thread slot `slot` out for a thread about to start in it: a
/// fresh thread block, a copy of every module's thread-local storage, and
/// `stack` bytes of stack. Returns the thread block and the stack's top.
///
/// The stack is mapped in full rather than grown on demand, which costs
/// memory for stacks a thread never deepens and is what makes a stack
/// probe never fault. It is zeroed each time: a slot's last thread left
/// its frames there.
///
/// # Safety
/// The process's tables must be active; `slot` must be claimed by the
/// caller and not running.
pub unsafe fn lay_out_thread<F>(
    process: *mut crate::process::Process,
    slot: u64,
    stack: u64,
    frames: &mut F,
) -> Option<(u64, u64)>
where
    F: FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>,
{
    let p = unsafe { &*process };
    let k = slot as usize;
    let base = slot_base(slot);
    let mut slots = p.thread_slots.lock();

    if !slots.know(k) {
        return None;
    }
    // The block, the expansion slots and the array, always.
    if !unsafe { slots.reach(process, k, SLOT_TLS_BLOCKS, frames) } {
        return None;
    }
    // Whatever the slot's last thread left in them is not this thread's.
    let used = (SLOT_TLS_BLOCKS + slots.of[k].blocks).min(slots.of[k].area);
    unsafe { core::ptr::write_bytes(base as *mut u8, 0, used as usize) };
    slots.of[k].blocks = 0;
    for index in 0..slots.templates.len() {
        if !unsafe { slots.place_block(process, k, index, frames) } {
            return None;
        }
    }

    // The stack, from the top of the slot down.
    let stack = match stack {
        0 => PE_STACK_DEFAULT,
        n => n,
    }
    .clamp(PE_STACK_LEAST, PE_STACK_MOST)
    .next_multiple_of(0x1_0000);
    let top = base + SLOT_STACK_TOP;
    let floor = top - stack;
    let have = slots.of[k].stack;
    if have < stack {
        if !unsafe { map_fresh(process, floor, top - have, data_flags(), frames) } {
            return None;
        }
        slots.of[k].stack = stack;
    }
    unsafe { core::ptr::write_bytes(floor as *mut u8, 0, stack as usize) };
    drop(slots);

    // The block itself. Only fields something reads; zero is a valid
    // value for every other one.
    let teb = base + SLOT_TEB;
    teb_write(teb, teb::STACK_BASE, top);
    teb_write(teb, teb::STACK_LIMIT, floor);
    teb_write(teb, teb::SELF, teb);
    // The process half of ClientId, which is what `GetCurrentProcessId`
    // reads. The thread's half it writes itself (`name_thread_in_block`).
    teb_write(teb, teb::CLIENT_PROCESS, unsafe { &*process }.body.pid as u64);
    teb_write(teb, teb::TLS_POINTER, base + SLOT_TLS_ARRAY);
    teb_write(teb, teb::PEB, PE_PEB);
    teb_write(teb, teb::DEALLOCATION_STACK, floor);
    // Windows allocates the expansion slots the first time a thread uses
    // an index past sixty-four. Here they are part of the slot from the
    // start, which a program cannot tell apart and which means setting a
    // value never has to allocate - from a thread that may be holding
    // the very lock an allocator would want.
    teb_write(teb, teb::TLS_EXPANSION, base + SLOT_TLS_EXPANSION);
    // Where the shim keeps this thread's fibre-local values. On Windows
    // the field points at the system's own structure, which nothing
    // outside the system reads; here it points at a page of values.
    teb_write(teb, teb::FLS_DATA, base + SLOT_FLS);
    Some((teb, top))
}

// ---- starting a program from ring 3 ----------------------------------

/// Where a newly created process begins, on the kernel side.
extern "C" fn process_runner() -> ! {
    let process = crate::thread::start_arg();
    let status = unsafe { run_prepared(process) };
    crate::log_println!("  a program started by another finished with {:?}", status);
    // Before `finish`, which is what a waiter watches: a waiter that saw
    // the thread end and then read the status would race the write.
    crate::thread::set_status(
        crate::thread::current_handle(),
        status.unwrap_or(u64::MAX),
    );
    unsafe { release(process, &mut crate::memory::GlobalFrames) };
    crate::thread::finish()
}

/// A program that has been started: the kernel's thread for it, and what
/// handles to it and to its first thread are to name.
pub struct Started {
    pub thread: crate::thread::Handle,
    pub body: alloc::sync::Arc<crate::life::Body>,
    pub strand: alloc::sync::Arc<crate::life::Strand>,
}

/// Loads a program by name and starts it in a process of its own.
///
/// This is the call that turns a program loader into an operating
/// system. Everything it needs has existed for a while - laying out a
/// PE, resolving its imports, placing its libraries, running it in ring
/// 3 - but only the kernel's own startup could ask for it, so the set of
/// programs that could ever run was the set compiled into the check
/// list. A program that can start another program is the difference
/// between demonstrating a capability and having one.
///
/// It became possible when the frame allocator stopped being a local in
/// `main`: laying out a process needs frames, and until there was a way
/// to reach them from a system call there was no way to do this at all.
///
/// Returns which kernel thread is running it, which is what the caller
/// waits on - the same handle `spawn_thread` gives, because from the
/// caller's side waiting for a thread and waiting for a program are the
/// same act.
///
/// # Safety
/// Called from a system call, with the caller's tables active.
pub unsafe fn spawn_process(name: &str, command_line: &str) -> Option<crate::thread::Handle> {
    let start = crate::start::Start::with_line(command_line);
    unsafe { spawn_process_on(name, start, crate::process::current(), Default::default(), crate::thread::another_core()) }
        .ok()
        .map(|started| started.thread)
}

/// Starts a program on this core rather than another - for the shell's
/// autorun, whose programs ran on this core on the shell's own thread
/// before the shell learned to watch them from beside them, and whose
/// timing (a frame rate, a pacing figure) was measured that way.
///
/// # Safety
/// As `spawn_process`.
pub unsafe fn spawn_process_here(name: &str, command_line: &str)
    -> Option<crate::thread::Handle>
{
    let start = crate::start::Start::with_line(command_line);
    unsafe { spawn_process_on(name, start, crate::process::current(), Default::default(), None) }.ok().map(|started| started.thread)
}

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_BAD_EXE_FORMAT: u32 = 193;

/// The two above, and `start::create`: on `core`, or on this one if none
/// is named. What was wrong, as Windows numbers it, when it cannot.
///
/// `parent` is the program it is to be a child of, and `given` what it is
/// to have of that one's handles.
///
/// # Safety
/// As `spawn_process`.
pub unsafe fn spawn_process_on(
    name: &str,
    start: crate::start::Start,
    parent: Option<&crate::process::Process>,
    given: crate::start::Given,
    core: Option<usize>,
) -> Result<Started, u32> {
    // Opened, not read: a Windows program is read where it lies, like
    // its libraries. Only an ELF program, which comes from Muninn's own
    // volume and is small, is still read whole.
    let source = crate::image::Source::open(name).ok_or_else(|| {
        // A directory is there, and is not a program.
        if crate::vfs::stat(name) == Some(true) { ERROR_ACCESS_DENIED } else { ERROR_FILE_NOT_FOUND }
    })?;
    given.check(parent)?;
    // Its libraries are looked for beside it first.
    let _search = crate::dllpath::laying_out(name);

    // Which loader, decided by what the file actually is rather than by
    // its name. A program asking to run something is not required to
    // know which format it is in, and the extension is not evidence.
    let mut magic = [0u8; 4];
    let elf = crate::pe::Bytes::read(&source, 0, &mut magic) && crate::elf::looks_like_elf(&magic);
    let process = if elf {
        drop(source);
        let bytes = crate::vfs::read(name).ok_or(ERROR_FILE_NOT_FOUND)?;
        let image = crate::elf::parse(&bytes).map_err(|_| ERROR_BAD_EXE_FORMAT)?;
        prepare_elf(
            crate::memory::phys_offset(),
            &mut crate::memory::GlobalFrames,
            &image,
            &bytes,
        )
        .ok_or(crate::start::NO_MEMORY)?
    } else {
        if !crate::win32::load() {
            crate::serial_println!("  no shim loaded - a PE cannot be started");
            return Err(ERROR_FILE_NOT_FOUND);
        }
        let image = crate::pe::parse(&source).map_err(|_| ERROR_BAD_EXE_FORMAT)?;
        if image.is_dll {
            crate::serial_println!("  {} is a library, not a program", name);
            return Err(ERROR_BAD_EXE_FORMAT);
        }
        // What its manifest says of libraries of its own, before any of
        // them is looked for.
        if let Some(manifest) = manifest_of(&source, &image) {
            crate::dllpath::private(crate::dllpath::private_files(name, &manifest));
        }
        prepare_pe(
            crate::memory::phys_offset(),
            &mut crate::memory::GlobalFrames,
            &image,
            &source,
        )
        .ok_or(crate::start::NO_MEMORY)?
    };
    unsafe {
        let p = process as *mut crate::process::Process;
        (*p).body.set_image(rooted(name));
        (*p).command_line = alloc::string::String::from_utf16_lossy(&start.line);
        (*p).start = start;
        if (*p).teb != 0 && !map_start(p) {
            crate::serial_println!("  no memory for what {} is started with", name);
            release(process, &mut crate::memory::GlobalFrames);
            return Err(crate::start::NO_MEMORY);
        }
    }

    unsafe {
        let p = process as *mut crate::process::Process;
        crate::dllpath::adopt((*p).id, name);
        if let Err(code) = crate::job::put_in_with_parent(&given.jobs, &(*p).body, parent) {
            release(process, &mut crate::memory::GlobalFrames);
            return Err(code);
        }
        [(*p).std_in, (*p).std_out, (*p).std_err] = given.hand_over(parent, &*p);
        if let Some(parent) = parent {
            (&*p).body.parent.store(parent.body.pid, core::sync::atomic::Ordering::Relaxed);
            // Kept from the network with whichever of the two is: neither
            // the one that asks nor the one it names is a way out.
            (*p).offline |= parent.offline;
        }
        // Now, and not by its first thread: whoever started it may read
        // all of this before that has run.
        if (*p).teb != 0 {
            borrow_space(p, || write_start(p));
            (*p).start_written.store(true, core::sync::atomic::Ordering::Release);
        }
    }
    // A child goes on another core when there is one.
    //
    // This was tried once before and reverted. Running there was never
    // the problem - the program printed, survived its system calls and
    // exited on a core that had never run ring 3. What broke was the
    // parent waiting for it: a thread was named by a slot, and a slot
    // names a different thread on every core, so the parent joined
    // whatever sat at that index on its own core, found it finished, and
    // returned while its child was still printing.
    //
    // A handle now carries the core with the slot, so there is no longer
    // a bare number to use in the wrong place.
    let (body, strand, role) = unsafe {
        let p = &*(process as *const crate::process::Process);
        (p.body.clone(), p.strand.clone(), p.command_line.clone())
    };
    let cpu = core.unwrap_or_else(crate::thread::which_core);
    let which = crate::thread::spawn_held_on(cpu, "program", process_runner, process, given.suspended);
    if which.is_none() {
        // No thread to run it on. Released rather than leaked, and said
        // no to - a handle that names nothing reads as a program that
        // finished at once with nothing to say.
        crate::serial_println!("  no room for a thread to run {} on", name);
        unsafe { release(process, &mut crate::memory::GlobalFrames) };
        return Err(crate::start::NO_MEMORY);
    }
    strand.placed(which);
    // What a program of many processes calls this one.
    let role = role.split(' ').filter(|w| w.starts_with("--type=") || w.starts_with("--utility-sub-type=")).fold(
        alloc::string::String::new(), |a, w| a + " " + w);
    crate::serial_println!("  started {}{} as thread {}", name, role, which);
    Ok(Started { thread: which, body, strand })
}

/// The path of a process's image as Windows spells it: `C:` and the
/// kernel's.
fn image_as_named(process: &crate::process::Process) -> alloc::vec::Vec<u16> {
    let mut path = process.body.image();
    if path.is_empty() {
        path = rooted(process.name());
        process.body.set_image(path.clone());
    }
    "C:".encode_utf16().chain(path.encode_utf16()).collect()
}

/// Maps the memory a program finds what it was started with in, if it is
/// not mapped yet. False if there is not enough.
///
/// # Safety
/// `process` is a live process of ours that is not running.
unsafe fn map_start(process: *mut crate::process::Process) -> bool {
    unsafe {
        if (*process).start.line.is_empty() {
            let line = crate::start::Start::with_line(&(*process).command_line).line;
            (*process).start.line = line;
        }
        // What Windows says where nobody chose: the image's path for a
        // window's title, and the one desktop anybody sees.
        if (*process).start.title.is_empty() {
            let title = image_as_named(&*process);
            (*process).start.title = title;
        }
        if (*process).start.desktop.is_empty() {
            (*process).start.desktop = "Winsta0\\Default".encode_utf16().collect();
        }
        let size = (*process).start.size(&image_as_named(&*process));
        if size <= (*process).start_room {
            return true;
        }
        if size as u64 > PE_START_MOST
            || !map_fresh(process, PE_START, PE_START + size as u64, data_flags(), &mut crate::memory::GlobalFrames)
        {
            return false;
        }
        (*process).start_room = size.next_multiple_of(0x1000);
        true
    }
}

/// Writes it there.
///
/// Windows hands a program one string, not an argument array - splitting
/// it is the C runtime's job, which is why `GetCommandLineW` exists at all
/// and why two programs can disagree about how to parse the same line.
///
/// # Safety
/// `map_start` said yes, and the process's tables are active.
unsafe fn write_start(process: *mut crate::process::Process) {
    unsafe {
        let p = &*process;
        core::ptr::write_bytes(PE_START as *mut u8, 0, p.start_room);
        p.start.write(PE_START, &image_as_named(p), [p.std_in, p.std_out, p.std_err]);
    }
}

// ---- standard input --------------------------------------------------

/// Reads a line from the console into a program's buffer.
///
/// A line, not a character, because that is what both interfaces a
/// program might use expect: `ReadConsole` returns when the user presses
/// return, and a C runtime reading from descriptor zero does its own
/// buffering on top of something that behaves the same way.
///
/// It yields rather than spins while waiting. A program blocked on input
/// is a program that should not be holding the processor - and on one
/// core, spinning for a key means spinning out whatever would have
/// delivered it.
///
/// Typed characters are echoed, because nothing else will. On a system
/// with a terminal driver the terminal does it; here the only thing
/// between the keyboard and the screen is this.
///
/// # Safety
/// `into` must be writable for `len` bytes by the running process.
pub unsafe fn read_console(into: u64, len: u64) -> u64 {
    if len == 0 || !writable(into, len) {
        return 0;
    }
    // Gathered here and copied out when the line is done: waiting for
    // keys can take as long as the person takes, and the program's buffer
    // can be freed by another of its threads meanwhile. The copy fails
    // rather than faults (`vm::copy_to_user`).
    let mut line = [0u8; 4096];
    let len = len.min(line.len() as u64);
    let mut written = 0u64;
    let done = |line: &[u8]| {
        if crate::vm::copy_to_user(into, line) { line.len() as u64 } else { 0 }
    };
    loop {
        let Some(c) = crate::input::key() else {
            // A program or a thread that has been ended is not waiting
            // for a line any more; what it had is all it gets.
            if crate::thread::leaving() {
                return done(&line[..written as usize]);
            }
            // Nothing yet. Hand the core over; whatever delivers a key
            // may be the thing that needs it.
            crate::thread::yield_now();
            continue;
        };
        match c {
            '\n' | '\r' => {
                crate::serial::_both(format_args!("\n"));
                if written < len {
                    line[written as usize] = b'\n';
                    written += 1;
                }
                return done(&line[..written as usize]);
            }
            '\u{8}' | '\u{7f}' => {
                // Backspace, which has to undo on screen as well as in
                // the buffer or the two disagree about what was typed.
                if written > 0 {
                    written -= 1;
                    crate::screen::backspace();
                }
            }
            c if (c as u32) >= 0x20 => {
                if written < len {
                    line[written as usize] = c as u8;
                    written += 1;
                    crate::serial::_both(format_args!("{}", c));
                }
                if written == len {
                    return done(&line[..written as usize]);
                }
            }
            _ => {}
        }
    }
}

/// Puts frames somebody else owns into the running process.
///
/// A window's back buffer is what needs it: pages that are not this
/// process's, mapped where it can reach them, and not freed when it goes.
///
/// # Safety
/// Called from a system call, with the caller's tables active.
pub unsafe fn map_frames(
    frames: &[x86_64::structures::paging::PhysFrame<x86_64::structures::paging::Size4KiB>],
    bytes: u64,
) -> Option<u64> {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};

    let want = if bytes == 0 {
        frames.len() as u64 * 0x1000
    } else {
        bytes.min(frames.len() as u64 * 0x1000)
    };
    let pages = want.div_ceil(0x1000);

    let process = crate::process::current()?;
    let at = PE_VIEWS
        + process
            .views_used
            .fetch_add(pages * 0x1000, core::sync::atomic::Ordering::Relaxed);
    if at + pages * 0x1000 > PE_VIEWS + PE_VIEW_SPAN {
        return None;
    }

    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
        // So releasing this process leaves the frames alone: they are
        // the region's, not this process's, and another process has
        // them mapped.
        | crate::process::SHARED;
    unsafe {
        // The live tables, which are the caller's - this runs inside
        // its system call.
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        for i in 0..pages {
            let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(at + i * 0x1000));
            m.map_to_with_table_flags(
                page,
                frames[i as usize],
                flags,
                AddressSpace::parent_flags(),
                &mut crate::memory::GlobalFrames,
            )
            .ok()?
            .flush();
        }
    }
    Some(at)
}

/// A range of this process's view region, taken and not mapped.
pub fn reserve_view(bytes: u64) -> Option<u64> {
    let span = bytes.next_multiple_of(0x1000);
    let process = crate::process::current()?;
    let at = PE_VIEWS
        + process
            .views_used
            .fetch_add(span, core::sync::atomic::Ordering::Relaxed);
    if at + span > PE_VIEWS + PE_VIEW_SPAN {
        return None;
    }
    Some(at)
}

/// Frames mapped at a chosen address in this process's views, with the
/// flags `map_frames` uses.
pub unsafe fn map_frames_at(
    frames: &[x86_64::structures::paging::PhysFrame<x86_64::structures::paging::Size4KiB>],
    at: u64,
) -> bool {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
        | crate::process::SHARED;
    unsafe {
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        for (i, f) in frames.iter().enumerate() {
            let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(at + i as u64 * 0x1000));
            match m.map_to_with_table_flags(page, *f, flags, AddressSpace::parent_flags(),
                                            &mut crate::memory::GlobalFrames) {
                Ok(flush) => flush.flush(),
                Err(_) => return false,
            }
        }
    }
    true
}

/// A device's pages - a window of BAR1, the card's memory - into this
/// process at `at`: write-combining, user, writable, not executable, and
/// marked shared, so the process ending never hands them to the frame
/// allocator (they are not RAM). Called on the owner's thread, its
/// tables active. False when a page could not be mapped; the caller
/// takes back what was.
pub unsafe fn map_device_at(phys: u64, pages: u64, at: u64) -> bool {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH
        | crate::process::SHARED;
    unsafe {
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        for i in 0..pages {
            let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(at + i * 0x1000));
            let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys + i * 0x1000));
            match m.map_to_with_table_flags(page, frame, flags, AddressSpace::parent_flags(),
                                            &mut crate::memory::GlobalFrames) {
                Ok(flush) => flush.flush(),
                Err(_) => return false,
            }
        }
        // Uncached as entered, then write-combining: the attribute the
        // kernel's own BAR1 mapping has (nvidia.rs `open`).
        crate::memory::mark_write_combining(crate::memory::phys_offset(), x86_64::VirtAddr::new(at),
                                            (pages * 0x1000) as usize);
    }
    true
}

/// A device view `map_device_at` made, taken away: its pages put back
/// to the plain attribute first - a 4 KiB entry with bit 7 set, which is
/// what write-combining is at that level, is refused by the page-table
/// walker as a huge frame, and the unmap would quietly do nothing, the
/// program keeping its view of memory scrubbed and given to someone
/// else - then unmapped, every core told.
pub unsafe fn unmap_device_view(at: u64, pages: u64) {
    unsafe {
        crate::memory::unmark_write_combining(crate::memory::phys_offset(), x86_64::VirtAddr::new(at),
                                              (pages * 0x1000) as usize);
        unmap_view(at, pages);
    }
}

/// Pages of this process's views taken away, and every core told before
/// anything else can be given their frames.
pub unsafe fn unmap_view(at: u64, pages: u64) {
    use x86_64::structures::paging::{Mapper, Page, Size4KiB};
    unsafe {
        let mut m = crate::memory::page_table(crate::memory::phys_offset());
        for i in 0..pages {
            let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(at + i * 0x1000));
            if let Ok((_, flush)) = m.unmap(page) {
                flush.flush();
            }
        }
    }
    crate::tlb::everything();
}

/// Prints what nobody caught, with the call stack of where it happened.
///
/// Reached from the program's own dispatcher once it has walked every
/// frame and found nothing that wanted the exception. Before exceptions
/// existed this was the fault report, printed from the fault handler;
/// now the fault is delivered first and the report only happens if the
/// delivery came to nothing - which is the right order, because a caught
/// exception is a program working and should print nothing at all.
///
/// # Safety
/// Called from a system call, with the faulting process's tables active.
pub unsafe fn report_unhandled(record: u64, context: u64) {
    const REC_CODE: u64 = 0;
    const REC_ADDRESS: u64 = 16;

    if !readable(record, 152) || !readable(context, crate::seh::CONTEXT_SIZE as u64) {
        crate::serial_println!("  an exception nobody caught, and no record of it");
        return;
    }
    let (code, at) = unsafe {
        (
            ((record + REC_CODE) as *const u32).read_unaligned(),
            ((record + REC_ADDRESS) as *const u64).read_unaligned(),
        )
    };
    crate::serial_println!("");
    crate::serial_println!("  nothing caught {:#010x}, raised at {:#x}", code, at);

    let Some(process) = crate::process::current() else { return };
    let start = unsafe { frame_of_context(context) };
    // What a check that failed had found is often still in one of them.
    const NAMES: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi",
                               "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    for (names, values) in NAMES.chunks(4).zip(start.reg.chunks(4)) {
        crate::serial_println!("  {:>3} {:016x}  {:>3} {:016x}  {:>3} {:016x}  {:>3} {:016x}",
                               names[0], values[0], names[1], values[1], names[2], values[2], names[3], values[3]);
    }
    crate::serial_println!("  call stack");
    let depth = crate::interrupts::print_stack(process, start, 32);
    crate::interrupts::LAST_DEPTH.store(depth, core::sync::atomic::Ordering::Relaxed);
}

/// The registers a CONTEXT holds, as the frame a walk starts from.
///
/// # Safety
/// `context` must have been checked readable for a whole CONTEXT.
unsafe fn frame_of_context(context: u64) -> crate::unwind::Frame {
    const CTX_RAX: u64 = 0x78;
    const CTX_RSP: u64 = 0x98;
    const CTX_RIP: u64 = 0xF8;
    let mut reg = [0u64; 16];
    unsafe {
        for (i, v) in reg.iter_mut().enumerate() {
            *v = ((context + CTX_RAX + i as u64 * 8) as *const u64).read_unaligned();
        }
        crate::unwind::Frame {
            rip: ((context + CTX_RIP) as *const u64).read_unaligned(),
            rsp: ((context + CTX_RSP) as *const u64).read_unaligned(),
            reg,
        }
    }
}

/// How many frames a first-chance report shows: enough to say which
/// function raised it and from where, few enough that a program which
/// throws on purpose does not fill the log.
const FIRST_CHANCE_FRAMES: usize = 5;

/// Logs an exception on its way into the program's handlers - the first
/// chance, which is what a debugger on Windows would have shown - with
/// the line the program's dispatcher wrote about it and a short call
/// stack from where it happened. Most of these are caught, and caught on
/// purpose; this is for the ones that are caught and should not have
/// been raised, which otherwise leave no trace at all.
///
/// The dispatcher decides which to report (it counts them, per process)
/// and says what they were; the stack is the kernel's to walk, because
/// the images' tables and names are.
///
/// # Safety
/// Called from a system call, with the raising process's tables active.
pub unsafe fn report_first_chance(text: u64, context: u64) {
    const MOST: u64 = 300;
    let mut n = 0u64;
    while n < MOST && readable(text + n, 1) && unsafe { ((text + n) as *const u8).read() } != 0 {
        n += 1;
    }
    let line = unsafe { core::slice::from_raw_parts(text as *const u8, n as usize) };
    crate::serial_println!("  kernel32: {}", core::str::from_utf8(line).unwrap_or("(not text)"));
    if context == 0 || !readable(context, crate::seh::CONTEXT_SIZE as u64) {
        return;
    }
    let Some(process) = crate::process::current() else { return };
    let start = unsafe { frame_of_context(context) };
    crate::interrupts::print_stack(process, start, FIRST_CHANCE_FRAMES);
}
