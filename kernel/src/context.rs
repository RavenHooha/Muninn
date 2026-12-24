//! A program's registers as Windows' `CONTEXT` describes them.
//!
//! One layout and one fill, for everything that hands a program its
//! registers: an exception delivered to its dispatcher (`seh.rs`), and
//! `GetThreadContext` / `SetThreadContext` on another of its threads
//! (`SYS_CONTEXT`). The structure is Windows' to define - a program
//! allocates one and passes a pointer - so the offsets below are its
//! offsets, from the x64 `CONTEXT` in winnt.h's documented layout.
//!
//! `ContextFlags` says which parts a caller wants, and only those are
//! read or written:
//!
//! - CONTROL: `rip`, `rsp`, `rflags`, and the code and stack selectors;
//! - INTEGER: the other fifteen general registers;
//! - SEGMENTS: the data selectors;
//! - FLOATING_POINT: the x87 and SSE state, as the 512-byte `FXSAVE`
//!   image Windows calls `XMM_SAVE_AREA32` (`FltSave`, which `Xmm0` to
//!   `Xmm15` overlay), and `MxCsr` beside it;
//! - DEBUG_REGISTERS: zeros - no thread here has a breakpoint register
//!   set, and a write is ignored;
//! - XSTATE: the components beyond those two that the kernel enabled
//!   (`xstate.rs`) - AVX's upper halves of YMM0-15, or nothing on a
//!   processor without AVX. They are not in the CONTEXT proper but in
//!   the extension `InitializeContext` lays out after it: a 24-byte
//!   `CONTEXT_EX` (three offset/length pairs - the whole thing, the
//!   legacy CONTEXT, the extended state) and then the extended state
//!   itself, which is an XSAVE header (its first word the mask of
//!   components carried, the rest zero) followed by each component at
//!   its standard-layout offset less the 512 bytes the FXSAVE region
//!   would have taken - AVX at +64. `read_ext` and `write_ext` are the
//!   two directions; a delivered exception carries one (`seh.rs`).

use crate::interrupts::Frame;

pub const SIZE: usize = 1232;

pub const AMD64: u32 = 0x0010_0000;
pub const CONTROL: u32 = AMD64 | 0x01;
pub const INTEGER: u32 = AMD64 | 0x02;
pub const SEGMENTS: u32 = AMD64 | 0x04;
pub const FLOATING_POINT: u32 = AMD64 | 0x08;
pub const DEBUG_REGISTERS: u32 = AMD64 | 0x10;
pub const XSTATE: u32 = AMD64 | 0x40;

/// `CONTEXT_EX`, straight after the CONTEXT.
pub const CONTEXT_EX_SIZE: usize = 24;
/// Where the extended state starts, counted from the CONTEXT_EX, in
/// every extended context this kernel lays out: the first 64-byte
/// boundary after it, for a CONTEXT that starts on one. 0x4D0 + 0x30 =
/// 0x500.
pub const XSTATE_FROM_EX: usize = 0x30;
/// The extended state's length: the header and AVX's 256 bytes.
pub const CHUNK_LEN: usize = 64 + crate::xstate::YMM_LEN;
/// Where AVX is in it.
const CHUNK_YMM: usize = 64;
/// What the kernel hands an exception dispatcher: everything a handler
/// could want to look at or resume with.
pub const DELIVERED: u32 = CONTROL | INTEGER | SEGMENTS | FLOATING_POINT;

/// Asked for by a caller who wants to know whether the thread was inside
/// a system call; answered with the two below.
const EXCEPTION_REQUEST: u32 = 0x4000_0000;
const EXCEPTION_REPORTING: u32 = 0x8000_0000;
const SERVICE_ACTIVE: u32 = 0x1000_0000;

const FLAGS: usize = 0x30;
const MXCSR: usize = 0x34;
const SEG_CS: usize = 0x38;
const SEG_DS: usize = 0x3A;
const SEG_ES: usize = 0x3C;
const SEG_FS: usize = 0x3E;
const SEG_GS: usize = 0x40;
const SEG_SS: usize = 0x42;
const EFLAGS: usize = 0x44;
const DR0: usize = 0x48;
/// Rax first, then the rest in the processor's numbering - rcx, rdx,
/// rbx, rsp, rbp, rsi, rdi, r8 to r15 - eight bytes apart.
const RAX: usize = 0x78;
const RSP: usize = 0x98;
const RIP: usize = 0xF8;
const FLT_SAVE: usize = 0x100;
/// MXCSR's place inside an FXSAVE image, and the mask of its writable
/// bits beside it.
const FX_MXCSR: usize = 24;
const FX_MXCSR_MASK: usize = 28;

/// The selectors a Windows program sees on x64 Windows, reported rather
/// than this kernel's own.
///
/// This GDT's user code selector is 0x23 - which on Windows is the
/// 32-bit compatibility-mode selector, and the very number programs
/// compare `SegCs` against to tell a WOW64 thread from a native one. So
/// the CONTEXT carries Windows' numbers: 0x33 for code, 0x2B for stack
/// and data, 0x53 for FS. Nothing loads them back; a write's selectors
/// are ignored and the thread keeps the real ones (see `apply`).
const WIN_CS: u16 = 0x33;
const WIN_DATA: u16 = 0x2B;
const WIN_FS: u16 = 0x53;

/// The RFLAGS bits a program may set through a CONTEXT: carry, parity,
/// adjust, zero, sign, direction, overflow - the arithmetic flags and
/// DF, which is everything an ordinary instruction sequence changes.
///
/// Not the trap flag or alignment check: a CONTEXT is not the way a
/// program turns on single-stepping or alignment faults here, and a
/// thread that never asked for either should not start taking them
/// because a CONTEXT carried a stale bit. (Both now reach the program as
/// exceptions if it sets them itself - they used to stop the machine.) Not IOPL, NT, RF or VM, which are privileges or
/// processor bookkeeping. And interrupts always on, which a thread in
/// ring 3 always is.
const USER_FLAGS: u64 = 0x0CD5;
const ALWAYS_FLAGS: u64 = 0x0202;

/// Where user space ends. Anything at or above this in `rip` or `rsp`
/// is refused by `apply`: an `iretq` to a non-canonical address faults
/// in ring 0, on the kernel's side of the return, and a fault there
/// halts the machine.
const USER_END: u64 = 0x0000_8000_0000_0000;

/// The MXCSR bits this processor lets software set, from its own
/// `fxsave` image - 0xFFBF, the architectural default, only when the
/// processor reports none. Asked once. Not a constant, because 0xFFBF
/// leaves out DAZ (bit 6), which every processor this runs on supports
/// and a game running with flush-to-zero and denormals-are-zero relies
/// on; masking with the default would turn DAZ off behind its back.
pub fn mxcsr_writable() -> u32 {
    use core::sync::atomic::{AtomicU32, Ordering};
    static MASK: AtomicU32 = AtomicU32::new(0);
    let known = MASK.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    #[repr(C, align(16))]
    struct Image([u8; 512]);
    let mut image = Image([0u8; 512]);
    unsafe {
        core::arch::asm!("fxsave [{at}]", at = in(reg) image.0.as_mut_ptr(),
                         options(nostack, preserves_flags));
    }
    let mask = match get32(&image.0, FX_MXCSR_MASK) {
        0 => 0xFFBF,
        mask => mask,
    };
    MASK.store(mask, Ordering::Relaxed);
    mask
}

/// A thread's registers as they stood when it last left ring 3.
pub struct State<'a> {
    /// Processor numbering: rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi,
    /// r8..r15.
    pub reg: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    /// Its vector registers, as one save image (`xstate.rs`): the FXSAVE
    /// region first, then the XSAVE header and the YMM upper halves.
    pub fx: &'a [u8; crate::xstate::AREA],
    /// Inside a system call - in which case `rcx` and `r11` hold its
    /// return address and flags, because `syscall` put them there, and
    /// that is also what Windows reports for them.
    pub in_call: bool,
}

impl<'a> State<'a> {
    pub fn of(frame: &Frame, fx: &'a [u8; crate::xstate::AREA]) -> State<'a> {
        State {
            reg: frame.numbered(),
            rip: frame.rip,
            rflags: frame.rflags,
            fx,
            in_call: frame.from_syscall(),
        }
    }
}

fn put16(ctx: &mut [u8; SIZE], at: usize, v: u16) {
    ctx[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(ctx: &mut [u8; SIZE], at: usize, v: u32) {
    ctx[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(ctx: &mut [u8; SIZE], at: usize, v: u64) {
    ctx[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn get32(ctx: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(ctx[at..at + 4].try_into().unwrap())
}

fn get64(ctx: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(ctx[at..at + 8].try_into().unwrap())
}

/// The ContextFlags a CONTEXT carries.
pub fn flags_of(ctx: &[u8; SIZE]) -> u32 {
    get32(ctx, FLAGS)
}

/// Whether `flags` asks for `part`. The AMD64 bit has to be there too: a
/// CONTEXT whose flags lack it is some other architecture's, and none of
/// its parts are this one's.
fn wants(flags: u32, part: u32) -> bool {
    flags & part == part
}

/// Writes the parts of `ctx` that `flags` names from `s`, and leaves the
/// rest as they were. `ContextFlags` comes back as asked, plus what
/// Windows adds when asked whether the thread was in a system call.
pub fn fill(ctx: &mut [u8; SIZE], flags: u32, s: &State) {
    if wants(flags, CONTROL) {
        put64(ctx, RIP, s.rip);
        put64(ctx, RSP, s.reg[4]);
        put32(ctx, EFLAGS, s.rflags as u32);
        put16(ctx, SEG_CS, WIN_CS);
        put16(ctx, SEG_SS, WIN_DATA);
    }
    if wants(flags, INTEGER) {
        for (i, v) in s.reg.iter().enumerate() {
            if i != 4 {
                put64(ctx, RAX + i * 8, *v);
            }
        }
    }
    if wants(flags, SEGMENTS) {
        put16(ctx, SEG_DS, WIN_DATA);
        put16(ctx, SEG_ES, WIN_DATA);
        put16(ctx, SEG_FS, WIN_FS);
        put16(ctx, SEG_GS, WIN_DATA);
    }
    if wants(flags, FLOATING_POINT) {
        ctx[FLT_SAVE..FLT_SAVE + 512].copy_from_slice(&s.fx[..512]);
        put32(ctx, MXCSR, get32(s.fx, FX_MXCSR));
    }
    if wants(flags, DEBUG_REGISTERS) {
        // Dr0-Dr3, Dr6, Dr7.
        for i in 0..6 {
            put64(ctx, DR0 + i * 8, 0);
        }
    }
    let mut out = flags;
    if flags & EXCEPTION_REQUEST != 0 {
        out |= EXCEPTION_REPORTING;
        if s.in_call {
            out |= SERVICE_ACTIVE;
        }
    }
    put32(ctx, FLAGS, out);
}

/// The whole CONTEXT an exception dispatcher is handed: zeroed, then
/// every part filled. Its flags say XSTATE too when there is extended
/// state, which the caller lays out after it (`seh.rs`) - as Windows'
/// exception contexts do on a processor with AVX.
pub fn delivered(s: &State) -> [u8; SIZE] {
    let mut ctx = [0u8; SIZE];
    let flags = if crate::xstate::extended() != 0 { DELIVERED | XSTATE } else { DELIVERED };
    fill(&mut ctx, flags, s);
    ctx
}

/// The CONTEXT_EX for an extended context laid out this kernel's way:
/// the extended state `XSTATE_FROM_EX` past it and `CHUNK_LEN` long.
pub fn context_ex() -> [u8; CONTEXT_EX_SIZE] {
    let mut ex = [0u8; CONTEXT_EX_SIZE];
    let back = -(SIZE as i32);
    let all = (SIZE + XSTATE_FROM_EX + CHUNK_LEN) as u32;
    ex[0..4].copy_from_slice(&back.to_le_bytes());
    ex[4..8].copy_from_slice(&all.to_le_bytes());
    ex[8..12].copy_from_slice(&back.to_le_bytes());
    ex[12..16].copy_from_slice(&(SIZE as u32).to_le_bytes());
    ex[16..20].copy_from_slice(&(XSTATE_FROM_EX as i32).to_le_bytes());
    ex[20..24].copy_from_slice(&(CHUNK_LEN as u32).to_le_bytes());
    ex
}

/// Fills a CONTEXT's extended state from a thread's save image: the
/// enabled components among those its header's mask asks for. A
/// component in its initial state is written as zeros and left out of
/// the mask that comes back, which is how Windows says "not in use";
/// one not asked for is not written at all.
pub fn read_ext(chunk: &mut [u8; CHUNK_LEN], fx: &[u8; crate::xstate::AREA]) {
    use crate::xstate::{AVX, YMM_HI, YMM_LEN};
    let asked = get64(chunk, 0) & crate::xstate::extended();
    let have = asked & crate::xstate::components(fx);
    if asked & AVX != 0 {
        let to = &mut chunk[CHUNK_YMM..CHUNK_YMM + YMM_LEN];
        if have & AVX != 0 {
            to.copy_from_slice(&fx[YMM_HI..YMM_HI + YMM_LEN]);
        } else {
            to.fill(0);
        }
    }
    chunk[0..8].copy_from_slice(&have.to_le_bytes());
    // The rest of the header: zero, the standard form.
    chunk[8..64].fill(0);
}

/// Writes a CONTEXT's extended state into a thread's save image. Every
/// enabled extended component is set: from the CONTEXT where its mask
/// bit says the CONTEXT carries it, to its initial state where not -
/// what XRSTOR does with the same header. Bits for components that are
/// not enabled are ignored, never passed on.
pub fn write_ext(chunk: &[u8; CHUNK_LEN], fx: &mut [u8; crate::xstate::AREA]) {
    use crate::xstate::{AVX, YMM_HI, YMM_LEN};
    let ext = crate::xstate::extended();
    let carried = get64(chunk, 0) & ext;
    let mut bv = crate::xstate::components(fx) & !ext;
    if ext & AVX != 0 {
        let to = &mut fx[YMM_HI..YMM_HI + YMM_LEN];
        if carried & AVX != 0 {
            to.copy_from_slice(&chunk[CHUNK_YMM..CHUNK_YMM + YMM_LEN]);
            bv |= AVX;
        } else {
            to.fill(0);
        }
    }
    crate::xstate::set_components(fx, bv);
}

/// Writes the parts of `ctx` its flags name into a stopped thread's
/// trap frame and vector image, checked so that nothing written can
/// give ring 3 a privilege or make the way back fault in ring 0.
/// Returns whether the vector image changed, or None - with nothing
/// written - for a CONTEXT that cannot be honoured.
///
/// - `rip` and `rsp` must be user addresses; a CONTEXT naming anything
///   else is refused (Windows would let the thread fault on its way
///   back; here that fault would be the kernel's).
/// - `rflags` keeps only the bits in `USER_FLAGS`, with interrupts on.
/// - The selectors are not taken: the thread goes back on the user code
///   and stack selectors it came from.
/// - MXCSR keeps only the bits the processor says are writable, because
///   `fxrstor` of any other bit faults - in ring 0, on the way back.
/// - The debug registers and the data selectors are ignored.
///
/// A system call's frame is marked to go back with `iretq`, so that
/// every register written - `rcx` and `r11` too - is the one the thread
/// resumes with; and when the general registers were written, marked so
/// that the call's answer does not replace the `rax` written here
/// (`syscall::dispatch`). The call itself still acts on the arguments
/// it was made with: it runs on a copy taken before anyone could write.
pub fn apply(ctx: &[u8; SIZE], frame: &mut Frame, fx: &mut [u8; crate::xstate::AREA]) -> Option<bool> {
    let flags = flags_of(ctx);
    if wants(flags, CONTROL) && (get64(ctx, RIP) >= USER_END || get64(ctx, RSP) >= USER_END) {
        return None;
    }
    let mut touched = false;
    if wants(flags, INTEGER) {
        let mut reg = frame.numbered();
        for (i, v) in reg.iter_mut().enumerate() {
            if i != 4 {
                *v = get64(ctx, RAX + i * 8);
            }
        }
        frame.set_numbered(&reg);
        touched = true;
    }
    if wants(flags, CONTROL) {
        frame.rip = get64(ctx, RIP);
        frame.rsp = get64(ctx, RSP);
        frame.rflags = (get32(ctx, EFLAGS) as u64 & USER_FLAGS) | ALWAYS_FLAGS;
        frame.cs = crate::user::USER_CS;
        frame.ss = crate::user::USER_SS;
        touched = true;
    }
    if frame.from_syscall() {
        if wants(flags, INTEGER) {
            frame.error = crate::interrupts::REWRITTEN;
        } else if touched && frame.error == crate::interrupts::FROM_SYSCALL {
            frame.error = crate::interrupts::RESTORE_ALL;
        }
    }
    if wants(flags, FLOATING_POINT) {
        let writable = mxcsr_writable();
        // The mask field is the processor's, not the program's: kept.
        let mask_bytes: [u8; 4] = fx[FX_MXCSR_MASK..FX_MXCSR_MASK + 4].try_into().unwrap();
        fx[..512].copy_from_slice(&ctx[FLT_SAVE..FLT_SAVE + 512]);
        fx[FX_MXCSR_MASK..FX_MXCSR_MASK + 4].copy_from_slice(&mask_bytes);
        // `MxCsr` at 0x34 is the one a program edits; FltSave carries a
        // copy, and the two only disagree when a program changed one.
        let mxcsr = get32(ctx, MXCSR) & writable;
        fx[FX_MXCSR..FX_MXCSR + 4].copy_from_slice(&mxcsr.to_le_bytes());
        // And the header told the x87 and SSE parts are in the image
        // now. A thread whose XMM registers were all zero when it was
        // saved may have had SSE's bit clear, and XRSTOR would then put
        // the registers back to zero rather than read what was written.
        let bv = crate::xstate::components(fx) | crate::xstate::X87 | crate::xstate::SSE;
        crate::xstate::set_components(fx, bv);
        return Some(true);
    }
    Some(false)
}
