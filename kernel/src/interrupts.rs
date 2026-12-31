//! The interrupt descriptor table, and handlers that say something useful.
//!
//! A fault handler that prints "page fault" and halts has told you nothing.
//! These print the faulting address, the instruction pointer, the error
//! code decoded into words, and the stack frame — because for most of this
//! project that output is the entire debugger.

use core::sync::atomic::{AtomicU64, Ordering};
use spin::Lazy;
use x86_64::structures::idt::{InterruptDescriptorTable, PageFaultErrorCode};

use crate::{apic, gdt, serial_println};

/// Vectors above 32 are ours; 0..31 belong to the CPU.
pub const TIMER_VECTOR: u8 = 0x40;
/// `__fastfail`: `int 0x29`, with why in `ecx`.
const FAST_FAIL_VECTOR: u8 = 0x29;
/// One core telling the others to drop cached translations.
pub const SHOOTDOWN_VECTOR: u8 = 0x41;
/// One core asking another to bring its ring 3 thread into the kernel -
/// so that a thread being suspended stops now rather than at its next
/// timer tick. The handler does nothing but arrive: arriving from ring 3
/// is what builds the trap frame and passes the suspension check.
pub const NUDGE_VECTOR: u8 = 0x42;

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
extern "C" fn device<const N: usize>(_frame: *mut Frame) {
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
        idt.non_maskable_interrupt
            .set_handler_addr(stub_addr(stub_unmaskable))
            .set_stack_index(gdt::UNMASKABLE_IST);
        // Of the processor's own making, at any instruction at all.
        idt.machine_check.set_handler_addr(stub_addr(stub_machine_check))
            .set_stack_index(gdt::DOUBLE_FAULT_IST);
        // Four a program can raise on purpose or by accident, which had
        // no entry: a single step or `int1`, an unmasked x87 or SIMD
        // floating-point exception, an alignment check. Each arrived at
        // a gate that was not there, which is a double fault, which
        // stopped the machine. A program now gets them as exceptions,
        // or is ended; the kernel never raises them.
        idt.debug.set_handler_addr(stub_addr(stub_debug));
        idt.x87_floating_point.set_handler_addr(stub_addr(stub_x87));
        idt.alignment_check.set_handler_addr(stub_addr(stub_alignment));
        idt.simd_floating_point.set_handler_addr(stub_addr(stub_simd));
    }
    // Everything else that can arrive while ring 3 runs goes through
    // `trap_stub!` below, which saves every register into the trap frame
    // before calling in - so whichever way a thread left ring 3, its
    // registers are at the top of its landing stack in one layout.
    unsafe {
        // These two a program may ask for by name, so their gates open to
        // ring 3. At the usual gate `int3` was a general protection
        // fault: a program's own breakpoint - DebugBreak, a failed check
        // in Chromium - was reported as a privileged instruction.
        idt.breakpoint.set_handler_addr(stub_addr(stub_breakpoint))
            .set_privilege_level(x86_64::PrivilegeLevel::Ring3);
        idt[FAST_FAIL_VECTOR].set_handler_addr(stub_addr(stub_fast_fail))
            .set_privilege_level(x86_64::PrivilegeLevel::Ring3);
        idt[TIMER_VECTOR].set_handler_addr(stub_addr(stub_timer));
        idt[SHOOTDOWN_VECTOR].set_handler_addr(stub_addr(stub_shootdown));
        idt[NUDGE_VECTOR].set_handler_addr(stub_addr(stub_nudge));
        idt[SPURIOUS_VECTOR].set_handler_addr(stub_addr(stub_spurious));
    }
    for (n, stub) in DEVICE_STUBS.iter().enumerate() {
        unsafe { idt[DEVICE_FIRST + n as u8].set_handler_addr(stub_addr(*stub)); }
    }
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
extern "C" fn shootdown(_frame: *mut Frame) {
    crate::tlb::answer();
    apic::eoi();
}

// ---- the register frame ----------------------------------------------

/// The trap frame: everything the processor and a stub between them
/// know about the moment a thread came into the kernel.
///
/// Laid out so that a stub can build it with nothing but pushes: the
/// first field sits at the lowest address, which is where `rsp` points
/// once the last push has landed. The processor's own five words are
/// already above that, in the order it put them.
///
/// It is the one layout for every way out of ring 3. An interrupt or a
/// fault from ring 3 has the processor switch to the thread's landing
/// stack (the task state segment's RSP0, which `install` keeps pointed
/// there) and push its five words at the very top; the stub pushes the
/// rest. The system call stub switches to the same stack and pushes the
/// same twenty-one words itself, `rcx` and `r11` standing in for the
/// processor's `rip` and `rflags` because that is where `syscall` put
/// them. So a thread that is in the kernel from ring 3 always has its
/// program's registers at `frame_on(landing top)`, whichever way it
/// came - which is what `GetThreadContext` reads and `SetThreadContext`
/// writes (`context.rs`), and what a hang report walks a stack from.
///
/// `error` says which: the processor's error code (or a stub's zero) for
/// an interrupt or a fault, `FROM_SYSCALL` for a system call, and
/// `RESTORE_ALL` or `REWRITTEN` for a system call whose frame something
/// has rewritten and which must therefore go back with `iretq`, every
/// register, rather than `sysret`, which takes `rip` and `rflags` from
/// `rcx` and `r11`.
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

/// `error` in a frame the system call stub built. No error code the
/// processor pushes is anywhere near this: they are thirty-two bits.
pub const FROM_SYSCALL: u64 = u64::MAX;
/// A system call's frame whose `rip`, `rsp` or flags `SetThreadContext`
/// rewrote: it goes back with `iretq`, and the call's answer still goes
/// in `rax`. See `Frame`.
pub const RESTORE_ALL: u64 = u64::MAX - 1;
/// A system call's frame whose general registers `SetThreadContext`
/// rewrote: back with `iretq` too, and the registers as written - the
/// call's answer is not put in `rax` over the program's choice.
pub const REWRITTEN: u64 = u64::MAX - 2;

/// How big the frame is, and so how far below the landing stack's top
/// it starts.
pub const FRAME_SIZE: u64 = core::mem::size_of::<Frame>() as u64;

const _: () = assert!(FRAME_SIZE == 21 * 8);

impl Frame {
    /// Whether the system call stub built this one.
    pub fn from_syscall(&self) -> bool {
        self.error == FROM_SYSCALL || self.error == RESTORE_ALL || self.error == REWRITTEN
    }

    /// The sixteen general registers in the processor's own numbering -
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15 - which is also
    /// the order a CONTEXT and the unwind codes number them in.
    pub fn numbered(&self) -> [u64; 16] {
        [
            self.rax, self.rcx, self.rdx, self.rbx, self.rsp, self.rbp, self.rsi, self.rdi,
            self.r8, self.r9, self.r10, self.r11, self.r12, self.r13, self.r14, self.r15,
        ]
    }

    /// The same, written back. `rsp` included.
    pub fn set_numbered(&mut self, r: &[u64; 16]) {
        self.rax = r[0];
        self.rcx = r[1];
        self.rdx = r[2];
        self.rbx = r[3];
        self.rsp = r[4];
        self.rbp = r[5];
        self.rsi = r[6];
        self.rdi = r[7];
        self.r8 = r[8];
        self.r9 = r[9];
        self.r10 = r[10];
        self.r11 = r[11];
        self.r12 = r[12];
        self.r13 = r[13];
        self.r14 = r[14];
        self.r15 = r[15];
    }
}

/// Where the trap frame of a thread whose landing stack ends at `top`
/// is - whether or not one is there now.
pub fn frame_on(top: u64) -> *mut Frame {
    (top - FRAME_SIZE) as *mut Frame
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
                "test byte ptr [rsp + 8], 3",
                "jz 2f",
                "swapgs",
                "2:",
                "push 0",
                "push rax", "push rbx", "push rcx", "push rdx",
                "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11",
                "push r12", "push r13", "push r14", "push r15",
                "cld",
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
                // The processor's error code is on top of what it pushed.
                "test byte ptr [rsp + 16], 3",
                "jz 2f",
                "swapgs",
                "2:",
                "push rax", "push rbx", "push rcx", "push rdx",
                "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11",
                "push r12", "push r13", "push r14", "push r15",
                "cld",
                "mov rdi, rsp",
                "and rsp, -16",
                "call {h}",
                "ud2",
                h = sym $handler,
            )
        }
    };
}

/// A stub for every vector that returns: the timer, the device vectors,
/// the nudge, a shootdown, a breakpoint.
///
/// Every register goes into the trap frame first, in `Frame`'s layout -
/// not wherever a compiler-generated interrupt handler would have put
/// them, which is what the timer used to be and why a thread interrupted
/// in ring 3 could only ever be described by its instruction and stack
/// pointers.
///
/// `swapgs` when the frame says ring 3, on the way in and again on the
/// way out, so that kernel code never runs with a program's block in GS
/// (see `timer_entry`). Decided by the saved code segment both times,
/// which the frame holds and nothing below can change to a ring 0 one -
/// `context::apply` forces the user selectors.
///
/// `cld` because ring 3 may have left the direction flag set and the
/// compiler assumes it is clear on every call.
///
/// Alignment: the processor aligns the stack to sixteen before pushing
/// its five words, and sixteen more (the error slot and fifteen
/// registers) leave it eight off; the `sub` puts the call on a boundary.
macro_rules! trap_stub {
    ($stub:ident -> $body:path) => {
        // The body, with what a kernel thread had on its stack looked at
        // before and after it (`around`).
        mod $stub {
            #[allow(unused_imports)]
            use super::*;
            pub(super) extern "C" fn around(f: *mut Frame) {
                super::around(f, stringify!($stub), $body)
            }
        }
        #[unsafe(naked)]
        unsafe extern "C" fn $stub() {
            core::arch::naked_asm!(
                "test byte ptr [rsp + 8], 3",
                "jz 2f",
                "swapgs",
                "2:",
                "push 0",
                "push rax", "push rbx", "push rcx", "push rdx",
                "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11",
                "push r12", "push r13", "push r14", "push r15",
                "cld",
                "mov rdi, rsp",
                "sub rsp, 8",
                "call {body}",
                "add rsp, 8",
                "pop r15", "pop r14", "pop r13", "pop r12",
                "pop r11", "pop r10", "pop r9", "pop r8",
                "pop rbp", "pop rdi", "pop rsi", "pop rdx",
                "pop rcx", "pop rbx", "pop rax",
                "add rsp, 8",
                "test byte ptr [rsp + 8], 3",
                "jz 3f",
                "swapgs",
                "3:",
                "iretq",
                body = sym $stub::around,
            )
        }
    };
}

/// What each core last came back from into the kernel: which interrupt, the
/// instruction it had stopped the kernel at, the instruction it gave back,
/// and when.
#[repr(align(64))]
struct Last {
    what: AtomicU64,
    stopped_at: AtomicU64,
    back_to: AtomicU64,
    when: AtomicU64,
}
static LAST: [Last; crate::percpu::MAX_CPUS] = [const {
    Last { what: AtomicU64::new(0), stopped_at: AtomicU64::new(0), back_to: AtomicU64::new(0), when: AtomicU64::new(0) }
}; crate::percpu::MAX_CPUS];

/// An interrupt's body, for one that returns. When it stopped the kernel
/// and not a program, the registers it found on that thread's stack are
/// kept and compared once it is done: nothing may change them, whichever
/// interrupt it was and however long the thread was away (`own.rs`). And
/// what the core is going back to is written down, for a fault to say.
///
/// The laptop stopped four times in four boots on 2026-12-31 with the
/// desktop's thread a byte away from an instruction it had been at. It was
/// not the kernel's code that had changed, not the timer's frame while the
/// thread waited, and not the firmware; this asks every other interrupt.
#[inline(always)]
fn around(f: *mut Frame, name: &'static str, body: impl FnOnce(*mut Frame)) {
    if unsafe { (*f).cs } & 3 != 0 {
        return body(f);
    }
    let kept = unsafe { core::ptr::read_volatile(f as *const [u64; 21]) };
    body(f);
    let now = unsafe { core::ptr::read_volatile(f as *const [u64; 21]) };
    if now != kept {
        if name == "stub_unmaskable" {
            // Where nothing may be said: put back, and counted.
            unsafe { core::ptr::write_volatile(f as *mut [u64; 21], kept) };
            crate::own::frame_changed_unsaid();
        } else {
            crate::own::frame_changed(f as u64, &kept, &now);
        }
    }
    let mut tag = [0u8; 8];
    let short = name.strip_prefix("stub_").unwrap_or(name).as_bytes();
    tag[..short.len().min(8)].copy_from_slice(&short[..short.len().min(8)]);
    if let Some(l) = LAST.get(crate::percpu::core_index()) {
        l.what.store(u64::from_le_bytes(tag), Ordering::Relaxed);
        l.stopped_at.store(kept[16], Ordering::Relaxed);
        l.back_to.store(unsafe { (*f).rip }, Ordering::Relaxed);
        l.when.store(crate::time::cycles(), Ordering::Relaxed);
    }
}

/// For a fault: what this core last came back from.
fn say_last() {
    let Some(l) = LAST.get(crate::percpu::core_index()) else { return };
    let when = l.when.load(Ordering::Relaxed);
    if when == 0 {
        return;
    }
    let what = l.what.load(Ordering::Relaxed).to_le_bytes();
    let name = core::str::from_utf8(&what).unwrap_or("?").trim_end_matches('\0');
    serial_println!("  before     this core last came back into the kernel from `{}`: it had stopped it at {:#x} and gave back {:#x}, {} cycles before this",
        name, l.stopped_at.load(Ordering::Relaxed), l.back_to.load(Ordering::Relaxed), crate::time::cycles().saturating_sub(when));
}

trap_stub!(stub_timer -> timer_entry);
trap_stub!(stub_nudge -> nudge_entry);
trap_stub!(stub_shootdown -> shootdown);
trap_stub!(stub_spurious -> spurious);
trap_stub!(stub_unmaskable -> crate::ending::asked);

// One stub per device vector, written out by a macro rather than by
// hand, so that raising the count is one line here and not sixteen.
macro_rules! device_stubs {
    ($($n:literal => $stub:ident),*) => {
        $( trap_stub!($stub -> device::<$n>); )*
        static DEVICE_STUBS: [unsafe extern "C" fn(); DEVICE_COUNT] = [$($stub),*];
    };
}
device_stubs!(0 => stub_device0, 1 => stub_device1, 2 => stub_device2,
              3 => stub_device3, 4 => stub_device4, 5 => stub_device5,
              6 => stub_device6, 7 => stub_device7, 8 => stub_device8,
              9 => stub_device9, 10 => stub_device10, 11 => stub_device11,
              12 => stub_device12, 13 => stub_device13, 14 => stub_device14,
              15 => stub_device15);

fault_stub!(stub_divide_error -> on_divide_error, no_error);
fault_stub!(stub_invalid_opcode -> on_invalid_opcode, no_error);
fault_stub!(stub_general_protection -> on_general_protection, error);
fault_stub!(stub_page_fault -> on_page_fault, error);
fault_stub!(stub_double_fault -> on_double_fault, error);
fault_stub!(stub_machine_check -> on_machine_check, no_error);
fault_stub!(stub_debug -> on_debug, no_error);
fault_stub!(stub_breakpoint -> on_breakpoint, no_error);
fault_stub!(stub_fast_fail -> on_fast_fail, no_error);
fault_stub!(stub_x87 -> on_x87, no_error);
fault_stub!(stub_alignment -> on_alignment, error);
fault_stub!(stub_simd -> on_simd, no_error);

/// The processor has found something wrong in itself that it could not put
/// right (`mca.rs`). Whatever ran, a program or the kernel, may be wrong now.
extern "C" fn on_machine_check(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    crate::ending::fault_at(frame.rip, frame.rsp);
    let end = crate::ending::begin(crate::song::Chord::Faulted, false);
    serial_println!("");
    serial_println!("  === MACHINE CHECK ===");
    registers(unsafe { &*f });
    crate::ending::finish(end)
}

extern "C" fn on_debug(f: *mut Frame) -> ! {
    fault("debug trap", 1, f, false)
}

extern "C" fn on_x87(f: *mut Frame) -> ! {
    fault("x87 floating-point exception", 16, f, false)
}

extern "C" fn on_alignment(f: *mut Frame) -> ! {
    fault("alignment check", 17, f, true)
}

extern "C" fn on_simd(f: *mut Frame) -> ! {
    fault("SIMD floating-point exception", 19, f, false)
}

extern "C" fn on_divide_error(f: *mut Frame) -> ! {
    fault("divide error", 0, f, false)
}

extern "C" fn on_invalid_opcode(f: *mut Frame) -> ! {
    fault("invalid opcode", 6, f, false)
}

extern "C" fn on_general_protection(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    user_fault_returns("general protection fault", 13, f);
    if frame.cs & 3 == 0 && frame.rflags & 1 << 9 == 0 {
        crate::fence::catch_fault(format_args!("a general protection fault at {:#x}", frame.rip));
    }
    crate::ending::fault_at(frame.rip, frame.rsp);
    let end = crate::ending::begin(crate::song::Chord::Faulted, frame.rflags & 1 << 9 != 0);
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
    crate::ending::finish(end)
}

extern "C" fn on_double_fault(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    crate::ending::fault_at(frame.rip, frame.rsp);
    let end = crate::ending::begin(crate::song::Chord::Faulted, false);
    serial_println!("");
    serial_println!("  === DOUBLE FAULT ===");
    serial_println!("  the handler for the first fault faulted too.");
    registers(frame);
    crate::ending::finish(end)
}

extern "C" fn on_page_fault(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    // First, whether this is a page the program has and has not been
    // given yet: committed memory gets its frame on first touch, and a
    // guard page faults once (`vm.rs`). Either ring - the kernel writing
    // into a buffer a program just committed lands here too.
    let fenced = crate::fence::off();
    let found = crate::vm::fault(x86_64::registers::control::Cr2::read_raw(), frame.error,
                                 frame.cs & 3 == 3);
    crate::fence::on(fenced);
    match found {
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
    if frame.cs & 3 == 0 && frame.rflags & 1 << 9 == 0 {
        crate::fence::catch_fault(format_args!("a page fault at {:#x}, touching {:#x}", frame.rip,
            x86_64::registers::control::Cr2::read_raw()));
    }
    crate::ending::fault_at(frame.rip, frame.rsp);
    let end = crate::ending::begin(crate::song::Chord::Faulted, frame.rflags & 1 << 9 != 0);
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
    crate::ending::finish(end)
}

// ---- handlers -------------------------------------------------------

extern "C" fn on_breakpoint(f: *mut Frame) -> ! {
    if unsafe { (*f).cs } & 3 == 3 {
        // The processor has gone past the instruction. Windows says where
        // it is: the exception's address and the context's Rip are the
        // `int3` itself, and a handler that goes on steps over it.
        unsafe { (*f).rip -= 1 };
        fault("breakpoint", 3, f, false)
    }
    if EXPECT_BREAKPOINT.swap(0, Ordering::SeqCst) == 0 {
        serial_println!("  int3 at {:#x}", unsafe { (*f).rip });
    }
    unsafe { resume(f) }
}

/// `__fastfail`: a program that has found itself damaged and wants none of
/// its own code run again. No handler is offered it, as on Windows; it ends
/// with STATUS_STACK_BUFFER_OVERRUN whatever the reason was.
extern "C" fn on_fast_fail(f: *mut Frame) -> ! {
    let frame = unsafe { &*f };
    if frame.cs & 3 == 3 {
        open_the_output();
        serial_println!("");
        serial_println!("  fast fail {} at {:#x}: the program ended itself", frame.rcx as u32, frame.rip - 2);
        unwound(frame);
        unsafe { crate::user::kill_with("fast fail", 0xC000_0409) }
    }
    fault("fast fail", 6, f, false)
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
///
/// The swaps themselves are now the stub's (`trap_stub!`), on both
/// sides, decided by the saved code segment.
extern "C" fn timer_entry(f: *mut Frame) {
    let from_ring3 = unsafe { (*f).cs } & 3 != 0;
    if from_ring3 {
        // The program's registers are in `f` from here until the way
        // out below, and anyone suspending this thread may read them.
        crate::thread::came_from_user(f);
    }
    timer_body();
    if from_ring3 {
        back_to_user();
    }
}

/// Another core wants this thread in the kernel - it is being suspended
/// or its registers are wanted (`thread::hold_still`). Arriving was the
/// whole job; the way back out does the rest.
extern "C" fn nudge_entry(f: *mut Frame) {
    apic::eoi();
    if unsafe { (*f).cs } & 3 != 0 {
        crate::thread::came_from_user(f);
        back_to_user();
    }
}

/// The way back to ring 3 from an interrupt that arrived from it, or out
/// of the program for a thread told to end meanwhile.
///
/// A thread suspended while it ran parks here, the same as one suspended
/// in a system call parks on that call's way out. And a program told to
/// end while it was running in ring 3 - spinning, say, which never makes
/// a system call to find out - finds out here. The same way out as a
/// system call's: nothing of the kernel's is held at this point, and the
/// frame is simply abandoned.
fn back_to_user() {
    crate::thread::park_while_suspended();
    if crate::thread::leaving() {
        unsafe { crate::syscall::end_here() }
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
    crate::watch::beat();
    crate::smi::tick();
    crate::song::tick();
    crate::thread::preempt();
}

/// This core does nothing more, with interrupts off.
pub fn stop_for_good() -> ! {
    loop {
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}


extern "C" fn spurious(_f: *mut Frame) {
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
/// `swapgs` on the way back to ring 3, as the stubs do on the way in from
/// it. They did not until 2026-12-30: a fault was handled with the program's
/// block in GS, which was well for as long as nothing in it ever gave up the
/// core and every way out put GS right. Waiting for a lock gives up the core
/// since that day, and a thread that was not its program's first was let go
/// without; the next to have the core took a program's stack for the
/// kernel's.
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
        "test byte ptr [rsp + 8], 3",
        "jz 3f",
        "swapgs",
        "3:",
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

    // An address no page could ever be at faults this way too, and the
    // processor does not say which it was. Windows calls that an access
    // violation reading -1; only an instruction ring 3 may not use is a
    // privileged one.
    let (faulting, code) = match vector {
        14 => (Some(x86_64::registers::control::Cr2::read_raw()), code),
        13 if !privileged_at(frame.rip) => (Some(u64::MAX), code.or(Some(crate::seh::ACCESS_VIOLATION))),
        _ => (None, code),
    };
    let writing = vector == 14 && frame.error & 2 != 0;
    // The program's vector registers are still the processor's: the
    // kernel never touches them, so the fault left them as they were.
    // Saved whole - the upper halves of the YMM registers too, which an
    // extended CONTEXT carries to the handler and back (`seh.rs`).
    let mut fx = crate::xstate::Image::zeroed();
    unsafe { crate::xstate::save(fx.0.as_mut_ptr()) };
    let regs = crate::context::State::of(frame, &fx.0);
    let delivery = unsafe {
        crate::seh::deliver(
            dispatcher,
            code.unwrap_or_else(|| crate::seh::code_for(vector, frame.error)),
            faulting,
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

/// Whether the instruction there is one only the kernel may use.
fn privileged_at(rip: u64) -> bool {
    let mut bytes = [0u8; 15];
    let mut n = 0;
    while n < bytes.len() && crate::user::readable(rip + n as u64, 1) {
        bytes[n] = unsafe { ((rip + n as u64) as *const u8).read_volatile() };
        n += 1;
    }
    let mut b = bytes[..n].iter().copied().skip_while(|b| {
        matches!(b, 0x26 | 0x2E | 0x36 | 0x3E | 0x40..=0x4F | 0x64..=0x67 | 0xF0 | 0xF2 | 0xF3)
    });
    match b.next() {
        // INS, OUTS, IN, OUT, HLT, CLI, STI.
        Some(0x6C..=0x6F | 0xE4..=0xE7 | 0xEC..=0xEF | 0xF4 | 0xFA | 0xFB) => true,
        Some(0x0F) => match b.next() {
            // CLTS, INVD, WBINVD, MOV to and from control and debug
            // registers, WRMSR, RDMSR, SYSEXIT.
            Some(0x06 | 0x08 | 0x09 | 0x20..=0x23 | 0x30 | 0x32 | 0x35) => true,
            // SLDT and its group's LLDT and LTR; LGDT, LIDT, LMSW, INVLPG.
            Some(0x00) => b.next().is_some_and(|m| matches!(m >> 3 & 7, 2 | 3)),
            Some(0x01) => b.next().is_some_and(|m| m < 0xC0 && matches!(m >> 3 & 7, 2 | 3 | 6 | 7) || m == 0xF8),
            _ => false,
        },
        _ => false,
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
    crate::ending::fault_at(frame.rip, frame.rsp);
    let end = crate::ending::begin(crate::song::Chord::Faulted, frame.rflags & 1 << 9 != 0);
    serial_println!("");
    serial_println!("  === {} ===", what.to_uppercase());
    if has_error {
        serial_println!("  error code {:#x}", frame.error);
    }
    registers(frame);
    crate::ending::finish(end)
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
    // The instruction as it is in memory, and as it was built. The laptop
    // stopped at an invalid opcode where the kernel has a plain jump
    // (2026-12-31), and nothing said which of the two was there.
    if let Some((now, built)) = crate::own::instruction(f.rip) {
        let line = |b: &[u8; 16]| {
            let mut s = alloc::string::String::new();
            for v in b {
                let _ = core::fmt::Write::write_fmt(&mut s, format_args!(" {:02x}", v));
            }
            s
        };
        serial_println!("  there now {}", line(&now));
        match built {
            Some(b) if b == now => serial_println!("  as built    the same: memory holds what the kernel was made of"),
            Some(b) => serial_println!("  as built  {}   NOT the same: memory was changed", line(&b)),
            None => serial_println!("  as built    not to be had just now"),
        }
    }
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
    if let Some(n) = crate::smi::here() {
        serial_println!("  firmware   took this core away {} time(s) since it started (`smi.rs`)", n);
    }
    say_last();
    if let Some(line) = crate::cooling::last() {
        serial_println!("  cooling    {}", line);
    }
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
        |at| (crate::user::PE_SHIM..crate::user::HEAP).contains(&at),
        start,
        limit,
        |n, frame, how| {
            // Every frame is undone by its function's own table except
            // the one that steps over the shim, which has none; frames
            // after that one are still undone by their tables, from a
            // stack pointer the step found.
            let note = match how {
                Found::Leaf => "  (a leaf)",
                Found::Called => "  (called it)",
                Found::Crossed => "  (the shim's caller: found up the stack, after a call into the shim)",
                Found::Scanned => "  (found by scanning past the shim; no call into it seen there)",
                _ if scanned => "  (unwound, past the shim)",
                _ => "",
            };
            scanned |= matches!(how, Found::Crossed | Found::Scanned);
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

