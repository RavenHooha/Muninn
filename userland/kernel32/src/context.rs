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
//! Extended state is whatever the kernel enabled: x87 and SSE always,
//! and AVX's upper YMM halves on a processor with AVX, which Windows
//! enables whenever it can. `GetEnabledXStateFeatures` answers XCR0 as
//! the processor reports it. A CONTEXT asked for with XSTATE is laid
//! out the way Windows lays one out: the CONTEXT, a `CONTEXT_EX` after
//! it, and then, on a 64-byte boundary, an XSAVE header (its first word
//! the mask of components the CONTEXT carries) followed by each
//! component at its standard-layout offset less the 512 bytes the FXSAVE
//! region takes - so AVX is at header + 64. The kernel reads and writes
//! the same layout (its `context.rs`). On a processor without AVX there
//! is nothing beyond the legacy two, and a CONTEXT asking for XSTATE is
//! refused by `InitializeContext` as Windows refuses it there -
//! ERROR_NOT_SUPPORTED.

use super::*;
use core::sync::atomic::AtomicU64;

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
/// extended state.
const CONTEXT_EX_SIZE: usize = 24;

/// The two features every x64 processor's state has: x87 (0) and SSE
/// (1). Both live in the CONTEXT's `FltSave`.
const XSTATE_MASK_LEGACY: u64 = 3;
/// AVX (2): the upper halves of YMM0-15.
const XSTATE_MASK_AVX: u64 = 4;
const XSTATE_AVX: u32 = 2;
/// The extended state's length: the XSAVE header and AVX's 256 bytes,
/// AVX being the only component beyond the legacy two this kernel ever
/// enables.
const XSTATE_HEADER: usize = 64;
const YMM_LEN: usize = 256;
const CHUNK_LEN: usize = XSTATE_HEADER + YMM_LEN;

/// What XCR0 says is enabled, read once: CPUID's OSXSAVE bit is the
/// processor's copy of the kernel's CR4.OSXSAVE, and only when it is set
/// may XGETBV be asked. Without it, the legacy two.
pub fn enabled_features() -> u64 {
    static ENABLED: AtomicU64 = AtomicU64::new(0);
    let known = ENABLED.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let osxsave = core::arch::x86_64::__cpuid_count(1, 0).ecx & (1 << 27) != 0;
    let mask = if osxsave {
        let (lo, hi): (u32, u32);
        unsafe {
            core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") lo, out("edx") hi,
                             options(nostack, preserves_flags, nomem));
        }
        (hi as u64) << 32 | lo as u64
    } else {
        XSTATE_MASK_LEGACY
    };
    ENABLED.store(mask, Ordering::Relaxed);
    mask
}

/// The enabled features a CONTEXT carries in its extended part rather
/// than in `FltSave`: AVX, or nothing. Anything else the processor might
/// have enabled is masked off: this library does not lay it out.
fn extended() -> u64 {
    enabled_features() & XSTATE_MASK_AVX
}

/// A 64-byte-aligned XSAVE image, for loading or saving the YMM upper
/// halves of the calling thread.
#[repr(C, align(64))]
struct Image([u8; 1024]);

/// Where a CONTEXT's extended state is, if it has some this library can
/// use: XSTATE in its flags, a CONTEXT_EX after it that points back at
/// the CONTEXT, and room for every extended component.
///
/// Read past the CONTEXT only when the flags say XSTATE, as Windows does:
/// a CONTEXT that says so was laid out with its extension.
pub unsafe fn ext_chunk(context: *const u8) -> Option<*mut u8> {
    if extended() == 0 || context.is_null() {
        return None;
    }
    unsafe {
        let flags = (context.add(FLAGS) as *const u32).read_unaligned();
        if !wants(flags, XSTATE) {
            return None;
        }
        let ex = context.add(crate::CONTEXT_SIZE);
        let word = |at: usize| (ex.add(at) as *const u32).read_unaligned();
        let back = (-(crate::CONTEXT_SIZE as i32)) as u32;
        let offset = word(16) as i32;
        if word(0) != back || word(8) != back || word(12) != crate::CONTEXT_SIZE as u32
            || (word(20) as usize) < CHUNK_LEN || (offset as isize) < CONTEXT_EX_SIZE as isize
        {
            return None;
        }
        Some(ex.offset(offset as isize) as *mut u8)
    }
}

/// The calling thread's YMM upper halves into a CONTEXT's extended
/// state: the components its header asks for, those in their initial
/// state written as zeros and left out of the mask that comes back - the
/// kernel's `read_ext`, for this thread.
///
/// Correct only while nothing since the moment being described has
/// touched a YMM register - true in this library, which is built without
/// vector instructions, and at its entry points, which save the general
/// registers and FltSave without touching anything wider.
unsafe fn capture_ext(chunk: *mut u8) {
    unsafe {
        let asked = (chunk as *const u64).read_unaligned() & extended();
        let mut image = Image([0u8; 1024]);
        let mut have = 0;
        if asked & XSTATE_MASK_AVX != 0 {
            core::arch::asm!(
                "xsave [{at}]",
                at = in(reg) image.0.as_mut_ptr(),
                in("eax") XSTATE_MASK_AVX as u32,
                in("edx") 0u32,
                options(nostack, preserves_flags),
            );
            have = (image.0.as_ptr().add(512) as *const u64).read_unaligned() & asked;
            if have & XSTATE_MASK_AVX != 0 {
                core::ptr::copy_nonoverlapping(image.0.as_ptr().add(576), chunk.add(XSTATE_HEADER), YMM_LEN);
            } else {
                core::ptr::write_bytes(chunk.add(XSTATE_HEADER), 0, YMM_LEN);
            }
        }
        (chunk as *mut u64).write_unaligned(have);
        core::ptr::write_bytes(chunk.add(8), 0, XSTATE_HEADER - 8);
    }
}

/// The calling thread's YMM upper halves from a CONTEXT that carries
/// extended state, if it does: AVX from the CONTEXT where its header says
/// the CONTEXT carries it, its initial state where not - what XRSTOR
/// does with that header. MXCSR, which XRSTOR loads along with AVX, is
/// given its current value, so this changes nothing but the upper
/// halves. `RtlRestoreContext` calls it just before the jump, after
/// which nothing touches them.
pub unsafe fn restore_ext(context: *const u8) {
    unsafe {
        let Some(chunk) = ext_chunk(context) else { return };
        let carried = (chunk as *const u64).read_unaligned() & extended();
        let mut image = Image([0u8; 1024]);
        let p = image.0.as_mut_ptr();
        core::arch::asm!("stmxcsr [{at}]", at = in(reg) p.add(24), options(nostack, preserves_flags));
        (p.add(512) as *mut u64).write_unaligned(carried);
        if carried & XSTATE_MASK_AVX != 0 {
            core::ptr::copy_nonoverlapping(chunk.add(XSTATE_HEADER), p.add(576), YMM_LEN);
        }
        core::arch::asm!(
            "xrstor [{at}]",
            at = in(reg) p,
            in("eax") XSTATE_MASK_AVX as u32,
            in("edx") 0u32,
            options(nostack, preserves_flags),
        );
    }
}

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
                // The YMM upper halves are still the caller's: nothing
                // between the call and here is wider than a general
                // register.
                if let Some(chunk) = ext_chunk(context) {
                    capture_ext(chunk);
                }
                if flags & EXCEPTION_REQUEST != 0 {
                    // Not inside a system call, not in an exception.
                    (context.add(FLAGS) as *mut u32).write(flags | EXCEPTION_REPORTING);
                }
                return 1;
            }
            // Setting one's own registers is going there - with what was
            // not named carried over from the call, and TRUE in rax as
            // the call's answer unless rax was one of those named. The
            // YMM upper halves, if the CONTEXT carries them, are loaded
            // here and left alone by the jump, which only reloads the
            // low halves.
            copy_parts(captured, context, flags);
            if !wants(flags, INTEGER) {
                (captured.add(RAX) as *mut u64).write(1);
            }
            (captured.add(FLAGS) as *mut u32).write(CONTROL | INTEGER | SEGMENTS | FLOATING_POINT);
            restore_ext(context);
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

/// `Get`- and `SetThreadPriority`'s shared half: what the kernel has for
/// the thread, or None with the error set.
pub fn priority_call(thread: Handle, what: u64, value: u64) -> Option<i32> {
    const SYS_PRIORITY: u64 = 121;
    let which = if thread as isize == -2 { Some(u64::MAX) } else { crate::thread_of(thread) };
    // A priority is in the low half; a refusal is all ones.
    match which.map(|which| unsafe { call(SYS_PRIORITY, which, what, value) }) {
        Some(p) if p >> 32 == 0 => Some(p as u32 as i32),
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            None
        }
    }
}

// ---- sizing and picking apart a CONTEXT ---------------------------------------

/// How much a CONTEXT with these flags needs, aligned anywhere in the
/// buffer: the CONTEXT, its CONTEXT_EX, room to align the CONTEXT to
/// sixteen, and with XSTATE room to align the extended state to
/// sixty-four and the state itself.
fn context_length(xstate: bool) -> usize {
    let legacy = crate::CONTEXT_SIZE + CONTEXT_EX_SIZE + 15;
    if xstate { legacy + 63 + CHUNK_LEN } else { legacy }
}

/// `InitializeContext2`: lays a CONTEXT out in a buffer of the caller's,
/// aligned, with the flags set, or says how big the buffer must be.
///
/// With XSTATE the extended state follows on a 64-byte boundary, its
/// header zeroed: it carries nothing until `SetXStateFeaturesMask` says
/// which features to read or write. The compaction mask is not used:
/// every extended state here is in the standard layout, as Windows' are
/// unless the system runs XSAVEC compaction.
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
    let xstate = wants(flags, XSTATE);
    if xstate && extended() == 0 {
        // No extended state is enabled, as on a processor with none.
        set_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    let need = context_length(xstate);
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
        // for the first two; the third forward to the extended state,
        // or nothing.
        let ex = at.add(crate::CONTEXT_SIZE);
        let back = -(crate::CONTEXT_SIZE as i32);
        let (x_offset, x_length) = if xstate {
            let chunk = (ex as usize + CONTEXT_EX_SIZE + 63) & !63;
            core::ptr::write_bytes(chunk as *mut u8, 0, CHUNK_LEN);
            ((chunk - ex as usize) as i32, CHUNK_LEN as u32)
        } else {
            (0, 0)
        };
        let all = if xstate {
            crate::CONTEXT_SIZE as u32 + x_offset as u32 + x_length
        } else {
            (crate::CONTEXT_SIZE + CONTEXT_EX_SIZE) as u32
        };
        (ex as *mut i32).write_unaligned(back);
        (ex.add(4) as *mut u32).write_unaligned(all);
        (ex.add(8) as *mut i32).write_unaligned(back);
        (ex.add(12) as *mut u32).write_unaligned(crate::CONTEXT_SIZE as u32);
        (ex.add(16) as *mut i32).write_unaligned(x_offset);
        (ex.add(20) as *mut u32).write_unaligned(x_length);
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
/// XSTATE copies the extended features the source carries, which both
/// CONTEXTs must have room for.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyContext(destination: *mut u8, flags: u32, source: *const u8) -> i32 {
    if destination.is_null() || source.is_null() || flags & AMD64 == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let has = (source.add(FLAGS) as *const u32).read_unaligned();
        let parts = flags & 0x5F;
        if has & parts != parts {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let chunks = if wants(flags, XSTATE) {
            match (ext_chunk(source), ext_chunk(destination)) {
                (Some(from), Some(to)) => Some((from, to)),
                _ => {
                    set_error(ERROR_INVALID_PARAMETER);
                    return 0;
                }
            }
        } else {
            None
        };
        copy_parts(destination, source, flags);
        if let Some((from, to)) = chunks {
            let carried = (from as *const u64).read_unaligned() & extended();
            if carried & XSTATE_MASK_AVX != 0 {
                core::ptr::copy(from.add(XSTATE_HEADER), to.add(XSTATE_HEADER), YMM_LEN);
            }
            (to as *mut u64).write_unaligned(carried);
            core::ptr::write_bytes(to.add(8), 0, XSTATE_HEADER - 8);
        }
        let mine = (destination.add(FLAGS) as *const u32).read_unaligned();
        (destination.add(FLAGS) as *mut u32).write_unaligned(mine | AMD64 | parts);
    }
    1
}

/// XCR0: the features the kernel enabled - see the top of this file.
#[unsafe(no_mangle)]
pub extern "win64" fn GetEnabledXStateFeatures() -> u64 {
    enabled_features()
}

/// ntdll's name for the same question, asked about a mask.
#[unsafe(no_mangle)]
pub extern "win64" fn RtlGetEnabledExtendedFeatures(mask: u64) -> u64 {
    enabled_features() & mask
}

/// Where a feature's state is in a CONTEXT. The two legacy features live
/// in `FltSave`: the x87 part is its first 160 bytes, the SSE part its
/// sixteen XMM registers. AVX is in the extended state, for a CONTEXT
/// that has one. Any other feature is not enabled, so NULL.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8 {
    if context.is_null() {
        return core::ptr::null_mut();
    }
    let (at, len) = match feature {
        0 => (unsafe { context.add(FLT_SAVE) }, 160),
        1 => (unsafe { context.add(XMM0) }, 256),
        XSTATE_AVX => match unsafe { ext_chunk(context) } {
            Some(chunk) => (unsafe { chunk.add(XSTATE_HEADER) }, YMM_LEN as u32),
            None => return core::ptr::null_mut(),
        },
        _ => return core::ptr::null_mut(),
    };
    unsafe {
        if !length.is_null() {
            *length = len;
        }
    }
    at
}

/// Which features a CONTEXT carries: the legacy two when it carries its
/// floating-point part, and the extended features its header names -
/// which after `GetThreadContext` leaves out any that were in their
/// initial state, as Windows' does.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetXStateFeaturesMask(context: *const u8, mask: *mut u64) -> i32 {
    if context.is_null() || mask.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let flags = (context.add(FLAGS) as *const u32).read_unaligned();
        let mut m = if wants(flags, FLOATING_POINT) { XSTATE_MASK_LEGACY } else { 0 };
        if let Some(chunk) = ext_chunk(context) {
            m |= (chunk as *const u64).read_unaligned() & extended();
        }
        *mask = m;
    }
    1
}

/// Says which features a CONTEXT should carry. The legacy two are its
/// floating-point part; the extended ones are its header's mask, for a
/// CONTEXT laid out with extended state. A feature that is not enabled,
/// or an extended one asked of a CONTEXT with no room for it, is refused.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetXStateFeaturesMask(context: *mut u8, mask: u64) -> i32 {
    if context.is_null() || mask & !(XSTATE_MASK_LEGACY | extended()) != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let ext = mask & extended();
        let chunk = ext_chunk(context);
        match chunk {
            Some(chunk) => (chunk as *mut u64).write_unaligned(ext),
            None if ext != 0 => {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            None => {}
        }
        let flags = (context.add(FLAGS) as *const u32).read_unaligned();
        let flags = if mask & XSTATE_MASK_LEGACY != 0 {
            flags | FLOATING_POINT
        } else {
            flags & !(FLOATING_POINT & !AMD64)
        };
        (context.add(FLAGS) as *mut u32).write_unaligned(flags);
    }
    1
}
