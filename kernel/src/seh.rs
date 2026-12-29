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

/// `CONTEXT`, as x86-64 Windows defines it: `context.rs`, which is the
/// one place that lays one out - for an exception here and for
/// `GetThreadContext` alike. An exception's carries every part: the
/// general registers, the flags, the selectors, and the x87 and SSE
/// state as the processor held it at the fault - and on a processor with
/// AVX the YMM upper halves in the extension after it - so a handler
/// that looks at a vector register sees the program's and a dispatcher
/// that resumes with the context resumes with all of it.
pub const CONTEXT_SIZE: usize = crate::context::SIZE;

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
pub const SINGLE_STEP: u32 = 0x8000_0004;
pub const DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
pub const FLOAT_INVALID_OPERATION: u32 = 0xC000_0090;
pub const FLOAT_MULTIPLE_TRAPS: u32 = 0xC000_02B5;

/// Which fault became which code.
pub fn code_for(vector: u8, error: u64) -> u32 {
    match vector {
        3 => BREAKPOINT,
        0 => DIVIDE_BY_ZERO,
        6 => ILLEGAL_INSTRUCTION,
        13 => {
            // An instruction only the kernel may use. The other causes
            // are told apart where the fault is delivered
            // (`interrupts::privileged_at`).
            let _ = error;
            PRIVILEGED_INSTRUCTION
        }
        14 => ACCESS_VIOLATION,
        1 => SINGLE_STEP,
        16 => FLOAT_INVALID_OPERATION,
        17 => DATATYPE_MISALIGNMENT,
        19 => FLOAT_MULTIPLE_TRAPS,
        _ => ILLEGAL_INSTRUCTION,
    }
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
    regs: &crate::context::State,
) -> Option<Delivery> {
    // Room for both structures and a little slack, below whatever the
    // program was using. Windows has no red zone, so the words just
    // below the stack pointer are free.
    //
    // With extended state (AVX) the context is an extended one, laid out
    // as `InitializeContext` lays one out: the CONTEXT on a 64-byte
    // boundary, its CONTEXT_EX straight after, and the XSAVE header and
    // the YMM upper halves on the next 64-byte boundary. Its flags say
    // XSTATE, so a handler that resumes with it (`RtlRestoreContext`)
    // gets back every register the fault interrupted, not just the low
    // halves, and a handler that looks finds them with
    // `LocateXStateFeature`.
    let extended = crate::xstate::extended() != 0;
    let context_len = if extended {
        CONTEXT_SIZE + crate::context::XSTATE_FROM_EX + crate::context::CHUNK_LEN
    } else {
        CONTEXT_SIZE
    };
    let needed = (context_len + RECORD_SIZE) as u64 + 128;
    let rsp = regs.reg[4];
    let area = rsp.checked_sub(needed)? & !0x3F;
    if !crate::user::writable(area, needed) {
        return None;
    }

    unsafe {
        let context = area as *mut u8;
        let whole = crate::context::delivered(regs);
        core::ptr::copy_nonoverlapping(whole.as_ptr(), context, CONTEXT_SIZE);
        if extended {
            let ex = context.add(CONTEXT_SIZE);
            let ex_bytes = crate::context::context_ex();
            core::ptr::copy_nonoverlapping(ex_bytes.as_ptr(), ex, ex_bytes.len());
            // Every enabled extended component asked for, so the chunk
            // comes back with what is in use.
            let mut chunk = [0u8; crate::context::CHUNK_LEN];
            chunk[0..8].copy_from_slice(&crate::xstate::extended().to_le_bytes());
            crate::context::read_ext(&mut chunk, regs.fx);
            let at = ex.add(crate::context::XSTATE_FROM_EX);
            // The gap between the CONTEXT_EX and the 64-byte boundary.
            core::ptr::write_bytes(ex.add(ex_bytes.len()), 0,
                                   crate::context::XSTATE_FROM_EX - ex_bytes.len());
            core::ptr::copy_nonoverlapping(chunk.as_ptr(), at, chunk.len());
        }

        // The record goes above the context, which is 16-byte aligned
        // and a multiple of 16 long - so the record is aligned too.
        let record = context.add(context_len);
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
        } else if code == BREAKPOINT {
            // One parameter, zero: a plain breakpoint.
            (record.add(24) as *mut u32).write_unaligned(1);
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
