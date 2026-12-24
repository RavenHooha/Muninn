//! The upper halves of the YMM registers, kept exactly.
//!
//! A processor whose CPUID advertises AVX runs Windows with AVX turned
//! on, and programs built for Windows use it - Wwise's sound engine from
//! a function's prologue, Burst-compiled code wherever it picked an AVX2
//! path. The kernel now enables XSAVE and AVX and saves the whole of
//! every thread's vector state, so this checks the whole of it, byte for
//! byte:
//!
//! - what the processor says, said everywhere: CPUID's OSXSAVE, XGETBV,
//!   `GetEnabledXStateFeatures`, `RtlGetEnabledExtendedFeatures` and
//!   `IsProcessorFeaturePresent` for XSAVE, AVX and AVX2 all agree, and
//!   a processor that has AVX has it enabled;
//! - six threads on several cores fill all sixteen YMM registers with
//!   patterns, then spin (so the timer takes the core from them), sleep
//!   or yield, and check every byte - hundreds of times over, with some
//!   rounds in the "upper halves all zero" state that XSAVE records as
//!   not in use;
//! - `GetThreadContext` with CONTEXT_XSTATE on a suspended thread, on
//!   this core and another, and on one asleep in a call, reads the exact
//!   YMM values, and `SetThreadContext` writes them and the thread sees
//!   them; a write without XSTATE leaves the upper halves alone;
//! - an exception handler is handed an extended context with the upper
//!   halves in it, and the values it writes there are the ones the
//!   program resumes with, whatever the handler did to the registers;
//! - `GetThreadContext` on one's own thread reads the upper halves at
//!   the call, and `RtlRestoreContext` with an extended context puts
//!   them back.
//!
//! On a processor (or an emulator's CPU model) without AVX the AVX cases
//! cannot run; then the answers above must all say "no AVX", the legacy
//! state must still survive switching, and it exits 200 to say only that
//! much was checked. Exits 0 if every answer was right; otherwise prints
//! `WRONG - ` and which, and exits with a number that says which too.

#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn CreateThread(
        security: *mut c_void, stack_size: u64, routine: *mut c_void,
        parameter: *mut c_void, flags: u32, thread_id: *mut u32,
    ) -> Handle;
    fn CreateRemoteThreadEx(
        process: Handle, security: *mut c_void, stack_size: usize, routine: *mut c_void,
        parameter: *mut c_void, flags: u32, attributes: *mut c_void, thread_id: *mut u32,
    ) -> Handle;
    fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut c_void, flags: u32, attribute: usize, value: *mut c_void, size: usize,
        previous: *mut c_void, returned: *mut usize,
    ) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn ResumeThread(thread: Handle) -> u32;
    fn SuspendThread(thread: Handle) -> u32;
    fn GetThreadContext(thread: Handle, context: *mut u8) -> i32;
    fn SetThreadContext(thread: Handle, context: *const u8) -> i32;
    fn InitializeContext(buffer: *mut c_void, flags: u32, context: *mut *mut u8, length: *mut u32) -> i32;
    fn CopyContext(destination: *mut u8, flags: u32, source: *const u8) -> i32;
    fn GetEnabledXStateFeatures() -> u64;
    fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8;
    fn GetXStateFeaturesMask(context: *mut u8, mask: *mut u64) -> i32;
    fn SetXStateFeaturesMask(context: *mut u8, mask: u64) -> i32;
    fn IsProcessorFeaturePresent(feature: u32) -> i32;
    fn AddVectoredExceptionHandler(first: u32, handler: *mut c_void) -> *mut c_void;
    fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn RtlCaptureContext(context: *mut u8);
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn CreateEventA(security: *mut c_void, manual: i32, initial: i32, name: *const u8) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn Sleep(ms: u32);
    fn GetTickCount() -> u32;
    fn GetLastError() -> u32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

const CONTEXT_AMD64: u32 = 0x0010_0000;
const CONTEXT_CONTROL: u32 = CONTEXT_AMD64 | 1;
const CONTEXT_INTEGER: u32 = CONTEXT_AMD64 | 2;
const CONTEXT_FLOATING_POINT: u32 = CONTEXT_AMD64 | 8;
const CONTEXT_XSTATE: u32 = CONTEXT_AMD64 | 0x40;
const C_FLAGS: usize = 0x30;
const C_RIP: usize = 0xF8;
const C_XMM0: usize = 0x1A0;
const XSTATE_MASK_AVX: u64 = 4;

/// Bytes of YMM0-15 as this file lays them out: register i at 32 * i,
/// its low half first.
const YMM_BYTES: usize = 512;

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

#[allow(suspicious_runtime_symbol_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(value as u8) };
    }
    dst
}

#[allow(suspicious_runtime_symbol_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    for i in 0..n {
        unsafe { dst.add(i).write_volatile(src.add(i).read_volatile()) };
    }
    dst
}

#[allow(suspicious_runtime_symbol_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

fn say(text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn hex(label: &[u8], n: u64) {
    let mut digits = [0u8; 18];
    digits[0] = b'0';
    digits[1] = b'x';
    for i in 0..16 {
        let d = ((n >> ((15 - i) * 4)) & 0xF) as u8;
        digits[2 + i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
    }
    say(label);
    say(&digits);
    say(b"\n");
}

fn number(label: &[u8], n: u64) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut v = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(label);
    say(&digits[i..]);
    say(b"\n");
}

fn fail(what: &[u8], code: u32) -> ! {
    say(b"  WRONG - ");
    say(what);
    say(b"\n");
    unsafe { ExitProcess(code) }
}

fn this_core() -> u32 {
    let mut aux = 0u32;
    unsafe { core::arch::x86_64::__rdtscp(&mut aux) };
    aux
}

fn get64(c: *const u8, at: usize) -> u64 {
    unsafe { (c.add(at) as *const u64).read_unaligned() }
}

fn put32(c: *mut u8, at: usize, v: u32) {
    unsafe { (c.add(at) as *mut u32).write_unaligned(v) }
}

fn get32(c: *const u8, at: usize) -> u32 {
    unsafe { (c.add(at) as *const u32).read_unaligned() }
}

fn read(at: *const u64) -> u64 {
    unsafe { at.read_volatile() }
}

fn write(at: *mut u64, v: u64) {
    unsafe { at.write_volatile(v) }
}

/// A pattern nothing would hold by accident: splitmix64.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Sixteen YMM registers' worth of pattern for `seed`.
fn pattern(into: &mut [u8; YMM_BYTES], seed: u64) {
    for q in 0..YMM_BYTES / 8 {
        let v = mix(seed.wrapping_mul(1000).wrapping_add(q as u64)) | 1;
        into[q * 8..q * 8 + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// The first byte at which two register images differ, as (register,
/// byte), or None.
fn differ(a: &[u8; YMM_BYTES], b: &[u8; YMM_BYTES], uppers_only: bool, lows_only: bool) -> Option<(usize, usize)> {
    for i in 0..YMM_BYTES {
        let upper = i % 32 >= 16;
        if (uppers_only && !upper) || (lows_only && upper) {
            continue;
        }
        if a[i] != b[i] {
            return Some((i / 32, i % 32));
        }
    }
    None
}

fn report_difference(what: &[u8], at: (usize, usize), code: u32) -> ! {
    number(b"  register ymm", at.0 as u64);
    number(b"  byte ", at.1 as u64);
    fail(what, code)
}

// ---- what the processor says -----------------------------------------------------

/// XCR0 as ring 3 reads it, when CPUID's OSXSAVE says it may.
fn xcr0() -> Option<u64> {
    let osxsave = core::arch::x86_64::__cpuid_count(1, 0).ecx & (1 << 27) != 0;
    if !osxsave {
        return None;
    }
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") lo, out("edx") hi,
                         options(nostack, preserves_flags, nomem));
    }
    Some((hi as u64) << 32 | lo as u64)
}

fn kernel32() -> Handle {
    unsafe { GetModuleHandleA(b"kernel32.dll\0".as_ptr()) }
}

/// Whether AVX can be used here, with every source agreeing.
fn what_the_processor_says() -> bool {
    let one = core::arch::x86_64::__cpuid_count(1, 0);
    let max = core::arch::x86_64::__cpuid_count(0, 0).eax;
    let seven_ebx = if max >= 7 { core::arch::x86_64::__cpuid_count(7, 0).ebx } else { 0 };
    let has_xsave = one.ecx & (1 << 26) != 0;
    let has_avx = one.ecx & (1 << 28) != 0;
    let osxsave = one.ecx & (1 << 27) != 0;
    let xcr0 = xcr0();
    hex(b"  cpuid 1 ecx     ", one.ecx as u64);
    hex(b"  xcr0            ", xcr0.unwrap_or(0));

    // A processor with XSAVE has it turned on, and one with AVX has AVX
    // turned on: that is the bug this program exists for.
    if has_xsave && !osxsave {
        fail(b"the processor has XSAVE and the kernel did not enable it", 10);
    }
    let enabled = xcr0.unwrap_or(3);
    if has_avx && enabled & 6 != 6 {
        fail(b"the processor has AVX and XCR0 does not enable its state", 11);
    }
    if enabled & 3 != 3 || enabled & !7 != 0 {
        hex(b"  xcr0 ", enabled);
        fail(b"XCR0 enables something other than x87, SSE and AVX", 12);
    }
    let avx = osxsave && has_avx && enabled & 6 == 6;
    let avx2 = avx && seven_ebx & (1 << 5) != 0;
    unsafe {
        if GetEnabledXStateFeatures() != enabled {
            hex(b"  GetEnabledXStateFeatures ", GetEnabledXStateFeatures());
            fail(b"GetEnabledXStateFeatures disagrees with XGETBV", 13);
        }
        let f = GetProcAddress(kernel32(), b"RtlGetEnabledExtendedFeatures\0".as_ptr());
        if f.is_null() {
            fail(b"RtlGetEnabledExtendedFeatures is not there", 14);
        }
        let f: extern "system" fn(u64) -> u64 = core::mem::transmute(f);
        if f(u64::MAX) != enabled || f(XSTATE_MASK_AVX) != enabled & XSTATE_MASK_AVX {
            fail(b"RtlGetEnabledExtendedFeatures disagrees with XGETBV", 15);
        }
        let pf = |n: u32| IsProcessorFeaturePresent(n) != 0;
        if pf(17) != osxsave {
            fail(b"IsProcessorFeaturePresent(XSAVE_ENABLED) disagrees with CPUID", 16);
        }
        if pf(39) != avx {
            fail(b"IsProcessorFeaturePresent(AVX) disagrees with CPUID and XGETBV", 17);
        }
        if pf(40) != avx2 {
            fail(b"IsProcessorFeaturePresent(AVX2) disagrees with CPUID and XGETBV", 18);
        }
        if pf(41) {
            fail(b"IsProcessorFeaturePresent says AVX-512, which is never enabled", 19);
        }
        if pf(6) != (one.edx & (1 << 25) != 0) || pf(10) != (one.edx & (1 << 26) != 0) {
            fail(b"IsProcessorFeaturePresent disagrees with CPUID about SSE or SSE2", 20);
        }
    }
    say(if avx {
        b"  CPUID, XGETBV, GetEnabledXStateFeatures and IsProcessorFeaturePresent agree: AVX on\n" as &[u8]
    } else {
        b"  CPUID, XGETBV, GetEnabledXStateFeatures and IsProcessorFeaturePresent agree: no AVX here\n"
    });
    avx
}

// ---- the assembly ------------------------------------------------------------------
//
// Everything between loading the registers and reading them back is in
// one function, with no compiled code in between: compiled code would use
// the XMM registers itself. Each saves the low halves of XMM6-15, which
// the calling convention says survive a call, and puts them back after
// a `vzeroupper`.

/// `ymm_round(pattern, out, sleep, how)`: YMM0-15 from `pattern`, then
/// `how`'s low 32 bits of `pause` iterations, then `sleep(how >> 32 &
/// 0x7FFFFFFF)` unless that is 0x7FFFFFFF, then YMM0-15 to `out`. With
/// bit 63 of `how` set the registers are loaded the legacy way after a
/// `vzeroupper` - low halves from the pattern, upper halves zero, the
/// state XSAVE records as "AVX not in use".
#[unsafe(naked)]
unsafe extern "win64" fn ymm_round(_pattern: *const u8, _out: *mut u8, _sleep: usize, _how: u64) {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rsi, rcx",
        "mov rdi, rdx",
        "mov rbx, r8",
        "mov r12, r9",
        "bt r12, 63",
        "jc 5f",
        "vmovdqu ymm0, [rsi + 0]",
        "vmovdqu ymm1, [rsi + 32]",
        "vmovdqu ymm2, [rsi + 64]",
        "vmovdqu ymm3, [rsi + 96]",
        "vmovdqu ymm4, [rsi + 128]",
        "vmovdqu ymm5, [rsi + 160]",
        "vmovdqu ymm6, [rsi + 192]",
        "vmovdqu ymm7, [rsi + 224]",
        "vmovdqu ymm8, [rsi + 256]",
        "vmovdqu ymm9, [rsi + 288]",
        "vmovdqu ymm10, [rsi + 320]",
        "vmovdqu ymm11, [rsi + 352]",
        "vmovdqu ymm12, [rsi + 384]",
        "vmovdqu ymm13, [rsi + 416]",
        "vmovdqu ymm14, [rsi + 448]",
        "vmovdqu ymm15, [rsi + 480]",
        "jmp 6f",
        "5:",
        "vzeroupper",
        "movdqu xmm0, [rsi + 0]",
        "movdqu xmm1, [rsi + 32]",
        "movdqu xmm2, [rsi + 64]",
        "movdqu xmm3, [rsi + 96]",
        "movdqu xmm4, [rsi + 128]",
        "movdqu xmm5, [rsi + 160]",
        "movdqu xmm6, [rsi + 192]",
        "movdqu xmm7, [rsi + 224]",
        "movdqu xmm8, [rsi + 256]",
        "movdqu xmm9, [rsi + 288]",
        "movdqu xmm10, [rsi + 320]",
        "movdqu xmm11, [rsi + 352]",
        "movdqu xmm12, [rsi + 384]",
        "movdqu xmm13, [rsi + 416]",
        "movdqu xmm14, [rsi + 448]",
        "movdqu xmm15, [rsi + 480]",
        "6:",
        "mov eax, r12d",
        "test eax, eax",
        "jz 8f",
        "7:",
        "pause",
        "dec eax",
        "jnz 7b",
        "8:",
        "mov rcx, r12",
        "shr rcx, 32",
        "and ecx, 0x7FFFFFFF",
        "cmp ecx, 0x7FFFFFFF",
        "je 9f",
        "call rbx",
        "9:",
        "vmovdqu [rdi + 0], ymm0",
        "vmovdqu [rdi + 32], ymm1",
        "vmovdqu [rdi + 64], ymm2",
        "vmovdqu [rdi + 96], ymm3",
        "vmovdqu [rdi + 128], ymm4",
        "vmovdqu [rdi + 160], ymm5",
        "vmovdqu [rdi + 192], ymm6",
        "vmovdqu [rdi + 224], ymm7",
        "vmovdqu [rdi + 256], ymm8",
        "vmovdqu [rdi + 288], ymm9",
        "vmovdqu [rdi + 320], ymm10",
        "vmovdqu [rdi + 352], ymm11",
        "vmovdqu [rdi + 384], ymm12",
        "vmovdqu [rdi + 416], ymm13",
        "vmovdqu [rdi + 448], ymm14",
        "vmovdqu [rdi + 480], ymm15",
        "vzeroupper",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
    )
}

/// The same with the legacy instructions only, for a processor without
/// AVX: XMM0-15's low halves from `pattern` and back to `out`.
#[unsafe(naked)]
unsafe extern "win64" fn xmm_round(_pattern: *const u8, _out: *mut u8, _sleep: usize, _how: u64) {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rsi, rcx",
        "mov rdi, rdx",
        "mov rbx, r8",
        "mov r12, r9",
        "movdqu xmm0, [rsi + 0]",
        "movdqu xmm1, [rsi + 32]",
        "movdqu xmm2, [rsi + 64]",
        "movdqu xmm3, [rsi + 96]",
        "movdqu xmm4, [rsi + 128]",
        "movdqu xmm5, [rsi + 160]",
        "movdqu xmm6, [rsi + 192]",
        "movdqu xmm7, [rsi + 224]",
        "movdqu xmm8, [rsi + 256]",
        "movdqu xmm9, [rsi + 288]",
        "movdqu xmm10, [rsi + 320]",
        "movdqu xmm11, [rsi + 352]",
        "movdqu xmm12, [rsi + 384]",
        "movdqu xmm13, [rsi + 416]",
        "movdqu xmm14, [rsi + 448]",
        "movdqu xmm15, [rsi + 480]",
        "mov eax, r12d",
        "test eax, eax",
        "jz 8f",
        "7:",
        "pause",
        "dec eax",
        "jnz 7b",
        "8:",
        "mov rcx, r12",
        "shr rcx, 32",
        "and ecx, 0x7FFFFFFF",
        "cmp ecx, 0x7FFFFFFF",
        "je 9f",
        "call rbx",
        "9:",
        "movdqu [rdi + 0], xmm0",
        "movdqu [rdi + 32], xmm1",
        "movdqu [rdi + 64], xmm2",
        "movdqu [rdi + 96], xmm3",
        "movdqu [rdi + 128], xmm4",
        "movdqu [rdi + 160], xmm5",
        "movdqu [rdi + 192], xmm6",
        "movdqu [rdi + 224], xmm7",
        "movdqu [rdi + 256], xmm8",
        "movdqu [rdi + 288], xmm9",
        "movdqu [rdi + 320], xmm10",
        "movdqu [rdi + 352], xmm11",
        "movdqu [rdi + 384], xmm12",
        "movdqu [rdi + 416], xmm13",
        "movdqu [rdi + 448], xmm14",
        "movdqu [rdi + 480], xmm15",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
    )
}

/// A worker's block, reached by offset from the assembly.
#[repr(C, align(64))]
struct Worker {
    /// 0: what to load.
    input: [u8; YMM_BYTES],
    /// 512: what it found itself holding at the end.
    output: [u8; YMM_BYTES],
    /// 1024: set once the registers are loaded.
    ready: u64,
    /// 1032: set to let a spinner stop.
    stop: u64,
    /// 1040: the core it ran on, from `rdtscp`.
    core: u64,
    /// 1048: the event a waiter waits on.
    event: u64,
    /// 1056: `WaitForSingleObject`.
    wait: u64,
    /// 1064: 0 to spin, 1 to wait.
    mode: u64,
    /// 1072: where the `ud2` is, for the exception case.
    fault_at: u64,
    _pad: [u64; 7],
}

impl Worker {
    const fn empty() -> Worker {
        Worker {
            input: [0; YMM_BYTES], output: [0; YMM_BYTES], ready: 0, stop: 0, core: 0,
            event: 0, wait: 0, mode: 0, fault_at: 0, _pad: [0; 7],
        }
    }
}

/// A thread's routine: its core into `core`, YMM0-15 from `input`,
/// `ready`, then spin until `stop` (mode 0) or wait on `event` (mode 1),
/// then YMM0-15 into `output`.
#[unsafe(naked)]
unsafe extern "win64" fn ymm_worker(_block: u64) -> u32 {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rbx, rcx",
        "rdtscp",
        "mov [rbx + 1040], rcx",
        "vmovdqu ymm0, [rbx + 0]",
        "vmovdqu ymm1, [rbx + 32]",
        "vmovdqu ymm2, [rbx + 64]",
        "vmovdqu ymm3, [rbx + 96]",
        "vmovdqu ymm4, [rbx + 128]",
        "vmovdqu ymm5, [rbx + 160]",
        "vmovdqu ymm6, [rbx + 192]",
        "vmovdqu ymm7, [rbx + 224]",
        "vmovdqu ymm8, [rbx + 256]",
        "vmovdqu ymm9, [rbx + 288]",
        "vmovdqu ymm10, [rbx + 320]",
        "vmovdqu ymm11, [rbx + 352]",
        "vmovdqu ymm12, [rbx + 384]",
        "vmovdqu ymm13, [rbx + 416]",
        "vmovdqu ymm14, [rbx + 448]",
        "vmovdqu ymm15, [rbx + 480]",
        "mov qword ptr [rbx + 1024], 1",
        "cmp qword ptr [rbx + 1064], 0",
        "jne 3f",
        "2:",
        "pause",
        "cmp qword ptr [rbx + 1032], 0",
        "je 2b",
        "jmp 4f",
        "3:",
        "mov rcx, [rbx + 1048]",
        "mov edx, 0xFFFFFFFF",
        "call [rbx + 1056]",
        "4:",
        "vmovdqu [rbx + 512 + 0], ymm0",
        "vmovdqu [rbx + 512 + 32], ymm1",
        "vmovdqu [rbx + 512 + 64], ymm2",
        "vmovdqu [rbx + 512 + 96], ymm3",
        "vmovdqu [rbx + 512 + 128], ymm4",
        "vmovdqu [rbx + 512 + 160], ymm5",
        "vmovdqu [rbx + 512 + 192], ymm6",
        "vmovdqu [rbx + 512 + 224], ymm7",
        "vmovdqu [rbx + 512 + 256], ymm8",
        "vmovdqu [rbx + 512 + 288], ymm9",
        "vmovdqu [rbx + 512 + 320], ymm10",
        "vmovdqu [rbx + 512 + 352], ymm11",
        "vmovdqu [rbx + 512 + 384], ymm12",
        "vmovdqu [rbx + 512 + 416], ymm13",
        "vmovdqu [rbx + 512 + 448], ymm14",
        "vmovdqu [rbx + 512 + 480], ymm15",
        "vzeroupper",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "xor eax, eax",
        "ret",
    )
}

/// YMM0-15 from `input`, then an invalid instruction, then YMM0-15 into
/// `output` - wherever the exception handler sent it back to.
#[unsafe(naked)]
unsafe extern "win64" fn ymm_fault(_block: *mut Worker) {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rbx, rcx",
        "lea rax, [rip + 3f]",
        "mov [rbx + 1072], rax",
        "vmovdqu ymm0, [rbx + 0]",
        "vmovdqu ymm1, [rbx + 32]",
        "vmovdqu ymm2, [rbx + 64]",
        "vmovdqu ymm3, [rbx + 96]",
        "vmovdqu ymm4, [rbx + 128]",
        "vmovdqu ymm5, [rbx + 160]",
        "vmovdqu ymm6, [rbx + 192]",
        "vmovdqu ymm7, [rbx + 224]",
        "vmovdqu ymm8, [rbx + 256]",
        "vmovdqu ymm9, [rbx + 288]",
        "vmovdqu ymm10, [rbx + 320]",
        "vmovdqu ymm11, [rbx + 352]",
        "vmovdqu ymm12, [rbx + 384]",
        "vmovdqu ymm13, [rbx + 416]",
        "vmovdqu ymm14, [rbx + 448]",
        "vmovdqu ymm15, [rbx + 480]",
        "3:",
        "ud2",
        "vmovdqu [rbx + 512 + 0], ymm0",
        "vmovdqu [rbx + 512 + 32], ymm1",
        "vmovdqu [rbx + 512 + 64], ymm2",
        "vmovdqu [rbx + 512 + 96], ymm3",
        "vmovdqu [rbx + 512 + 128], ymm4",
        "vmovdqu [rbx + 512 + 160], ymm5",
        "vmovdqu [rbx + 512 + 192], ymm6",
        "vmovdqu [rbx + 512 + 224], ymm7",
        "vmovdqu [rbx + 512 + 256], ymm8",
        "vmovdqu [rbx + 512 + 288], ymm9",
        "vmovdqu [rbx + 512 + 320], ymm10",
        "vmovdqu [rbx + 512 + 352], ymm11",
        "vmovdqu [rbx + 512 + 384], ymm12",
        "vmovdqu [rbx + 512 + 416], ymm13",
        "vmovdqu [rbx + 512 + 448], ymm14",
        "vmovdqu [rbx + 512 + 480], ymm15",
        "vzeroupper",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
    )
}

/// The upper half of every YMM register set to all ones, the low halves
/// of 1-15 untouched (0 is caller-saved): what a handler that used AVX
/// itself would leave behind.
#[unsafe(naked)]
unsafe extern "win64" fn ymm_clobber_uppers() {
    naked_asm!(
        "vpcmpeqb xmm0, xmm0, xmm0",
        "vinsertf128 ymm0, ymm0, xmm0, 1",
        "vinsertf128 ymm1, ymm1, xmm0, 1",
        "vinsertf128 ymm2, ymm2, xmm0, 1",
        "vinsertf128 ymm3, ymm3, xmm0, 1",
        "vinsertf128 ymm4, ymm4, xmm0, 1",
        "vinsertf128 ymm5, ymm5, xmm0, 1",
        "vinsertf128 ymm6, ymm6, xmm0, 1",
        "vinsertf128 ymm7, ymm7, xmm0, 1",
        "vinsertf128 ymm8, ymm8, xmm0, 1",
        "vinsertf128 ymm9, ymm9, xmm0, 1",
        "vinsertf128 ymm10, ymm10, xmm0, 1",
        "vinsertf128 ymm11, ymm11, xmm0, 1",
        "vinsertf128 ymm12, ymm12, xmm0, 1",
        "vinsertf128 ymm13, ymm13, xmm0, 1",
        "vinsertf128 ymm14, ymm14, xmm0, 1",
        "vinsertf128 ymm15, ymm15, xmm0, 1",
        "ret",
    )
}

/// YMM0-15 from `input`, then `GetThreadContext(GetCurrentThread(),
/// context)` through `call`, its answer into `ready`.
#[unsafe(naked)]
unsafe extern "win64" fn ymm_own_context(_block: *mut Worker, _context: *mut u8, _call: usize) {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rbx, rcx",
        "mov rsi, rdx",
        "mov rdi, r8",
        "vmovdqu ymm0, [rbx + 0]",
        "vmovdqu ymm1, [rbx + 32]",
        "vmovdqu ymm2, [rbx + 64]",
        "vmovdqu ymm3, [rbx + 96]",
        "vmovdqu ymm4, [rbx + 128]",
        "vmovdqu ymm5, [rbx + 160]",
        "vmovdqu ymm6, [rbx + 192]",
        "vmovdqu ymm7, [rbx + 224]",
        "vmovdqu ymm8, [rbx + 256]",
        "vmovdqu ymm9, [rbx + 288]",
        "vmovdqu ymm10, [rbx + 320]",
        "vmovdqu ymm11, [rbx + 352]",
        "vmovdqu ymm12, [rbx + 384]",
        "vmovdqu ymm13, [rbx + 416]",
        "vmovdqu ymm14, [rbx + 448]",
        "vmovdqu ymm15, [rbx + 480]",
        "mov rcx, -2",
        "mov rdx, rsi",
        "call rdi",
        "mov [rbx + 1024], rax",
        "vzeroupper",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
    )
}

/// Captures a context, marks it as carrying XSTATE, loads `input` (the
/// wrong values) into YMM0-15 and restores the context - which comes
/// back to just after the capture with the extended state the context
/// holds. YMM0-15 then go into `output`. `stop` says which pass this is.
#[unsafe(naked)]
unsafe extern "win64" fn ymm_restore(_block: *mut Worker, _context: *mut u8, _capture: usize, _restore: usize) {
    naked_asm!(
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        // Five pushes put the stack back on sixteen; 0x20 of shadow space
        // and 0xA0 for the callee-saved XMM registers' low halves, which
        // this clobbers and the calling convention says survive.
        "sub rsp, 0xC0",
        "movdqu [rsp + 0x20], xmm6",
        "movdqu [rsp + 0x30], xmm7",
        "movdqu [rsp + 0x40], xmm8",
        "movdqu [rsp + 0x50], xmm9",
        "movdqu [rsp + 0x60], xmm10",
        "movdqu [rsp + 0x70], xmm11",
        "movdqu [rsp + 0x80], xmm12",
        "movdqu [rsp + 0x90], xmm13",
        "movdqu [rsp + 0xa0], xmm14",
        "movdqu [rsp + 0xb0], xmm15",
        "mov rbx, rcx",
        "mov rsi, rdx",
        "mov rdi, r8",
        "mov r12, r9",
        "mov qword ptr [rbx + 1032], 0",
        "mov rcx, rsi",
        "call rdi",
        "cmp qword ptr [rbx + 1032], 0",
        "jne 3f",
        "mov qword ptr [rbx + 1032], 1",
        "or dword ptr [rsi + 0x30], 0x40",
        "vmovdqu ymm0, [rbx + 0]",
        "vmovdqu ymm1, [rbx + 32]",
        "vmovdqu ymm2, [rbx + 64]",
        "vmovdqu ymm3, [rbx + 96]",
        "vmovdqu ymm4, [rbx + 128]",
        "vmovdqu ymm5, [rbx + 160]",
        "vmovdqu ymm6, [rbx + 192]",
        "vmovdqu ymm7, [rbx + 224]",
        "vmovdqu ymm8, [rbx + 256]",
        "vmovdqu ymm9, [rbx + 288]",
        "vmovdqu ymm10, [rbx + 320]",
        "vmovdqu ymm11, [rbx + 352]",
        "vmovdqu ymm12, [rbx + 384]",
        "vmovdqu ymm13, [rbx + 416]",
        "vmovdqu ymm14, [rbx + 448]",
        "vmovdqu ymm15, [rbx + 480]",
        "mov rcx, rsi",
        "xor edx, edx",
        "call r12",
        "ud2",
        "3:",
        "vmovdqu [rbx + 512 + 0], ymm0",
        "vmovdqu [rbx + 512 + 32], ymm1",
        "vmovdqu [rbx + 512 + 64], ymm2",
        "vmovdqu [rbx + 512 + 96], ymm3",
        "vmovdqu [rbx + 512 + 128], ymm4",
        "vmovdqu [rbx + 512 + 160], ymm5",
        "vmovdqu [rbx + 512 + 192], ymm6",
        "vmovdqu [rbx + 512 + 224], ymm7",
        "vmovdqu [rbx + 512 + 256], ymm8",
        "vmovdqu [rbx + 512 + 288], ymm9",
        "vmovdqu [rbx + 512 + 320], ymm10",
        "vmovdqu [rbx + 512 + 352], ymm11",
        "vmovdqu [rbx + 512 + 384], ymm12",
        "vmovdqu [rbx + 512 + 416], ymm13",
        "vmovdqu [rbx + 512 + 448], ymm14",
        "vmovdqu [rbx + 512 + 480], ymm15",
        "vzeroupper",
        "movdqu xmm6, [rsp + 0x20]",
        "movdqu xmm7, [rsp + 0x30]",
        "movdqu xmm8, [rsp + 0x40]",
        "movdqu xmm9, [rsp + 0x50]",
        "movdqu xmm10, [rsp + 0x60]",
        "movdqu xmm11, [rsp + 0x70]",
        "movdqu xmm12, [rsp + 0x80]",
        "movdqu xmm13, [rsp + 0x90]",
        "movdqu xmm14, [rsp + 0xa0]",
        "movdqu xmm15, [rsp + 0xb0]",
        "add rsp, 0xC0",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
    )
}

// ---- switching, many times over ----------------------------------------------------

const CHURNERS: usize = 6;
const ROUNDS: u64 = 240;

static AVX: AtomicU64 = AtomicU64::new(0);
static CHECKED: AtomicU64 = AtomicU64::new(0);
/// The first difference any churner saw: thread << 48 | round << 16 |
/// register << 8 | byte, plus one, or zero.
static BROKEN: AtomicU64 = AtomicU64::new(0);

extern "win64" fn churner(which: u64) -> u32 {
    let avx = AVX.load(Ordering::Relaxed) != 0;
    let mut input = [0u8; YMM_BYTES];
    let mut output;
    const NO_CALL: u64 = 0x7FFF_FFFF;
    for round in 0..ROUNDS {
        pattern(&mut input, which << 32 | round);
        output = [0u8; YMM_BYTES];
        // Spin long enough for the timer, give the core up, sleep for
        // real - and every fourth round, the upper halves zero.
        let (spin, sleep) = match round % 4 {
            0 => (300_000u64, NO_CALL),
            1 => (2_000, 0),
            2 => (2_000, 1),
            _ => (20_000, 1),
        };
        let init = avx && round % 4 == 3;
        let how = spin | sleep << 32 | (init as u64) << 63;
        let mut expected = input;
        unsafe {
            if avx {
                ymm_round(input.as_ptr(), output.as_mut_ptr(), Sleep as *const () as usize, how);
                if init {
                    for r in 0..16 {
                        expected[r * 32 + 16..r * 32 + 32].fill(0);
                    }
                }
            } else {
                xmm_round(input.as_ptr(), output.as_mut_ptr(), Sleep as *const () as usize, how);
            }
        }
        if let Some((reg, byte)) = differ(&expected, &output, false, !avx) {
            let code = which << 48 | round << 16 | (reg as u64) << 8 | byte as u64;
            let _ = BROKEN.compare_exchange(0, code + 1, Ordering::AcqRel, Ordering::Relaxed);
            return 1;
        }
        CHECKED.fetch_add(1, Ordering::Relaxed);
    }
    0
}

fn spawn(routine: extern "win64" fn(u64) -> u32, arg: u64, flags: u32) -> Handle {
    let h = unsafe {
        CreateThread(core::ptr::null_mut(), 0, routine as *mut c_void, arg as *mut c_void,
                     flags, core::ptr::null_mut())
    };
    if h.is_null() {
        fail(b"CreateThread refused", 2);
    }
    h
}

fn spawn_raw(routine: usize, arg: u64, flags: u32) -> Handle {
    let h = unsafe {
        CreateThread(core::ptr::null_mut(), 0, routine as *mut c_void, arg as *mut c_void,
                     flags, core::ptr::null_mut())
    };
    if h.is_null() {
        fail(b"CreateThread refused", 2);
    }
    h
}

/// A thread started on a given core, through the ideal-processor
/// attribute.
fn spawn_on(core: u32, routine: usize, arg: u64) -> Handle {
    #[repr(C, align(8))]
    struct List([u8; 64]);
    static mut LIST: List = List([0; 64]);
    static mut NUMBER: [u8; 4] = [0; 4];
    unsafe {
        let list = (&raw mut LIST.0) as *mut c_void;
        let mut size = 64usize;
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
            fail(b"InitializeProcThreadAttributeList refused", 3);
        }
        NUMBER = [0, 0, core as u8, 0];
        const IDEAL_PROCESSOR: usize = 0x0003_0003;
        if UpdateProcThreadAttribute(list, 0, IDEAL_PROCESSOR, (&raw mut NUMBER) as *mut c_void, 4,
                                     core::ptr::null_mut(), core::ptr::null_mut()) == 0 {
            fail(b"UpdateProcThreadAttribute refused", 4);
        }
        let h = CreateRemoteThreadEx(GetCurrentProcess(), core::ptr::null_mut(), 0,
                                     routine as *mut c_void, arg as *mut c_void, 0, list,
                                     core::ptr::null_mut());
        if h.is_null() {
            fail(b"CreateRemoteThreadEx refused", 5);
        }
        h
    }
}

fn switching(avx: bool) {
    AVX.store(avx as u64, Ordering::Relaxed);
    let mut threads = [core::ptr::null_mut(); CHURNERS];
    for (i, t) in threads.iter_mut().enumerate() {
        *t = if i % 2 == 0 {
            spawn(churner, i as u64, 0)
        } else {
            spawn_on((this_core() + i as u32) % 4, churner as *const () as usize, i as u64)
        };
    }
    for t in threads {
        if unsafe { WaitForSingleObject(t, 100_000) } != 0 {
            fail(b"a switching thread did not finish", 30);
        }
        unsafe { CloseHandle(t) };
    }
    let broken = BROKEN.load(Ordering::Acquire);
    if broken != 0 {
        let code = broken - 1;
        number(b"  thread ", code >> 48);
        number(b"  round ", (code >> 16) & 0xFFFF_FFFF);
        report_difference(b"a register came back changed across a switch", (((code >> 8) & 0xFF) as usize, (code & 0xFF) as usize), 31);
    }
    let checked = CHECKED.load(Ordering::Relaxed);
    if checked != CHURNERS as u64 * ROUNDS {
        fail(b"not every round was checked", 32);
    }
    number(if avx {
        b"  YMM0-15 exact through spins, yields and sleeps, rounds: " as &[u8]
    } else {
        b"  XMM0-15 exact through spins, yields and sleeps, rounds: "
    }, checked);
}

// ---- another thread's YMM registers --------------------------------------------------

static mut WORKER: Worker = Worker::empty();

fn worker() -> *mut Worker {
    &raw mut WORKER
}

/// A buffer for an extended CONTEXT, and the CONTEXT laid out in it.
#[repr(C, align(64))]
struct XBuffer([u8; 2048]);
static mut XBUF: XBuffer = XBuffer([0; 2048]);
static mut XBUF2: XBuffer = XBuffer([0; 2048]);
static mut PLAIN: XBuffer = XBuffer([0; 2048]);

fn extended_context(buffer: *mut XBuffer, flags: u32) -> *mut u8 {
    let mut at: *mut u8 = core::ptr::null_mut();
    let mut length = 0u32;
    unsafe {
        if InitializeContext(core::ptr::null_mut(), flags, core::ptr::null_mut(), &mut length) != 0
            || GetLastError() != 122 || length as usize > 2048 {
            number(b"  length ", length as u64);
            fail(b"InitializeContext did not say how much an extended CONTEXT needs", 40);
        }
        memset(buffer as *mut u8, 0xEE, 2048);
        if InitializeContext(buffer as *mut c_void, flags, &mut at, &mut length) == 0 || at.is_null()
            || at as usize % 16 != 0 || get32(at, C_FLAGS) != flags {
            fail(b"InitializeContext with XSTATE did not lay out a CONTEXT", 41);
        }
        let mut mask = 0u64;
        if GetXStateFeaturesMask(at, &mut mask) == 0 || mask & XSTATE_MASK_AVX != 0 {
            fail(b"a fresh extended CONTEXT already said it carried AVX", 42);
        }
        if SetXStateFeaturesMask(at, 3 | XSTATE_MASK_AVX) == 0 {
            fail(b"SetXStateFeaturesMask refused AVX", 43);
        }
        let mut len = 0u32;
        let ymm = LocateXStateFeature(at, 2, &mut len);
        if ymm.is_null() || len != 256 || ymm as usize % 16 != 0 {
            fail(b"LocateXStateFeature did not find AVX in an extended CONTEXT", 44);
        }
    }
    at
}

fn ymm_of(c: *mut u8) -> *mut u8 {
    let mut len = 0u32;
    let p = unsafe { LocateXStateFeature(c, 2, &mut len) };
    if p.is_null() || len != 256 {
        fail(b"LocateXStateFeature lost AVX", 45);
    }
    p
}

/// What a CONTEXT says YMM0-15 hold: the low halves from `Xmm0`.., the
/// upper halves from the AVX feature.
fn ymm_in_context(c: *mut u8) -> [u8; YMM_BYTES] {
    let mut out = [0u8; YMM_BYTES];
    let uppers = ymm_of(c);
    for r in 0..16 {
        unsafe {
            core::ptr::copy_nonoverlapping(c.add(C_XMM0 + r * 16), out.as_mut_ptr().add(r * 32), 16);
            core::ptr::copy_nonoverlapping(uppers.add(r * 16), out.as_mut_ptr().add(r * 32 + 16), 16);
        }
    }
    out
}

fn put_ymm_in_context(c: *mut u8, v: &[u8; YMM_BYTES]) {
    let uppers = ymm_of(c);
    for r in 0..16 {
        unsafe {
            core::ptr::copy_nonoverlapping(v.as_ptr().add(r * 32), c.add(C_XMM0 + r * 16), 16);
            core::ptr::copy_nonoverlapping(v.as_ptr().add(r * 32 + 16), uppers.add(r * 16), 16);
        }
    }
}

fn wait_for(flag: *const u64, what: &[u8], code: u32) {
    let began = unsafe { GetTickCount() };
    while read(flag) == 0 {
        unsafe { Sleep(1) };
        if unsafe { GetTickCount() }.wrapping_sub(began) > 10_000 {
            fail(what, code);
        }
    }
}

/// A thread spinning (or asleep in a call) with known YMM values,
/// suspended, read with CONTEXT_XSTATE, written, and let go.
fn another_thread(case: u64, other_core: bool, asleep: bool) {
    let w = worker();
    let base = 100 + case as u32 * 20;
    unsafe {
        *w = Worker::empty();
        pattern(&mut (*w).input, 0xA000 + case);
        (*w).mode = asleep as u64;
        let event = CreateEventA(core::ptr::null_mut(), 0, 0, core::ptr::null());
        (*w).event = event as u64;
        (*w).wait = WaitForSingleObject as *const () as usize as u64;
        let here = this_core();
        let h = if other_core {
            spawn_on(here ^ 1, ymm_worker as *const () as usize, w as u64)
        } else {
            spawn_raw(ymm_worker as *const () as usize, w as u64, 0)
        };
        wait_for(&raw const (*w).ready, b"the worker never started", base);
        Sleep(20);
        if other_core && read(&raw const (*w).core) == here as u64 {
            fail(b"a thread asked for another core started on this one", base + 1);
        }
        if SuspendThread(h) != 0 {
            fail(b"SuspendThread did not report zero", base + 2);
        }
        let c = extended_context(&raw mut XBUF, CONTEXT_CONTROL | CONTEXT_INTEGER
                                 | CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        if GetThreadContext(h, c) == 0 {
            number(b"  error ", GetLastError() as u64);
            fail(b"GetThreadContext with XSTATE refused", base + 3);
        }
        let mut mask = 0u64;
        if GetXStateFeaturesMask(c, &mut mask) == 0 || mask != 3 | XSTATE_MASK_AVX {
            hex(b"  mask ", mask);
            fail(b"GetThreadContext with XSTATE did not say AVX was in use", base + 4);
        }
        let seen = ymm_in_context(c);
        if let Some(at) = differ(&(*w).input, &seen, false, false) {
            report_difference(b"GetThreadContext with XSTATE read a YMM register wrongly", at, base + 5);
        }
        // CopyContext carries the extended state to another extended
        // CONTEXT.
        let c2 = extended_context(&raw mut XBUF2, CONTEXT_CONTROL | CONTEXT_INTEGER
                                  | CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        if CopyContext(c2, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE, c) == 0 {
            fail(b"CopyContext with XSTATE refused", base + 6);
        }
        if let Some(at) = differ(&(*w).input, &ymm_in_context(c2), false, false) {
            report_difference(b"CopyContext with XSTATE did not copy the YMM registers", at, base + 7);
        }
        // A plain CONTEXT that says XSTATE with no extension behind it -
        // what `*ContextRecord` copies of an exception's look like - is
        // read as the legacy CONTEXT it is, not refused, and nothing is
        // written past it.
        if case == 0 {
            let plain = (&raw mut PLAIN.0) as *mut u8;
            memset(plain, 0, 1232 + 64);
            put32(plain, C_FLAGS, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
            if GetThreadContext(h, plain) == 0 {
                number(b"  error ", GetLastError() as u64);
                fail(b"a CONTEXT saying XSTATE with no extension was refused", base + 13);
            }
            let tail = core::slice::from_raw_parts(plain.add(1232), 64);
            if tail.iter().any(|&b| b != 0) {
                fail(b"GetThreadContext wrote past a CONTEXT with no extension", base + 14);
            }
            for r in 0..16 {
                if core::slice::from_raw_parts(plain.add(C_XMM0 + r * 16), 16) != &(&(*w).input)[r * 32..r * 32 + 16] {
                    fail(b"a CONTEXT with no extension did not get the low halves", base + 15);
                }
            }
        }
        // Written: new values everywhere, and only the vector parts.
        let mut wanted = [0u8; YMM_BYTES];
        pattern(&mut wanted, 0xB000 + case);
        put_ymm_in_context(c, &wanted);
        put32(c, C_FLAGS, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        if SetThreadContext(h, c) == 0 {
            number(b"  error ", GetLastError() as u64);
            fail(b"SetThreadContext with XSTATE refused", base + 8);
        }
        // A read after the write sees the write.
        let c3 = extended_context(&raw mut XBUF2, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        if GetThreadContext(h, c3) == 0 {
            fail(b"GetThreadContext after the write refused", base + 9);
        }
        if let Some(at) = differ(&wanted, &ymm_in_context(c3), false, false) {
            report_difference(b"a read after SetThreadContext did not see the YMM registers written", at, base + 9);
        }
        if asleep {
            // A legacy write on top: the low halves change, the upper
            // halves - which a CONTEXT without XSTATE does not carry -
            // stay as the XSTATE write left them.
            let mut lows = [0u8; YMM_BYTES];
            pattern(&mut lows, 0xC000 + case);
            for r in 0..16 {
                core::ptr::copy_nonoverlapping(lows.as_ptr().add(r * 32), c.add(C_XMM0 + r * 16), 16);
                wanted[r * 32..r * 32 + 16].copy_from_slice(&lows[r * 32..r * 32 + 16]);
            }
            put32(c, C_FLAGS, CONTEXT_FLOATING_POINT);
            if SetThreadContext(h, c) == 0 {
                fail(b"SetThreadContext without XSTATE refused", base + 10);
            }
        }
        ResumeThread(h);
        if asleep {
            SetEvent(event);
        } else {
            write(&raw mut (*w).stop, 1);
        }
        if WaitForSingleObject(h, 10_000) != 0 {
            fail(b"the worker did not finish", base + 11);
        }
        CloseHandle(h);
        CloseHandle(event);
        if let Some(at) = differ(&wanted, &(*w).output, false, false) {
            report_difference(if asleep {
                b"the thread did not resume holding what SetThreadContext wrote (upper halves kept by a legacy write)" as &[u8]
            } else {
                b"the thread did not resume holding the YMM registers SetThreadContext wrote"
            }, at, base + 12);
        }
    }
    say(match (other_core, asleep) {
        (false, false) => b"  a suspended thread's YMM registers read and written exactly\n" as &[u8],
        (true, _) => b"  the same for a thread on another core\n",
        (false, true) => b"  the same for a thread asleep in a call, and a legacy write kept the upper halves\n",
    });
}

// ---- an exception handler --------------------------------------------------------------

static mut REPLACEMENT: [u8; YMM_BYTES] = [0; YMM_BYTES];
static HANDLED: AtomicU64 = AtomicU64::new(0);
/// What the handler found wrong, or 0.
static HANDLER_SAW: AtomicU64 = AtomicU64::new(0);

extern "win64" fn handler(pointers: *mut [*mut u8; 2]) -> i32 {
    unsafe {
        let record = (*pointers)[0];
        let c = (*pointers)[1];
        let w = worker();
        if get32(record, 0) != 0xC000_001D || get64(c, C_RIP) != (*w).fault_at {
            return 0; // EXCEPTION_CONTINUE_SEARCH: not ours.
        }
        HANDLED.fetch_add(1, Ordering::Relaxed);
        let flags = get32(c, C_FLAGS);
        let mut mask = 0u64;
        if flags & CONTEXT_XSTATE != CONTEXT_XSTATE {
            HANDLER_SAW.store(1, Ordering::Relaxed);
        } else if GetXStateFeaturesMask(c, &mut mask) == 0 || mask != 3 | XSTATE_MASK_AVX {
            HANDLER_SAW.store(2, Ordering::Relaxed);
        } else if differ(&(*w).input, &ymm_in_context(c), false, false).is_some() {
            HANDLER_SAW.store(3, Ordering::Relaxed);
        } else {
            put_ymm_in_context(c, &*(&raw const REPLACEMENT));
            let rip = get64(c, C_RIP);
            (c.add(C_RIP) as *mut u64).write_unaligned(rip + 2);
            // And then wreck the live upper halves, as a handler using
            // AVX would: the program must resume with the CONTEXT's.
            ymm_clobber_uppers();
            return -1; // EXCEPTION_CONTINUE_EXECUTION
        }
        // Past the fault anyway, so the program reports rather than loops.
        let rip = get64(c, C_RIP);
        (c.add(C_RIP) as *mut u64).write_unaligned(rip + 2);
        -1
    }
}

fn an_exception_handler() {
    let w = worker();
    unsafe {
        *w = Worker::empty();
        pattern(&mut (*w).input, 0xD000);
        pattern(&mut *(&raw mut REPLACEMENT), 0xE000);
        let cookie = AddVectoredExceptionHandler(1, handler as *mut c_void);
        if cookie.is_null() {
            fail(b"AddVectoredExceptionHandler refused", 80);
        }
        ymm_fault(w);
        RemoveVectoredExceptionHandler(cookie);
        if HANDLED.load(Ordering::Relaxed) != 1 {
            fail(b"the handler did not see the invalid instruction once", 81);
        }
        match HANDLER_SAW.load(Ordering::Relaxed) {
            0 => {}
            1 => fail(b"the exception's CONTEXT did not say XSTATE", 82),
            2 => fail(b"the exception's CONTEXT did not carry AVX", 83),
            _ => fail(b"the exception's CONTEXT had the YMM registers wrong", 84),
        }
        if let Some(at) = differ(&*(&raw const REPLACEMENT), &(*w).output, false, false) {
            report_difference(b"the program did not resume with the YMM registers the handler wrote", at, 85);
        }
    }
    say(b"  an exception handler read the YMM registers, wrote them, and the program resumed with them\n");
}

// ---- this thread's own ---------------------------------------------------------------

fn this_thread() {
    let w = worker();
    unsafe {
        *w = Worker::empty();
        pattern(&mut (*w).input, 0xF000);
        let c = extended_context(&raw mut XBUF, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        ymm_own_context(w, c, GetThreadContext as *const () as usize);
        if (*w).ready == 0 {
            fail(b"GetThreadContext with XSTATE on this thread refused", 90);
        }
        // Both halves are the ones loaded: nothing between the load and
        // the call touched either. The upper halves first, then the low
        // halves in FltSave.
        if let Some(at) = differ(&(*w).input, &ymm_in_context(c), true, false) {
            report_difference(b"GetThreadContext on this thread did not have the upper halves at the call", at, 91);
        }
        let mut lows_ok = true;
        for r in 0..16 {
            for b in 0..16 {
                if *c.add(C_XMM0 + r * 16 + b) != (*w).input[r * 32 + b] {
                    lows_ok = false;
                }
            }
        }
        if !lows_ok {
            fail(b"GetThreadContext on this thread did not have the low halves at the call", 92);
        }

        // RtlRestoreContext with an extended context: the upper halves
        // the context carries, not the ones in the registers.
        *w = Worker::empty();
        pattern(&mut (*w).input, 0xF100);
        let mut wanted = [0u8; YMM_BYTES];
        pattern(&mut wanted, 0xF200);
        let c = extended_context(&raw mut XBUF, CONTEXT_FLOATING_POINT | CONTEXT_XSTATE);
        let uppers = ymm_of(c);
        for r in 0..16 {
            core::ptr::copy_nonoverlapping(wanted.as_ptr().add(r * 32 + 16), uppers.add(r * 16), 16);
        }
        let restore = GetProcAddress(kernel32(), b"RtlRestoreContext\0".as_ptr());
        if restore.is_null() {
            fail(b"RtlRestoreContext is not there", 93);
        }
        ymm_restore(w, c, RtlCaptureContext as *const () as usize, restore as usize);
        if (*w).stop != 1 {
            fail(b"RtlRestoreContext did not come back to the capture", 94);
        }
        if let Some(at) = differ(&wanted, &(*w).output, true, false) {
            report_difference(b"RtlRestoreContext did not load the upper halves its context carried", at, 95);
        }
    }
    say(b"  this thread: GetThreadContext and RtlRestoreContext carry the upper halves\n");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"avxtest: the YMM registers, kept exactly\n");
    let avx = what_the_processor_says();
    switching(avx);
    if !avx {
        say(b"  no AVX on this processor: the YMM cases cannot run here\n");
        unsafe { ExitProcess(200) }
    }
    another_thread(0, false, false);
    another_thread(1, true, false);
    another_thread(2, false, true);
    an_exception_handler();
    this_thread();
    say(b"  every answer was right\n");
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
