//! Turning a processor fault into something a program can catch.
//!
//! A fault arrives in the kernel. The program that caused it may have
//! said it wants to handle one - `__try`/`__except` compiles to exactly
//! that claim - and the only way to give it the chance is to put the
//! program back in ring 3 somewhere else, with a description of what
//! happened, instead of ending it.
//!
//! So: build the two structures Windows defines, put them on the
//! program's own stack, point the instruction pointer at the dispatcher
//! the shim registered, and return from the interrupt. The program
//! resumes inside its own exception machinery with no idea it ever left.
//!
//! Everything above that - walking frames, finding a handler, running
//! `__finally` blocks, transferring control to a `__except` - happens in
//! ring 3, because it has to: unwinding means restoring a program's
//! registers and jumping into its code, and a kernel that did that would
//! be executing the program's choices with the program's bugs on its own
//! stack.
//!
//! What the kernel keeps is the table parsing, because it already had
//! it for fault reports and because a program whose tables are corrupt
//! should get a refusal rather than a kernel that followed them.

/// `CONTEXT`, as x86-64 Windows defines it. 1232 bytes, and the offsets
/// matter because a program allocates one and passes a pointer - this is
/// not a structure this system is free to lay out.
///
/// Only the general registers and the instruction pointer are read or
/// written. The vector state is part of the structure and is carried
/// rather than interpreted: a handler that inspects it sees whatever the
/// program had there, which is honest and is not the same as correct.
pub const CONTEXT_SIZE: usize = 1232;
const CONTEXT_RAX: usize = 0x78;
const CONTEXT_RIP: usize = 0xF8;
const CONTEXT_FLAGS: usize = 0x30;
/// `CONTEXT_AMD64 | CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_SEGMENTS`.
const CONTEXT_FULL: u32 = 0x0010_0007;

/// `EXCEPTION_RECORD`. 152 bytes, same reasoning.
pub const RECORD_SIZE: usize = 152;

/// The codes a processor fault turns into. These are NT status values
/// and a program compares against them by number, so they are written
/// out rather than named by a crate.
pub const ACCESS_VIOLATION: u32 = 0xC000_0005;
/// A guard page was touched, and is now an ordinary page (`vm.rs`).
pub const GUARD_PAGE_VIOLATION: u32 = 0x8000_0001;
pub const ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
pub const DIVIDE_BY_ZERO: u32 = 0xC000_0094;
pub const PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
pub const BREAKPOINT: u32 = 0x8000_0003;
pub const STACK_OVERFLOW: u32 = 0xC000_00FD;
pub const IN_PAGE_ERROR: u32 = 0xC000_0006;

/// Which fault became which code.
pub fn code_for(vector: u8, error: u64) -> u32 {
    match vector {
        3 => BREAKPOINT,
        0 => DIVIDE_BY_ZERO,
        6 => ILLEGAL_INSTRUCTION,
        13 => {
            // A general protection fault with no selector is usually a
            // privileged instruction or a non-canonical address; with
            // one it is a bad segment. Neither has a better code than
            // this, and `PRIVILEGED_INSTRUCTION` is what Windows
            // reports for the common case.
            let _ = error;
            PRIVILEGED_INSTRUCTION
        }
        14 => ACCESS_VIOLATION,
        _ => ILLEGAL_INSTRUCTION,
    }
}

/// What the program's registers were, in the order `Frame` holds them.
pub struct Registers {
    pub rip: u64,
    pub rsp: u64,
    pub rflags: u64,
    pub cs: u64,
    pub ss: u64,
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15 - the processor's
    /// own numbering, which is also the numbering the unwind codes use.
    pub reg: [u64; 16],
}

/// Puts an exception on a program's stack and says where to resume.
///
/// Returns everything the processor needs to resume in the dispatcher:
/// where to go, what stack to use, and the two pointers it is called
/// with. All four together, because working the addresses out twice is
/// two places to get the layout wrong.
///
/// Nothing if there is no room or the stack cannot be written, in which
/// case the program is ended - there is nowhere to tell it anything.
///
/// # Safety
/// The faulting process's tables must be active.
pub unsafe fn deliver(
    dispatcher: u64,
    code: u32,
    faulting_address: Option<u64>,
    writing: bool,
    regs: &Registers,
) -> Option<Delivery> {
    // Room for both structures and a little slack, below whatever the
    // program was using. Windows has no red zone, so the words just
    // below the stack pointer are free.
    const NEEDED: u64 = (CONTEXT_SIZE + RECORD_SIZE) as u64 + 128;
    let area = regs.rsp.checked_sub(NEEDED)? & !0xF;
    if !crate::user::writable(area, NEEDED) {
        return None;
    }

    unsafe {
        let context = area as *mut u8;
        core::ptr::write_bytes(context, 0, CONTEXT_SIZE);
        (context.add(CONTEXT_FLAGS) as *mut u32).write_unaligned(CONTEXT_FULL);
        for (i, v) in regs.reg.iter().enumerate() {
            (context.add(CONTEXT_RAX + i * 8) as *mut u64).write_unaligned(*v);
        }
        (context.add(CONTEXT_RIP) as *mut u64).write_unaligned(regs.rip);

        // The record goes above the context, which is 16-byte aligned
        // and a multiple of 16 long - so the record is aligned too.
        let record = context.add(CONTEXT_SIZE);
        core::ptr::write_bytes(record, 0, RECORD_SIZE);
        (record as *mut u32).write_unaligned(code);
        // Flags zero: this is a first chance at a continuable
        // exception. A non-continuable one would set bit 0, and nothing
        // here raises one.
        (record.add(16) as *mut u64).write_unaligned(regs.rip);
        if let Some(addr) = faulting_address {
            // An access violation carries two parameters: what was
            // attempted, and where. A handler that prints "tried to
            // write to 0x..." reads them from here.
            (record.add(24) as *mut u32).write_unaligned(2);
            (record.add(32) as *mut u64).write_unaligned(writing as u64);
            (record.add(40) as *mut u64).write_unaligned(addr);
        }

        // Called as a function, so the stack must look as it does just
        // after a `call`: a return address on top, and the pointer
        // eight off a sixteen-byte boundary. The return address is zero
        // because the dispatcher does not return - it either resumes the
        // program somewhere or ends it - and a zero is a clearer fault
        // than a plausible address if it ever tries.
        let top = (area - 64) & !0xF;
        let rsp = top - 8;
        if !crate::user::writable(rsp, 8) {
            return None;
        }
        (rsp as *mut u64).write_unaligned(0);

        // The arguments, which are the two structures, in the registers
        // the convention puts the first two in.
        Some(Delivery {
            rip: dispatcher,
            rsp,
            record: record as u64,
            context: context as u64,
        })
    }
}

/// What the processor needs to resume inside the program's own handler.
pub struct Delivery {
    pub rip: u64,
    pub rsp: u64,
    /// First argument: the `EXCEPTION_RECORD`.
    pub record: u64,
    /// Second argument: the `CONTEXT`.
    pub context: u64,
}
