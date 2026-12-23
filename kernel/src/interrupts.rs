//! The interrupt descriptor table, and handlers that say something useful.
//!
//! A fault handler that prints "page fault" and halts has told you nothing.
//! These print the faulting address, the instruction pointer, the error
//! code decoded into words, and the stack frame — because for most of this
//! project that output is the entire debugger.

use core::sync::atomic::{AtomicU64, Ordering};
use spin::Lazy;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

use crate::{apic, gdt, serial_println};

/// Vectors above 32 are ours; 0..31 belong to the CPU.
pub const TIMER_VECTOR: u8 = 0x40;
/// One core telling the others to drop cached translations.
pub const SHOOTDOWN_VECTOR: u8 = 0x41;

/// Where device interrupts live.
///
/// A device signalling through a message - MSI or MSI-X - writes to an
/// address that the processor turns into an interrupt on the vector the
/// device was told to write. So each device that wants one needs a
/// vector nobody else is using, and something that knows which driver
/// a given vector belongs to.
///
/// Sixteen is enough for now and is not a limit in the hardware: a
/// single MSI-X capable device may ask for two thousand. Raising it
/// means more entries in the table below, which is why they are
/// generated rather than written out.
pub const DEVICE_FIRST: u8 = 0x50;
pub const DEVICE_COUNT: usize = 16;

/// What each device vector does, and how often it has fired.
///
/// A function pointer in an atomic rather than behind a lock: the
/// handler runs from an interrupt and must not wait for anything that
/// the interrupted code might be holding.
static HANDLERS: [AtomicU64; DEVICE_COUNT] = [const { AtomicU64::new(0) }; DEVICE_COUNT];
static FIRINGS: [AtomicU64; DEVICE_COUNT] = [const { AtomicU64::new(0) }; DEVICE_COUNT];

/// Takes a vector for a device, and says which one.
///
/// The handler runs with interrupts off, from an interrupt, on whatever
/// core the message was addressed to. It must not take a lock that
/// anything else holds with interrupts on, and it must be short - the
/// usual shape is to record what happened and wake whoever is waiting.
pub fn claim_vector(handler: fn()) -> Option<u8> {
    for (index, slot) in HANDLERS.iter().enumerate() {
        if slot
            .compare_exchange(0, handler as usize as u64, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            FIRINGS[index].store(0, Ordering::SeqCst);
            return Some(DEVICE_FIRST + index as u8);
        }
    }
    None
}

pub fn release_vector(vector: u8) {
    if let Some(index) = (vector as usize).checked_sub(DEVICE_FIRST as usize) {
        if index < DEVICE_COUNT {
            HANDLERS[index].store(0, Ordering::SeqCst);
        }
    }
}

/// How many times a vector has arrived. The only way to answer "did the
/// device actually raise an interrupt", which is the whole question when
/// a driver stops working.
pub fn firings(vector: u8) -> u64 {
    match (vector as usize).checked_sub(DEVICE_FIRST as usize) {
        Some(index) if index < DEVICE_COUNT => FIRINGS[index].load(Ordering::Relaxed),
        _ => 0,
    }
}

/// Runs whatever claimed this vector.
fn arrived(index: usize) {
    FIRINGS[index].fetch_add(1, Ordering::Relaxed);
    let handler = HANDLERS[index].load(Ordering::Relaxed);
    if handler != 0 {
        // Safety: only ever written by `claim_vector`, from a `fn()`.
        let handler: fn() = unsafe { core::mem::transmute::<u64, fn()>(handler) };
        handler();
    }
}

/// One handler per device vector.
///
/// They have to be distinct functions, because the processor does not
/// tell a handler which vector it was entered for - the only way to know
/// is to have been entered somewhere that already knows. A const
/// parameter makes sixteen of them out of one body.
extern "x86-interrupt" fn device<const N: usize>(_frame: InterruptStackFrame) {
    arrived(N);
    apic::eoi();
}
pub const SPURIOUS_VECTOR: u8 = 0xFF;

pub static TICKS: AtomicU64 = AtomicU64::new(0);
/// Set when a breakpoint is expected, so the self-test can prove the IDT
/// works without the handler looking like a real fault.
pub static EXPECT_BREAKPOINT: AtomicU64 = AtomicU64::new(0);

static IDT: Lazy<InterruptDescriptorTable> = Lazy::new(|| {
    let mut idt = InterruptDescriptorTable::new();
    // The fatal ones go through assembly stubs that save all sixteen
    // registers first. `set_handler_addr` rather than `set_handler_fn`
    // because a naked stub has no Rust signature to match against.
    unsafe {
        idt.divide_error.set_handler_addr(stub_addr(stub_divide_error));
        idt.invalid_opcode.set_handler_addr(stub_addr(stub_invalid_opcode));
        idt.general_protection_fault
            .set_handler_addr(stub_addr(stub_general_protection));
        idt.page_fault.set_handler_addr(stub_addr(stub_page_fault));
        idt.double_fault
            .set_handler_addr(stub_addr(stub_double_fault))
            .set_stack_index(gdt::DOUBLE_FAULT_IST);
    }
    // These three return, and the compiler's own interrupt ABI does
    // that correctly. Nothing here needs a register dump.
    idt.breakpoint.set_handler_fn(breakpoint);
    idt[TIMER_VECTOR].set_handler_fn(timer);
    idt[SHOOTDOWN_VECTOR].set_handler_fn(shootdown);
    // Written out by a macro rather than by hand, so that raising the
    // count is one number and not sixteen more lines.
    macro_rules! device_vectors {
        ($($n:literal),*) => {
            $( idt[DEVICE_FIRST + $n].set_handler_fn(device::<$n>); )*
        };
    }
    device_vectors!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    idt[SPURIOUS_VECTOR].set_handler_fn(spurious);
    idt
});

pub fn init() {
    IDT.load();
}

/// Another core has changed a mapping and this one may have the old
/// translation cached.
///
/// Does the invalidation and acknowledges, and nothing else. In
/// particular it takes no lock: it can arrive while this core is inside
/// any critical section in the kernel, and waiting for a lock that the
/// core which sent the interrupt is holding is a deadlock that would
/// look like a hang with no cause.
extern "x86-interrupt" fn shootdown(_frame: InterruptStackFrame) {
    crate::tlb::answer();
    apic::eoi();
}

// ---- the register frame ---------------------------------------------

/// Everything the processor and the stub between them know about the
/// moment a fault happened.
///
/// Laid out so that the stub can build it with nothing but pushes: the
/// first field sits at the lowest address, which is where `rsp` points
/// once the last push has landed. The CPU's own five words are already
/// above that, in the order it put them.
#[repr(C)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    /// The processor pushes this for some vectors and not others. The
    /// stubs for the others push a zero so the shape is always the same.
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

fn stub_addr(f: unsafe extern "C" fn()) -> x86_64::VirtAddr {
    x86_64::VirtAddr::new(f as usize as u64)
}

/// A stub for a vector the processor does not give an error code to.
/// Pushes a zero in its place so every handler sees the same frame.
macro_rules! fault_stub {
    ($stub:ident -> $handler:ident, no_error) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $stub() {
            core::arch::naked_asm!(
                "push 0",
                "push rax", "push rbx", "push rcx", "push rdx",
                "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11",
                "push r12", "push r13", "push r14", "push r15",
                "mov rdi, rsp",
                // Align for the call. We never come back, so losing the
                // old rsp costs nothing and rdi already holds the frame.
                "and rsp, -16",
                "call {h}",
                "ud2",
                h = sym $handler,
            )
        }
    };
    ($stub:ident -> $handler:ident, error) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $stub() {
            core::arch::naked_asm!(
                "push rax", "push rbx", "push rcx", "push rdx",
                "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11",
                "push r12", "push r13", "push r14", "push r15",
                "mov rdi, rsp",
                "and rsp, -16",
                "call {h}",
                "ud2",
                h = sym $handler,
            )
        }
    };
}

fault_stub!(stub_divide_error -> on_divide_error, no_error);
fault_stub!(stub_invalid_opcode -> on_invalid_opcode, no_error);
fault_stub!(stub_general_protection -> on_general_protection, error);
fault_stub!(stub_page_fault -> on_page_fault, error);
fault_stub!(stub_double_fault -> on_double_fault, error);

extern "C" fn on_divide_error(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    fault("divide error", 0, f, false)
}

extern "C" fn on_invalid_opcode(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    fault("invalid opcode", 6, f, false)
}

extern "C" fn on_general_protection(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    user_fault_returns("general protection fault", 13, f);
    open_the_output();
    serial_println!("");
    serial_println!("  === GENERAL PROTECTION FAULT ===");
    // The error code names a selector when the fault came from loading
    // one, and is zero when the instruction was simply not allowed.
    if frame.error != 0 {
        serial_println!("  blamed on selector {:#x}", frame.error);
    } else {
        serial_println!("  no selector named - the instruction itself was refused");
    }
    // The timeline first, then the registers.
    //
    // This order matters and the other one lost an answer. `registers`
    // walks the stack the fault came from, and a fault whose cause is
    // the wrong page tables being loaded has a stack that is not mapped
    // under them - so the dump faults inside the fault handler, the
    // machine triple faults, and everything that had not been printed
    // yet is gone. The trace is the part that says why; it goes first.
    crate::trace::dump(64);
    registers(frame);
    crate::serial::last_words();
    halt();
}

extern "C" fn on_double_fault(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    open_the_output();
    serial_println!("");
    serial_println!("  === DOUBLE FAULT ===");
    serial_println!("  the handler for the first fault faulted too.");
    registers(frame);
    crate::serial::last_words();
    halt();
}

extern "C" fn on_page_fault(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    // First, whether this is a page the program has and has not been
    // given yet: committed memory gets its frame on first touch, and a
    // guard page faults once (`vm.rs`). Either ring - the kernel writing
    // into a buffer a program just committed lands here too.
    match crate::vm::fault(x86_64::registers::control::Cr2::read_raw(), frame.error,
                           frame.cs & 3 == 3) {
        crate::vm::Fault::Resolved => unsafe { resume(f) },
        crate::vm::Fault::Guard => {
            offer_code(14, Some(crate::seh::GUARD_PAGE_VIOLATION), f);
            // Nobody wanted it. The page is an ordinary one now, so
            // reporting it as an access violation would be untrue.
            unsafe { crate::user::kill_with("a guard page was touched and nothing caught it",
                                            crate::seh::GUARD_PAGE_VIOLATION as u64) }
        }
        crate::vm::Fault::No => {
            // The kernel itself, on a program's address the program no
            // longer has: never a reason to stop the machine. In the
            // copy routine the copy fails; anywhere else the program is
            // ended and the kernel's access finishes (`vm::rescue`).
            if frame.cs & 3 == 0 {
                let at = x86_64::registers::control::Cr2::read_raw();
                if crate::user::is_user_range(at, at + 1) {
                    if let Some(to) = crate::vm::fixup(frame.rip) {
                        unsafe {
                            (*f).rip = to;
                            resume(f)
                        }
                    }
                    if crate::vm::rescue(at, frame.error) {
                        unsafe { resume(f) }
                    }
                }
            }
        }
    }
    // Decoded before the ring 3 path can take the fault away, because
    // "page fault in ring 3 at 0" was being read as the address and is
    // the instruction pointer. They are different numbers and only one
    // of them was ever printed.
    if frame.cs & 3 == 3 && crate::user::running() && crate::user::verbose_faults() {
        open_the_output();
        let code = PageFaultErrorCode::from_bits_truncate(frame.error);
        match x86_64::registers::control::Cr2::read() {
            Ok(addr) => serial_println!("  touching   {:?}", addr),
            Err(_) => serial_println!("  touching   (non-canonical address)"),
        }
        serial_println!(
            "  because    {}{}{}",
            if code.contains(PageFaultErrorCode::PROTECTION_VIOLATION) {
                "protection violation"
            } else {
                "page not present"
            },
            if code.contains(PageFaultErrorCode::CAUSED_BY_WRITE) { ", on a write" } else { ", on a read" },
            if code.contains(PageFaultErrorCode::INSTRUCTION_FETCH) { ", fetching an instruction" } else { "" },
        );
    }
    user_fault_returns("page fault", 14, f);
    open_the_output();
    let code = PageFaultErrorCode::from_bits_truncate(frame.error);
    serial_println!("");
    serial_println!("  === PAGE FAULT ===");
    match x86_64::registers::control::Cr2::read() {
        Ok(addr) => serial_println!("  touching   {:?}", addr),
        Err(_) => serial_println!("  touching   (non-canonical address)"),
    }
    serial_println!(
        "  because    {}{}{}{}",
        if code.contains(PageFaultErrorCode::PROTECTION_VIOLATION) {
            "protection violation"
        } else {
            "page not present"
        },
        if code.contains(PageFaultErrorCode::CAUSED_BY_WRITE) { ", on a write" } else { ", on a read" },
        if code.contains(PageFaultErrorCode::USER_MODE) { ", from user mode" } else { "" },
        if code.contains(PageFaultErrorCode::INSTRUCTION_FETCH) { ", fetching an instruction" } else { "" },
    );
    // Before the registers, because `registers` walks the stack the
    // fault came from - and a fault caused by the wrong page tables
    // being loaded has a stack that is not mapped under them. The dump
    // then faults inside the fault handler, the machine triple faults,
    // and everything not yet printed is lost. That is what hid this.
    crate::trace::dump(64);
    registers(frame);
    crate::serial::last_words();
    halt();
}

// ---- handlers -------------------------------------------------------

extern "x86-interrupt" fn breakpoint(f: InterruptStackFrame) {
    if EXPECT_BREAKPOINT.swap(0, Ordering::SeqCst) != 0 {
        return;
    }
    serial_println!("  int3 at {:?}", f.instruction_pointer);
}

/// The invariant this keeps, and why it is worth a `swapgs`.
///
/// Ring 3 runs with the program's thread block in GS and this core's
/// block in KERNEL_GS_BASE. The system call stub swaps them on the way
/// in, so kernel code reached through a system call always finds this
/// core's block in GS. An interrupt swaps nothing, so the timer used to
/// run kernel code with a *program's* block in GS whenever it arrived
/// from ring 3 - and `install` then had no way to know which of the two
/// registers held what, because it depended on how the kernel had been
/// entered.
///
/// It guessed, by writing the active GS base. That is right for a thread
/// preempted in ring 3 and wrong for one preempted inside a system call,
/// where the active base is this core's block and the stub reads its
/// parked stack pointer through it.
///
/// So: this swaps when it came from ring 3, kernel code is then entitled
/// to assume GS holds this core's block however it got here, and
/// `install` writes KERNEL_GS_BASE and nothing else.
extern "x86-interrupt" fn timer(f: InterruptStackFrame) {
    let from_ring3 = f.code_segment.0 & 3 != 0;
    if from_ring3 {
        // No kernel code below this line may run with a program's block
        // in GS.
        unsafe { core::arch::asm!("swapgs", options(nostack, preserves_flags)) };
    }
    timer_body();
    // A program told to end while it was running in ring 3 - spinning,
    // say, which never makes a system call to find out - finds out
    // here. The same way out as a system call's: nothing of the
    // kernel's is held at this point, and the frame this handler was
    // given is simply abandoned.
    // And a thread suspended while it ran parks here, the same as one
    // suspended in a system call parks on that call's way out.
    if from_ring3 {
        crate::thread::park_while_suspended();
    }
    if from_ring3 && crate::process::ending() {
        unsafe { crate::syscall::end_here() }
    }
    if from_ring3 {
        // And back, so the return to ring 3 carries the block of
        // whichever thread is now current - `install` left it in
        // KERNEL_GS_BASE for exactly this.
        unsafe { core::arch::asm!("swapgs", options(nostack, preserves_flags)) };
    }
}

/// Split out so the swap above brackets all of it, including whatever
/// the compiler decides to inline.
#[inline(never)]
fn timer_body() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    // Re-arm and acknowledge *before* the switch. Both of those are
    // this core's business and the thread we are about to leave may not
    // run again for a long time - re-arming on the way back would mean
    // the timer stops the moment it does its job.
    apic::rearm();
    apic::eoi();
    crate::thread::preempt();
}

extern "x86-interrupt" fn spurious(_f: InterruptStackFrame) {
    apic::eoi();
}

// ---- reporting ------------------------------------------------------

/// Takes the screen and the serial port back before saying anything.
///
/// A fault can land on a thread that is halfway through printing, and
/// then the handler trying to report it blocks on a lock whose owner is
/// never scheduled again. The failure mode is a machine that locks up
/// with nothing on the screen, which is the one outcome worse than the
/// fault. We are halting either way.
fn open_the_output() {
    unsafe {
        crate::screen::break_lock();
        crate::serial::break_lock();
    }
}

/// A fault that came from ring 3 ends the program, not the machine.
///
/// The whole claim of phase 4 is that an unprivileged program cannot
/// take the kernel down. A handler that halts on every fault makes that
/// claim false by construction: any user program could stop the machine
/// by dividing by zero. So a fault from ring 3, while a program is
/// running, kills the program and returns to whoever started it.
///
/// A fault from ring 0 still halts. That one is ours, and continuing
/// past a kernel bug is how a diagnosable fault becomes a mystery.
/// Puts the processor back in ring 3 with the frame as it now stands.
///
/// The stubs above never return - they `call` the handler and trap - so
/// resuming a program means doing the return by hand: restore every
/// register from the frame the stub pushed and `iretq`. The order is the
/// stub's push order read backwards, which is also the order the `Frame`
/// struct lists them in, so the two cannot drift without the struct
/// changing.
///
/// No `swapgs`, because the stubs do not do one on the way in: a fault
/// handler here runs with whatever GS base ring 3 had.
#[unsafe(naked)]
unsafe extern "C" fn resume(_frame: *mut Frame) -> ! {
    core::arch::naked_asm!(
        "mov rsp, rdi",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        // The error code, which the processor pushed or a stub faked.
        "add rsp, 8",
        "iretq",
    )
}

/// Hands a fault to the program's own handler, if it has one.
///
/// Returns only when it could not - because the program never registered
/// a dispatcher, because it is already inside one, or because there is
/// no room on its stack to describe the fault. Otherwise the processor
/// is back in ring 3 and this never comes back.
///
/// This is what `__try`/`__except` is, seen from here: the program said
/// it wanted the chance, so it gets the chance.
fn offer_to_the_program(vector: u8, f: *mut Frame) {
    offer_code(vector, None, f)
}

/// The same, with the exception code said rather than worked out from
/// the vector - a guard page is a page fault that is not an access
/// violation.
fn offer_code(vector: u8, code: Option<u32>, f: *mut Frame) {
    use core::sync::atomic::Ordering;

    // Read through the pointer, written through the pointer. Never a
    // `&`, which is what made the writes disappear.
    let frame = unsafe { &*f };

    let Some(process) = crate::process::current() else { return };
    let dispatcher = process.dispatcher.load(Ordering::Relaxed);
    if dispatcher == 0 {
        return;
    }
    // A fault inside the dispatcher is not something the dispatcher can
    // be asked to handle. A few levels are allowed because a handler may
    // legitimately touch memory that faults; beyond that it is a loop.
    let depth = process.dispatch_depth();
    if depth >= 4 {
        crate::serial_println!("  the handler itself faulted {} deep - ending it", depth);
        return;
    }

    let faulting = x86_64::registers::control::Cr2::read_raw();
    let writing = vector == 14 && frame.error & 2 != 0;
    let regs = crate::seh::Registers {
        rip: frame.rip,
        rsp: frame.rsp,
        rflags: frame.rflags,
        cs: frame.cs,
        ss: frame.ss,
        reg: [
            frame.rax, frame.rcx, frame.rdx, frame.rbx,
            frame.rsp, frame.rbp, frame.rsi, frame.rdi,
            frame.r8, frame.r9, frame.r10, frame.r11,
            frame.r12, frame.r13, frame.r14, frame.r15,
        ],
    };
    let delivery = unsafe {
        crate::seh::deliver(
            dispatcher,
            code.unwrap_or_else(|| crate::seh::code_for(vector, frame.error)),
            if vector == 14 { Some(faulting) } else { None },
            writing,
            &regs,
        )
    };
    let Some(delivery) = delivery else { return };

    process.set_dispatch_depth(depth + 1);
    // The frame is the stub's own push area, so writing to it is writing
    // what `iretq` will load.
    unsafe {
        (*f).rip = delivery.rip;
        (*f).rsp = delivery.rsp;
        // The two arguments, in the registers this convention puts the
        // first two in.
        (*f).rcx = delivery.record;
        (*f).rdx = delivery.context;
        resume(f)
    }
}

/// The frame is a pointer, not a shared reference.
///
/// Delivering an exception means rewriting the frame the stub pushed -
/// that is how `iretq` is told where to go - and writing through a
/// pointer derived from a `&` is undefined. The compiler is entitled to
/// assume the referent does not change and to drop the stores, which is
/// exactly what it did: the fault was delivered, the registers were
/// written, and the processor returned to the faulting instruction
/// because the writes were never emitted. Nothing warned, and the only
/// symptom was the same fault arriving four times.
fn user_fault_returns(what: &str, vector: u8, f: *mut Frame) {
    let frame = unsafe { &*f };
    crate::trace!(Fault,
                  x86_64::registers::control::Cr2::read_raw(),
                  frame.rip, frame.cs & 3);
    if frame.cs & 3 == 3 && crate::user::running() {
        // An import nothing provides, called. Before the program's own
        // handlers, because this is not a fault the program made: it is
        // the loader saying "not implemented", and a handler that
        // swallowed it would turn the clearest report this system can
        // make into a program that carries on without a function.
        if vector == 14 {
            unimported(f);
        }
        // The program first, if it asked for the chance. Only when it
        // did not, or could not be given it, is any of this printed -
        // a caught exception is not a fault report, it is a program
        // working.
        offer_to_the_program(vector, f);
        open_the_output();
        crate::serial_println!("");
        // Both numbers, always. The instruction pointer says where the
        // program was and the faulting address says what it reached for,
        // and neither is much use alone - "a page fault at 0x...1df0"
        // sent me looking at the wrong half twice.
        match x86_64::registers::control::Cr2::read() {
            Ok(addr) if what.starts_with("page fault") => crate::serial_println!(
                "  {} in ring 3 at {:#x}, touching {:#x}", what, frame.rip, addr.as_u64()),
            _ => crate::serial_println!("  {} in ring 3 at {:#x}", what, frame.rip),
        }
        // The instruction itself. An "invalid opcode" is usually not a
        // corrupt jump - a Rust library built with panic=abort compiles
        // every panic to `ud2`, which is 0f 0b, so seeing those two
        // bytes says "a check failed" rather than "control went
        // somewhere mad" and those want very different searches.
        if crate::user::running() {
            let mut bytes = [0u8; 8];
            let mut ok = true;
            for (i, b) in bytes.iter_mut().enumerate() {
                if !crate::user::readable(frame.rip + i as u64, 1) {
                    ok = false;
                    break;
                }
                *b = unsafe { ((frame.rip + i as u64) as *const u8).read_volatile() };
            }
            if ok {
                crate::serial_println!(
                    "  instruction  {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}{}",
                    bytes[0], bytes[1], bytes[2], bytes[3],
                    bytes[4], bytes[5], bytes[6], bytes[7],
                    if bytes[0] == 0x0f && bytes[1] == 0x0b {
                        "   (ud2 - a panic, not a bad jump)"
                    } else {
                        ""
                    });
            }
        }
        // The call stack, always. It is the single most useful line of
        // a fault report and it costs a table lookup per frame - there
        // is no reason to make somebody ask for it, and asking means
        // rebooting with a flag set.
        unwound(frame);

        // The registers too, when something asks for them. A ring 3
        // fault used to be one line, which is enough when the program
        // is ours and nowhere near enough when it is a C runtime
        // calling through a pointer somebody else filled in - the
        // faulting address says nothing, and the stack says who called.
        if crate::user::verbose_faults() {
            registers(frame);
            crate::trace::dump(48);
            // TEMPORARY. Pattern, zero, or live - word by word around
            // the stack pointer.
            if frame.rsp > crate::user::PE_STACK
                && frame.rsp < crate::user::PE_STACK + crate::user::PE_STACK_SIZE
            {
                let base = frame.rsp - 64;
                for i in 0..24u64 {
                    let at = base + i * 8;
                    let v = unsafe { (at as *const u64).read_volatile() };
                    let tag = match v {
                        0xc5c5_c5c5_c5c5_c5c5 => "untouched",
                        0 => "ZEROED",
                        _ => "live",
                    };
                    crate::serial_println!("    {:#x} {:#018x} {}{}",
                        at, v, tag, if at == frame.rsp { "  <- rsp" } else { "" });
                }
            }
        }
        unsafe { crate::user::kill(what) }
    }
}

/// Stops a program that called an import the loader bound to a trap
/// (see `user::PE_TRAPS`), naming the import and its caller. Returns
/// only when the fault was not one of those.
fn unimported(f: *mut Frame) {
    let frame = unsafe { &*f };
    let touched = x86_64::registers::control::Cr2::read_raw();
    let Some(label) = crate::user::trapped(touched) else { return };
    let Some(process) = crate::process::current() else { return };
    open_the_output();
    serial_println!("");
    if frame.rip == touched {
        // A call: the processor faulted fetching the import's first
        // instruction, so nothing has moved the stack since the `call`
        // pushed where it came from.
        let back = if crate::user::readable(frame.rsp, 8) {
            unsafe { (frame.rsp as *const u64).read_unaligned() }
        } else {
            0
        };
        let from = process.place_returning(back);
        serial_println!("  {} called but not implemented", label);
        serial_println!("    called from {} (return address {:#x})", from, back);
        *crate::user::LAST_TRAP_FROM.lock() = from;
        let mut reg = [0u64; 16];
        reg[4] = frame.rsp + 8;
        reg[5] = frame.rbp;
        reg[3] = frame.rbx;
        reg[6] = frame.rsi;
        reg[7] = frame.rdi;
        reg[12] = frame.r12;
        reg[13] = frame.r13;
        reg[14] = frame.r14;
        reg[15] = frame.r15;
        serial_println!("  call stack");
        print_stack(process, crate::unwind::Frame { rip: back, rsp: frame.rsp + 8, reg }, 16);
    } else {
        // Read or written as data - an imported variable, not a
        // function - by the instruction at rip.
        serial_println!("  {} used as data but not provided ({:#x} bytes in)", label,
                        (touched - crate::user::PE_TRAPS) % crate::user::PE_TRAP_STRIDE);
        let from = process.place(frame.rip);
        serial_println!("    by the instruction at {}", from);
        *crate::user::LAST_TRAP_FROM.lock() = from;
    }
    *crate::user::LAST_TRAP.lock() = label.clone();
    let what = alloc::format!("{} is not implemented", label);
    unsafe { crate::user::kill_with(&what, crate::user::UNRESOLVED_IMPORT) }
}

fn fault(what: &str, vector: u8, f: *mut Frame, has_error: bool) -> ! {
    user_fault_returns(what, vector, f);
    let frame = unsafe { &*f };
    open_the_output();
    serial_println!("");
    serial_println!("  === {} ===", what.to_uppercase());
    if has_error {
        serial_println!("  error code {:#x}", frame.error);
    }
    registers(frame);
    crate::serial::last_words();
    halt();
}

/// Everything, because the next thing that happens is a halt and there
/// is no second chance to ask.
///
/// A fault that prints only `rip` tells you where the machine stopped
/// and nothing about why. Which register held the null, what the loop
/// counter had reached, whether the stack pointer was still somewhere
/// sane - that is the part that identifies the bug, and it is gone the
/// moment this returns.
fn registers(f: &Frame) {
    serial_println!("  rip        {:#018x}   cs  {:#x}", f.rip, f.cs);
    serial_println!("  rsp        {:#018x}   ss  {:#x}", f.rsp, f.ss);
    serial_println!("  rflags     {:#018x}{}", f.rflags, flag_names(f.rflags));
    serial_println!("");
    serial_println!("  rax {:#018x}  rbx {:#018x}", f.rax, f.rbx);
    serial_println!("  rcx {:#018x}  rdx {:#018x}", f.rcx, f.rdx);
    serial_println!("  rsi {:#018x}  rdi {:#018x}", f.rsi, f.rdi);
    serial_println!("  rbp {:#018x}  r8  {:#018x}", f.rbp, f.r8);
    serial_println!("  r9  {:#018x}  r10 {:#018x}", f.r9, f.r10);
    serial_println!("  r11 {:#018x}  r12 {:#018x}", f.r11, f.r12);
    serial_println!("  r13 {:#018x}  r14 {:#018x}", f.r13, f.r14);
    serial_println!("  r15 {:#018x}", f.r15);
    serial_println!("");
    let (cr3, _) = x86_64::registers::control::Cr3::read();
    serial_println!("  cr3        {:#018x}", cr3.start_address().as_u64());
    serial_println!("  ring       {}", f.cs & 3);
    stack_trace(f);
}

fn flag_names(rflags: u64) -> &'static str {
    // Only the bit anyone reads off a fault dump by eye.
    if rflags & (1 << 9) != 0 { "   (interrupts on)" } else { "   (interrupts off)" }
}

/// The top of the faulting stack, as raw words.
///
/// Not a symbolised backtrace - there is no symbol table on this
/// machine. Return addresses are recognisable by eye once you have the
/// kernel's address range, and that has been enough every time so far.
/// The call stack of a faulting program, from its own unwind tables.
///
/// Not a guess. Every function in a Windows binary carries a record of
/// what its prologue did to the stack, and undoing those in reverse
/// gives the caller - exactly, or not at all. The alternative below this
/// prints every non-zero word on the stack and lets a person recognise
/// which ones look like code, which works and is what it looks like.
///
/// Returns how many frames it managed, so the caller knows whether to
/// fall back.
pub static LAST_DEPTH: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

fn unwound(f: &Frame) -> usize {
    crate::interrupts::LAST_DEPTH.store(0, core::sync::atomic::Ordering::Relaxed);
    let Some(process) = crate::process::current() else {
        return 0;
    };
    // The tables are in the mapped images, which are this program's own
    // memory - so the whole walk is reads of the faulting process's
    // pages and every one of them is checked first. A fault handler that
    // faults is a triple fault, and a stack that has been scribbled on
    // is exactly the case this is for.
    let mut reg = [0u64; 16];
    reg[0] = f.rax;
    reg[1] = f.rcx;
    reg[2] = f.rdx;
    reg[3] = f.rbx;
    reg[4] = f.rsp;
    reg[5] = f.rbp;
    reg[6] = f.rsi;
    reg[7] = f.rdi;
    reg[8] = f.r8;
    reg[9] = f.r9;
    reg[10] = f.r10;
    reg[11] = f.r11;
    reg[12] = f.r12;
    reg[13] = f.r13;
    reg[14] = f.r14;
    reg[15] = f.r15;

    // A fault at address zero is a call through a pointer nobody set,
    // and the unwind tables have nothing to say about address zero. The
    // return address the call pushed is still on the stack, and it
    // names the caller - which is the whole question.
    let (rip, rsp) = if f.rip == 0 && crate::user::readable(f.rsp, 8) {
        let back = unsafe { (f.rsp as *const u64).read_unaligned() };
        serial_println!("  a call to address zero: a function pointer that was never \
                         set; the frames below start at the caller");
        (back, f.rsp + 8)
    } else {
        (f.rip, f.rsp)
    };
    let start = crate::unwind::Frame { rip, rsp, reg };
    serial_println!("  call stack");
    // Each frame against the table of whichever image it is in, and
    // named as an offset into that image - the program, the shim, or a
    // library by its name. An absolute address says nothing without a
    // map; an offset into a named image can be looked up in a
    // disassembly of it.
    let depth = print_stack(process, start, 32);
    if depth == 0 {
        serial_println!("    (one frame - no table entry for where it stopped)");
    }
    // Kept so a check can say whether the walk worked, which cannot be
    // read off the output.
    crate::interrupts::LAST_DEPTH.store(depth, core::sync::atomic::Ordering::Relaxed);
    depth
}

/// Walks a program's stack from `start` and prints each frame as a
/// place: `D3D11.DLL + 0x1234`, `kernel32 shim + 0x88`. Shared by every
/// report that shows a call stack - a fault, an exception nothing
/// caught, a program that has stopped answering - so they all read the
/// same way and all cross from one image into the next.
///
/// The process's tables must be loaded. Returns how many frames it got
/// past the first.
pub fn print_stack(process: &crate::process::Process, start: crate::unwind::Frame,
                   limit: usize) -> usize {
    use crate::unwind::Found;
    let mut scanned = false;
    crate::unwind::walk_images(
        |at| process.image_for(at),
        start,
        limit,
        |n, frame, how| {
            let note = match how {
                Found::Leaf => "  (a leaf)",
                Found::Scanned => "  (found by scanning past the shim)",
                _ if scanned => "  (after a scan)",
                _ => "",
            };
            scanned |= how == Found::Scanned;
            // Past the first frame every address is a return address.
            let place = if n == 0 {
                process.place(frame.rip)
            } else {
                process.place_returning(frame.rip)
            };
            serial_println!("    {:>2}  {:#018x}  rsp {:#018x}  {}{}",
                            n, frame.rip, frame.rsp, place, note);
        },
    )
}

fn stack_trace(f: &Frame) {
    // A ring 3 stack pointer is a claim, and chasing one is how a fault
    // handler becomes a double fault - so it is walked only when it is
    // checked first, and only when somebody asked.
    // How far it is safe to look. Checked for the whole depth, not a
    // sample of it: checking sixty-four bytes and then reading three
    // hundred is a kernel page fault inside the handler for a user
    // one, which halts the machine while reporting that it did not
    // have to.
    let user = f.cs & 3 == 3;
    // The real thing first, if the program carries the tables for it.
    // Only then the word-by-word look below, which is a person
    // recognising addresses rather than a walk.
    // Already printed by the fault report above, which does it for
    // every ring 3 fault rather than only the verbose ones.
    if user && crate::interrupts::LAST_DEPTH.load(core::sync::atomic::Ordering::Relaxed) > 0 {
        return;
    }
    if user && !crate::user::verbose_faults() {
        serial_println!("  stack      (user stack, not walked)");
        return;
    }
    if f.rsp == 0 || f.rsp & 7 != 0 {
        serial_println!("  stack      (rsp unusable)");
        return;
    }
    // Deeper for a ring 3 fault, and only the words that are not
    // zero. The stack is handed over zeroed, so every non-zero word on
    // it was put there - which makes the call chain readable without
    // unwind information this kernel does not have.
    // From a little below the stack pointer to a fair way above it,
    // one word at a time, each checked before it is read. A word below
    // rsp is what a `ret` just took, and that is the whole question
    // when the instruction pointer is zero.
    //
    // Checked per word rather than for the whole span: a span that
    // runs past the top of the stack is refused entirely, and the top
    // of the stack is exactly where an early fault happens.
    serial_println!("  stack");
    let mut shown = 0;
    for i in -2i64..40 {
        let at = (f.rsp as i64 + i * 8) as u64;
        if user && !crate::user::readable(at, 8) {
            continue;
        }
        let v = unsafe { core::ptr::read_volatile(at as *const u64) };
        if user && v == 0 && i > 0 {
            continue;
        }
        serial_println!("    {:#018x}  {:#018x}{}", at, v,
                        if at == f.rsp { "  <- rsp" } else { "" });
        shown += 1;
        if shown == 14 {
            break;
        }
    }
}

fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}
