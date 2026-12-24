//! A thread's registers: `GetThreadContext`, `SetThreadContext`, and the
//! extended-context calls that size and pick apart a CONTEXT.
//!
//! Another thread's registers are the kernel's to read - it holds the
//! thread still and fills the CONTEXT from the thread's trap frame and
//! saved vector registers (the kernel's `context.rs`, `SYS_CONTEXT`).
//! The calling thread's own are not anywhere the kernel could read them:
//! they are in the processor, so they are taken here, at the call, the
//! way `RtlCaptureContext` takes them.
//!
//! Extended state is the x87 and SSE state and nothing more. The kernel
//! does not turn on XSAVE or AVX, so `GetEnabledXStateFeatures` answers
//! the two legacy features, and a CONTEXT asking for XSTATE is refused
//! by `InitializeContext` the way Windows refuses it on a processor
//! without any - ERROR_NOT_SUPPORTED.

use super::*;

const ERROR_NOACCESS: u32 = 998;
const ERROR_SIGNAL_REFUSED: u32 = 156;
const ERROR_ACCESS_DENIED: u32 = 5;

const SYS_CONTEXT: u64 = 92;
/// What the kernel answers, besides 0 and REFUSED (see its
/// `SYS_CONTEXT` and `SYS_SUSPEND`).
const BAD_CONTEXT: u64 = u64::MAX - 1;
const THREAD_GONE: u64 = u64::MAX - 2;
const BAD_VALUES: u64 = u64::MAX - 3;
const TOO_SUSPENDED: u64 = u64::MAX - 1;

const AMD64: u32 = 0x0010_0000;
const CONTROL: u32 = AMD64 | 0x01;
const INTEGER: u32 = AMD64 | 0x02;
const SEGMENTS: u32 = AMD64 | 0x04;
const FLOATING_POINT: u32 = AMD64 | 0x08;
const DEBUG_REGISTERS: u32 = AMD64 | 0x10;
const XSTATE: u32 = AMD64 | 0x40;
const EXCEPTION_REQUEST: u32 = 0x4000_0000;
const EXCEPTION_REPORTING: u32 = 0x8000_0000;

const FLAGS: usize = 0x30;
const MXCSR: usize = 0x34;
const EFLAGS: usize = 0x44;
const RAX: usize = 0x78;
const RSP: usize = 0x98;
const RIP: usize = 0xF8;
const FLT_SAVE: usize = 0x100;
const XMM0: usize = 0x1A0;

/// `CONTEXT_EX`, which `InitializeContext` puts straight after the
/// CONTEXT: three (offset, length) pairs, offsets counted from the
/// CONTEXT_EX itself - the whole thing, the legacy CONTEXT, and the
/// extended state, which here is always empty.
const CONTEXT_EX_SIZE: usize = 24;

/// The two features the processor's state has here: x87 (0) and SSE (1).
const XSTATE_MASK_LEGACY: u64 = 3;

/// Whether `flags` asks for `part` (the AMD64 bit included).
fn wants(flags: u32, part: u32) -> bool {
    flags & part == part
}

/// Copies the parts `flags` names from one CONTEXT to another, leaving
/// the rest of the destination alone. The one definition of which bytes
/// belong to which part, for `CopyContext` and for this thread's own
/// registers.
unsafe fn copy_parts(dst: *mut u8, src: *const u8, flags: u32) {
    let span = |from: usize, len: usize| unsafe {
        core::ptr::copy(src.add(from), dst.add(from), len);
    };
    if wants(flags, CONTROL) {
        span(RIP, 8);
        span(RSP, 8);
        span(EFLAGS, 4);
        span(0x38, 2); // SegCs
        span(0x42, 2); // SegSs
    }
    if wants(flags, INTEGER) {
        span(RAX, RSP - RAX);
        span(RSP + 8, RIP - (RSP + 8));
    }
    if wants(flags, SEGMENTS) {
        span(0x3A, 8); // SegDs, SegEs, SegFs, SegGs
    }
    if wants(flags, FLOATING_POINT) {
        span(MXCSR, 4);
        span(FLT_SAVE, 512);
    }
    if wants(flags, DEBUG_REGISTERS) {
        span(0x48, 0x30); // Dr0-Dr3, Dr6, Dr7
    }
}

/// Whether a handle names the calling thread: the pseudo-handle, or a
/// real handle to it.
fn is_me(thread: Handle) -> bool {
    if thread as isize == -2 {
        return true;
    }
    let me = unsafe { call(SYS_SELF, 0, 0, 0) }.wrapping_sub(1);
    crate::thread_of(thread) == Some(me)
}

// The two calls, as their first instructions: the caller's registers
// taken into a CONTEXT on this stack before anything has moved them, so
// that asking about one's own thread gets the state at the call - what
// `RtlCaptureContext` would have recorded there - and then the part that
// can be Rust, `context_body`, with that CONTEXT as a third argument and
// which call it is as a fourth.
//
// 0x538 bytes keeps the stack sixteen-byte aligned for the call (it
// arrives eight off) and holds the shadow space, a CONTEXT at 0x40, and
// nothing else.
//
// The symbol lines are passed whole, so tools/mkshim.py's check finds the
// two names in the source.
macro_rules! capturing_entry {
    ($globl:literal, $label:literal, $write:literal) => {
        core::arch::global_asm!(
            $globl,
            $label,
            "sub rsp, 0x538",
            "mov [rsp + 0x40 + 0x78], rax",
            "lea rax, [rsp + 0x40]",
            "mov [rax + 0x80], rcx",
            "mov [rax + 0x88], rdx",
            "mov [rax + 0x90], rbx",
            "mov [rax + 0xa0], rbp",
            "mov [rax + 0xa8], rsi",
            "mov [rax + 0xb0], rdi",
            "mov [rax + 0xb8], r8",
            "mov [rax + 0xc0], r9",
            "mov [rax + 0xc8], r10",
            "mov [rax + 0xd0], r11",
            "mov [rax + 0xd8], r12",
            "mov [rax + 0xe0], r13",
            "mov [rax + 0xe8], r14",
            "mov [rax + 0xf0], r15",
            "pushfq",
            "pop r10",
            "mov [rax + 0x44], r10d",
            "mov r10, [rsp + 0x538]",
            "mov [rax + 0xf8], r10",
            "lea r10, [rsp + 0x540]",
            "mov [rax + 0x98], r10",
            "stmxcsr [rax + 0x34]",
            "fxsave [rax + 0x100]",
            "mov word ptr [rax + 0x38], 0x33",
            "mov word ptr [rax + 0x3a], 0x2b",
            "mov word ptr [rax + 0x3c], 0x2b",
            "mov word ptr [rax + 0x3e], 0x53",
            "mov word ptr [rax + 0x40], 0x2b",
            "mov word ptr [rax + 0x42], 0x2b",
            "mov r8, rax",
            concat!("mov r9d, ", $write),
            "call {body}",
            "add rsp, 0x538",
            "ret",
            body = sym context_body,
        );
    };
}

capturing_entry!(".globl GetThreadContext", "GetThreadContext:", "0");
capturing_entry!(".globl SetThreadContext", "SetThreadContext:", "1");

/// Both calls past their first instructions. `captured` is the calling
/// thread's registers at the call, as a CONTEXT with every part filled.
unsafe extern "win64" fn context_body(thread: Handle, context: *mut u8, captured: *mut u8, write: u32) -> i32 {
    if context.is_null() || (context as usize) % 16 != 0 {
        // Windows' alignment check, and the code it reports for it.
        set_error(ERROR_NOACCESS);
        return 0;
    }
    let flags = unsafe { (context.add(FLAGS) as *const u32).read() };
    if is_me(thread) {
        unsafe {
            if write == 0 {
                copy_parts(context, captured, flags);
                if flags & EXCEPTION_REQUEST != 0 {
                    // Not inside a system call, not in an exception.
                    (context.add(FLAGS) as *mut u32).write(flags | EXCEPTION_REPORTING);
                }
                return 1;
            }
            // Setting one's own registers is going there - with what was
            // not named carried over from the call, and TRUE in rax as
            // the call's answer unless rax was one of those named.
            copy_parts(captured, context, flags);
            if !wants(flags, INTEGER) {
                (captured.add(RAX) as *mut u64).write(1);
            }
            (captured.add(FLAGS) as *mut u32).write(CONTROL | INTEGER | SEGMENTS | FLOATING_POINT);
            crate::RtlRestoreContext(captured, core::ptr::null_mut())
        }
    }
    let Some(which) = crate::thread_of(thread) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    match unsafe { call(SYS_CONTEXT, which, write as u64, context as u64) } {
        0 => 1,
        BAD_CONTEXT => {
            set_error(ERROR_NOACCESS);
            0
        }
        THREAD_GONE => {
            set_error(ERROR_ACCESS_DENIED);
            0
        }
        BAD_VALUES => {
            set_error(ERROR_INVALID_PARAMETER);
            0
        }
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

/// `SuspendThread` and `ResumeThread`'s shared half: the kernel's count,
/// the count before as the answer, (DWORD)-1 for failure.
pub fn suspend_call(thread: Handle, more: bool) -> u32 {
    let which = if thread as isize == -2 {
        u64::MAX
    } else {
        match crate::thread_of(thread) {
            Some(which) => which,
            None => {
                set_error(ERROR_INVALID_HANDLE);
                return u32::MAX;
            }
        }
    };
    match unsafe { call(crate::SYS_SUSPEND, which, more as u64, 0) } {
        REFUSED => {
            set_error(ERROR_INVALID_HANDLE);
            u32::MAX
        }
        // Past MAXIMUM_SUSPEND_COUNT, 127: Windows' code for it.
        TOO_SUSPENDED if more => {
            set_error(ERROR_SIGNAL_REFUSED);
            u32::MAX
        }
        was => was as u32,
    }
}

// ---- sizing and picking apart a CONTEXT ---------------------------------------

/// How much a CONTEXT with these flags needs, aligned anywhere in the
/// buffer: the CONTEXT, its CONTEXT_EX, and room to align to sixteen.
fn context_length() -> usize {
    crate::CONTEXT_SIZE + CONTEXT_EX_SIZE + 15
}

/// `InitializeContext2`: lays a CONTEXT out in a buffer of the caller's,
/// aligned, with the flags set, or says how big the buffer must be.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeContext2(
    buffer: *mut c_void,
    flags: u32,
    context: *mut *mut u8,
    length: *mut u32,
    _compaction: u64,
) -> i32 {
    if length.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & AMD64 == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if wants(flags, XSTATE) {
        // No extended state is enabled, as on a processor with none.
        set_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    let need = context_length();
    unsafe {
        if buffer.is_null() || (*length as usize) < need {
            *length = need as u32;
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        let at = ((buffer as usize + 15) & !15) as *mut u8;
        core::ptr::write_bytes(at, 0, crate::CONTEXT_SIZE);
        (at.add(FLAGS) as *mut u32).write(flags);
        // CONTEXT_EX: All, Legacy, XState - offsets back to the CONTEXT
        // for the first two, nothing for the third.
        let ex = at.add(crate::CONTEXT_SIZE);
        let back = -(crate::CONTEXT_SIZE as i32);
        (ex as *mut i32).write_unaligned(back);
        (ex.add(4) as *mut u32).write_unaligned((crate::CONTEXT_SIZE + CONTEXT_EX_SIZE) as u32);
        (ex.add(8) as *mut i32).write_unaligned(back);
        (ex.add(12) as *mut u32).write_unaligned(crate::CONTEXT_SIZE as u32);
        (ex.add(16) as *mut i32).write_unaligned(0);
        (ex.add(20) as *mut u32).write_unaligned(0);
        if !context.is_null() {
            *context = at;
        }
        *length = need as u32;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeContext(
    buffer: *mut c_void,
    flags: u32,
    context: *mut *mut u8,
    length: *mut u32,
) -> i32 {
    unsafe { InitializeContext2(buffer, flags, context, length, 0) }
}

/// `CopyContext`: the parts `flags` names, from one CONTEXT to another.
/// A part the source does not have is refused, as Windows refuses it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyContext(destination: *mut u8, flags: u32, source: *const u8) -> i32 {
    if destination.is_null() || source.is_null() || flags & AMD64 == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let has = (source.add(FLAGS) as *const u32).read_unaligned();
        let parts = flags & 0x5F & !0x40;
        if has & parts != parts || wants(flags, XSTATE) {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        copy_parts(destination, source, flags);
        let mine = (destination.add(FLAGS) as *const u32).read_unaligned();
        (destination.add(FLAGS) as *mut u32).write_unaligned(mine | AMD64 | parts);
    }
    1
}

/// x87 and SSE, and nothing else: see the top of this file.
#[unsafe(no_mangle)]
pub extern "win64" fn GetEnabledXStateFeatures() -> u64 {
    XSTATE_MASK_LEGACY
}

/// Where a feature's state is in a CONTEXT. The two legacy features live
/// in `FltSave`: the x87 part is its first 160 bytes, the SSE part its
/// sixteen XMM registers. Any other feature is not enabled, so NULL.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8 {
    if context.is_null() {
        return core::ptr::null_mut();
    }
    let (at, len) = match feature {
        0 => (FLT_SAVE, 160),
        1 => (XMM0, 256),
        _ => return core::ptr::null_mut(),
    };
    unsafe {
        if !length.is_null() {
            *length = len;
        }
        context.add(at)
    }
}

/// Which features a CONTEXT carries: the legacy two when it carries its
/// floating-point part.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetXStateFeaturesMask(context: *const u8, mask: *mut u64) -> i32 {
    if context.is_null() || mask.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let flags = (context.add(FLAGS) as *const u32).read_unaligned();
        *mask = if wants(flags, FLOATING_POINT) { XSTATE_MASK_LEGACY } else { 0 };
    }
    1
}

/// Says which features a CONTEXT should carry. Only the legacy two
/// exist, and asking for them is asking for the floating-point part.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetXStateFeaturesMask(context: *mut u8, mask: u64) -> i32 {
    if context.is_null() || mask & !XSTATE_MASK_LEGACY != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let flags = (context.add(FLAGS) as *const u32).read_unaligned();
        let flags = if mask != 0 { flags | FLOATING_POINT } else { flags & !(FLOATING_POINT & !AMD64) };
        (context.add(FLAGS) as *mut u32).write_unaligned(flags);
    }
    1
}
