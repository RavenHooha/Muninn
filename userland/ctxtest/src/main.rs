//! Another thread's registers, read and written exactly.
//!
//! A garbage collector of the kind Unity's IL2CPP carries stops every
//! thread with `SuspendThread`, asks `GetThreadContext` where each one's
//! stack pointer is and what its registers hold, scans from there as
//! roots, and lets them go. A stack pointer that is wrong by a word, or a
//! register left out, is an object freed while it is still in use - and
//! a heap that comes apart much later, somewhere else. So this checks
//! exact values, not plausible ones:
//!
//! - a thread spinning with a known value in every general register, all
//!   sixteen XMM registers and MXCSR is suspended, and every one of them
//!   must come back as it is, with its stack pointer to the byte and its
//!   instruction pointer inside the loop; some are changed with
//!   `SetThreadContext`, the thread is resumed, and it reports what it
//!   found itself holding;
//! - the same for a thread on another core, which has to be brought into
//!   the kernel to be stopped at all;
//! - a thread asleep inside `WaitForSingleObject`, whose context is the
//!   system call's - its return address right after a `syscall`, `rcx`
//!   and `r11` as the instruction left them, every value its callee-saved
//!   registers held either still in a register or on the stack above the
//!   reported stack pointer - and which `SetThreadContext` sends
//!   somewhere else entirely when the call returns;
//! - suspend counts to Windows' limit and back, a thread suspending
//!   itself, a context read from one's own thread;
//! - a thread that registers itself as a collector's threads do - by
//!   duplicating its own `GetCurrentThread()` and handing the duplicate
//!   over - is the thread that handle suspends, not whoever uses it;
//! - a thread ended by another with `TerminateThread`, wherever it stood:
//!   spinning here or on another core, asleep for good, waiting for an
//!   event, suspended, or never yet run - each gone within a moment, with
//!   the exit code it was given;
//! - and eight threads, some on other cores, stopped together and their
//!   stacks scanned a thousand times over, none of them ever moving
//!   between the suspend and the resume.
//!
//! Exits 0 if every answer was right; otherwise prints `WRONG - ` and
//! which, and exits with a number that says which too.

#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::ffi::c_void;
use core::mem::offset_of;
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
    fn GetCurrentThread() -> Handle;
    fn DuplicateHandle(
        source_process: Handle, source: Handle, target_process: Handle, target: *mut Handle,
        access: u32, inherit: i32, options: u32,
    ) -> i32;
    fn ResumeThread(thread: Handle) -> u32;
    fn SuspendThread(thread: Handle) -> u32;
    fn TerminateThread(thread: Handle, code: u32) -> i32;
    fn GetExitCodeThread(thread: Handle, code: *mut u32) -> i32;
    fn GetThreadContext(thread: Handle, context: *mut u8) -> i32;
    fn SetThreadContext(thread: Handle, context: *const u8) -> i32;
    fn InitializeContext(buffer: *mut c_void, flags: u32, context: *mut *mut u8, length: *mut u32) -> i32;
    fn CopyContext(destination: *mut u8, flags: u32, source: *const u8) -> i32;
    fn GetEnabledXStateFeatures() -> u64;
    fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn CreateEventA(security: *mut c_void, manual: i32, initial: i32, name: *const u8) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn ExitThread(code: u32) -> !;
    fn Sleep(ms: u32);
    fn GetTickCount() -> u32;
    fn GetLastError() -> u32;
    fn CreateFileA(
        name: *const u8, access: u32, share: u32, security: *mut c_void,
        disposition: u32, flags: u32, template: Handle,
    ) -> Handle;
    fn WriteFile(file: Handle, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn DeleteFileA(name: *const u8) -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const WAIT_OBJECT_0: u32 = 0;
const CREATE_SUSPENDED: u32 = 4;

const CONTEXT_AMD64: u32 = 0x0010_0000;
const CONTEXT_CONTROL: u32 = CONTEXT_AMD64 | 1;
const CONTEXT_INTEGER: u32 = CONTEXT_AMD64 | 2;
const CONTEXT_SEGMENTS: u32 = CONTEXT_AMD64 | 4;
const CONTEXT_FLOATING_POINT: u32 = CONTEXT_AMD64 | 8;
const CONTEXT_XSTATE: u32 = CONTEXT_AMD64 | 0x40;
const CONTEXT_ALL_WE_CHECK: u32 =
    CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_SEGMENTS | CONTEXT_FLOATING_POINT;
const CONTEXT_EXCEPTION_REQUEST: u32 = 0x4000_0000;
const CONTEXT_EXCEPTION_REPORTING: u32 = 0x8000_0000;
const CONTEXT_SERVICE_ACTIVE: u32 = 0x1000_0000;

// Where things are in a CONTEXT.
const C_FLAGS: usize = 0x30;
const C_MXCSR: usize = 0x34;
const C_SEGCS: usize = 0x38;
const C_EFLAGS: usize = 0x44;
const C_RAX: usize = 0x78;
const C_RSP: usize = 0x98;
const C_RIP: usize = 0xF8;
const C_FLTSAVE: usize = 0x100;
const C_XMM0: usize = 0x1A0;
const CONTEXT_SIZE: usize = 1232;

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

// The compiler calls these for struct copies, zeroing and comparisons,
// and with no C runtime linked nothing else provides them. Volatile, so
// they do not compile into calls to themselves.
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

/// Which core this is: the kernel keeps each core's number in TSC_AUX,
/// which `rdtscp` hands back.
fn this_core() -> u32 {
    let mut aux = 0u32;
    unsafe { core::arch::x86_64::__rdtscp(&mut aux) };
    aux
}

// ---- what a worker is given and leaves behind ----------------------------------

/// One worker's block: the values to load, what it found itself holding
/// when it stopped spinning, and where its loop and stack are. Laid out
/// for the assembly below, which reaches every field by offset.
#[repr(C, align(16))]
struct Block {
    /// General registers to load, in the processor's numbering - rax,
    /// rcx, rdx, rbx, rsp (unused), rbp, rsi, rdi, r8..r15.
    gin: [u64; 16],
    xin: [[u64; 2]; 16],
    gout: [u64; 16],
    xout: [[u64; 2]; 16],
    mxin: u32,
    mxout: u32,
    /// The stack pointer inside its loop, which no instruction of the
    /// loop moves.
    rsp: u64,
    loop_start: u64,
    loop_end: u64,
    ready: u64,
    done: u64,
    event: u64,
    landed: u64,
    core: u64,
    counter: u64,
    stack_base: u64,
    answer: u64,
}

impl Block {
    const fn empty() -> Block {
        Block {
            gin: [0; 16], xin: [[0; 2]; 16], gout: [0; 16], xout: [[0; 2]; 16],
            mxin: 0, mxout: 0, rsp: 0, loop_start: 0, loop_end: 0, ready: 0, done: 0,
            event: 0, landed: 0, core: 0, counter: 0, stack_base: 0, answer: 0,
        }
    }
}

const GC_THREADS: usize = 8;
static mut BLOCKS: [Block; 6 + GC_THREADS] = [const { Block::empty() }; 6 + GC_THREADS];

fn block(i: usize) -> *mut Block {
    unsafe { (&raw mut BLOCKS[i]) as *mut Block }
}

fn read(at: *const u64) -> u64 {
    unsafe { at.read_volatile() }
}

/// A CONTEXT, aligned as Windows declares it.
#[repr(C, align(16))]
struct Ctx([u8; CONTEXT_SIZE]);

static mut CTX: Ctx = Ctx([0; CONTEXT_SIZE]);
static mut CTX2: Ctx = Ctx([0; CONTEXT_SIZE]);

fn ctx() -> *mut u8 {
    unsafe { (&raw mut CTX.0) as *mut u8 }
}

fn ctx2() -> *mut u8 {
    unsafe { (&raw mut CTX2.0) as *mut u8 }
}

fn get64(c: *const u8, at: usize) -> u64 {
    unsafe { (c.add(at) as *const u64).read_unaligned() }
}

fn put64(c: *mut u8, at: usize, v: u64) {
    unsafe { (c.add(at) as *mut u64).write_unaligned(v) }
}

fn get32(c: *const u8, at: usize) -> u32 {
    unsafe { (c.add(at) as *const u32).read_unaligned() }
}

fn put32(c: *mut u8, at: usize, v: u32) {
    unsafe { (c.add(at) as *mut u32).write_unaligned(v) }
}

fn get_context(thread: Handle, c: *mut u8, flags: u32) {
    unsafe {
        memset(c, 0, CONTEXT_SIZE);
        put32(c, C_FLAGS, flags);
        if GetThreadContext(thread, c) == 0 {
            number(b"  last error ", GetLastError() as u64);
            fail(b"GetThreadContext refused", 10);
        }
    }
}

// ---- the workers ----------------------------------------------------------------

/// Loads every general register but rsp, all sixteen XMM registers and
/// MXCSR from its block, and spins comparing r12 with r13 - equal until
/// somebody changes one through `SetThreadContext`. Then writes all of
/// them back into the block and returns.
#[unsafe(naked)]
unsafe extern "win64" fn spin_body(_block: *mut Block) {
    naked_asm!(
        "push rbx", "push rbp", "push rdi", "push rsi",
        "push r12", "push r13", "push r14", "push r15",
        "sub rsp, 168",
        "movdqu [rsp + 0], xmm6",
        "movdqu [rsp + 16], xmm7",
        "movdqu [rsp + 32], xmm8",
        "movdqu [rsp + 48], xmm9",
        "movdqu [rsp + 64], xmm10",
        "movdqu [rsp + 80], xmm11",
        "movdqu [rsp + 96], xmm12",
        "movdqu [rsp + 112], xmm13",
        "movdqu [rsp + 128], xmm14",
        "movdqu [rsp + 144], xmm15",
        "mov [rsp + 160], rcx",
        "mov [rcx + {rsp_at}], rsp",
        "lea rax, [rip + 2f]",
        "mov [rcx + {start_at}], rax",
        "lea rax, [rip + 3f]",
        "mov [rcx + {end_at}], rax",
        "ldmxcsr [rcx + {mxin}]",
        "movdqu xmm0, [rcx + {xin} + 0]",
        "movdqu xmm1, [rcx + {xin} + 16]",
        "movdqu xmm2, [rcx + {xin} + 32]",
        "movdqu xmm3, [rcx + {xin} + 48]",
        "movdqu xmm4, [rcx + {xin} + 64]",
        "movdqu xmm5, [rcx + {xin} + 80]",
        "movdqu xmm6, [rcx + {xin} + 96]",
        "movdqu xmm7, [rcx + {xin} + 112]",
        "movdqu xmm8, [rcx + {xin} + 128]",
        "movdqu xmm9, [rcx + {xin} + 144]",
        "movdqu xmm10, [rcx + {xin} + 160]",
        "movdqu xmm11, [rcx + {xin} + 176]",
        "movdqu xmm12, [rcx + {xin} + 192]",
        "movdqu xmm13, [rcx + {xin} + 208]",
        "movdqu xmm14, [rcx + {xin} + 224]",
        "movdqu xmm15, [rcx + {xin} + 240]",
        "mov qword ptr [rcx + {ready}], 1",
        "mov rax, [rcx + {gin} + 0]",
        "mov rdx, [rcx + {gin} + 16]",
        "mov rbx, [rcx + {gin} + 24]",
        "mov rbp, [rcx + {gin} + 40]",
        "mov rsi, [rcx + {gin} + 48]",
        "mov rdi, [rcx + {gin} + 56]",
        "mov r8, [rcx + {gin} + 64]",
        "mov r9, [rcx + {gin} + 72]",
        "mov r10, [rcx + {gin} + 80]",
        "mov r11, [rcx + {gin} + 88]",
        "mov r12, [rcx + {gin} + 96]",
        "mov r13, [rcx + {gin} + 104]",
        "mov r14, [rcx + {gin} + 112]",
        "mov r15, [rcx + {gin} + 120]",
        "mov rcx, [rcx + {gin} + 8]",
        "2:",
        "cmp r12, r13",
        "je 2b",
        "3:",
        "push rax",
        "mov rax, [rsp + 168]",
        "mov [rax + {gout} + 8], rcx",
        "mov [rax + {gout} + 16], rdx",
        "mov [rax + {gout} + 24], rbx",
        "mov [rax + {gout} + 40], rbp",
        "mov [rax + {gout} + 48], rsi",
        "mov [rax + {gout} + 56], rdi",
        "mov [rax + {gout} + 64], r8",
        "mov [rax + {gout} + 72], r9",
        "mov [rax + {gout} + 80], r10",
        "mov [rax + {gout} + 88], r11",
        "mov [rax + {gout} + 96], r12",
        "mov [rax + {gout} + 104], r13",
        "mov [rax + {gout} + 112], r14",
        "mov [rax + {gout} + 120], r15",
        "pop rcx",
        "mov [rax + {gout} + 0], rcx",
        "movdqu [rax + {xout} + 0], xmm0",
        "movdqu [rax + {xout} + 16], xmm1",
        "movdqu [rax + {xout} + 32], xmm2",
        "movdqu [rax + {xout} + 48], xmm3",
        "movdqu [rax + {xout} + 64], xmm4",
        "movdqu [rax + {xout} + 80], xmm5",
        "movdqu [rax + {xout} + 96], xmm6",
        "movdqu [rax + {xout} + 112], xmm7",
        "movdqu [rax + {xout} + 128], xmm8",
        "movdqu [rax + {xout} + 144], xmm9",
        "movdqu [rax + {xout} + 160], xmm10",
        "movdqu [rax + {xout} + 176], xmm11",
        "movdqu [rax + {xout} + 192], xmm12",
        "movdqu [rax + {xout} + 208], xmm13",
        "movdqu [rax + {xout} + 224], xmm14",
        "movdqu [rax + {xout} + 240], xmm15",
        "stmxcsr [rax + {mxout}]",
        "mov qword ptr [rax + {done}], 1",
        // MXCSR back to what the thread had, for whatever runs after.
        "mov dword ptr [rsp - 8], 0x1f80",
        "ldmxcsr [rsp - 8]",
        "movdqu xmm6, [rsp + 0]",
        "movdqu xmm7, [rsp + 16]",
        "movdqu xmm8, [rsp + 32]",
        "movdqu xmm9, [rsp + 48]",
        "movdqu xmm10, [rsp + 64]",
        "movdqu xmm11, [rsp + 80]",
        "movdqu xmm12, [rsp + 96]",
        "movdqu xmm13, [rsp + 112]",
        "movdqu xmm14, [rsp + 128]",
        "movdqu xmm15, [rsp + 144]",
        "add rsp, 168",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop rsi", "pop rdi", "pop rbp", "pop rbx",
        "ret",
        rsp_at = const offset_of!(Block, rsp),
        start_at = const offset_of!(Block, loop_start),
        end_at = const offset_of!(Block, loop_end),
        mxin = const offset_of!(Block, mxin),
        mxout = const offset_of!(Block, mxout),
        xin = const offset_of!(Block, xin),
        xout = const offset_of!(Block, xout),
        gin = const offset_of!(Block, gin),
        gout = const offset_of!(Block, gout),
        ready = const offset_of!(Block, ready),
        done = const offset_of!(Block, done),
    )
}

extern "win64" fn spinner(b: u64) -> u32 {
    let b = b as *mut Block;
    unsafe {
        (*b).core = this_core() as u64;
        spin_body(b);
    }
    0
}

/// Loads the callee-saved registers - rbx, rbp, rdi, rsi, r12-r15,
/// xmm6-15 - from its block and waits on the block's event for ever.
/// Never expected to come back: the test sends it to `landing`.
#[unsafe(naked)]
unsafe extern "win64" fn wait_body(_block: *mut Block) {
    naked_asm!(
        "push rbx", "push rbp", "push rdi", "push rsi",
        "push r12", "push r13", "push r14", "push r15",
        "sub rsp, 168",
        "movdqu [rsp + 0], xmm6",
        "movdqu [rsp + 16], xmm7",
        "movdqu [rsp + 32], xmm8",
        "movdqu [rsp + 48], xmm9",
        "movdqu [rsp + 64], xmm10",
        "movdqu [rsp + 80], xmm11",
        "movdqu [rsp + 96], xmm12",
        "movdqu [rsp + 112], xmm13",
        "movdqu [rsp + 128], xmm14",
        "movdqu [rsp + 144], xmm15",
        "mov [rsp + 160], rcx",
        "movdqu xmm6, [rcx + {xin} + 96]",
        "movdqu xmm7, [rcx + {xin} + 112]",
        "movdqu xmm8, [rcx + {xin} + 128]",
        "movdqu xmm9, [rcx + {xin} + 144]",
        "movdqu xmm10, [rcx + {xin} + 160]",
        "movdqu xmm11, [rcx + {xin} + 176]",
        "movdqu xmm12, [rcx + {xin} + 192]",
        "movdqu xmm13, [rcx + {xin} + 208]",
        "movdqu xmm14, [rcx + {xin} + 224]",
        "movdqu xmm15, [rcx + {xin} + 240]",
        "mov rbx, [rcx + {gin} + 24]",
        "mov rbp, [rcx + {gin} + 40]",
        "mov rsi, [rcx + {gin} + 48]",
        "mov rdi, [rcx + {gin} + 56]",
        "mov r12, [rcx + {gin} + 96]",
        "mov r13, [rcx + {gin} + 104]",
        "mov r14, [rcx + {gin} + 112]",
        "mov r15, [rcx + {gin} + 120]",
        "mov [rcx + {rsp_at}], rsp",
        "mov qword ptr [rcx + {ready}], 1",
        "mov rax, rcx",
        "mov rcx, [rax + {event}]",
        "mov edx, -1",
        "sub rsp, 32",
        "call {wait}",
        "add rsp, 32",
        "mov rcx, [rsp + 160]",
        "mov qword ptr [rcx + {done}], 2",
        "movdqu xmm6, [rsp + 0]",
        "movdqu xmm7, [rsp + 16]",
        "movdqu xmm8, [rsp + 32]",
        "movdqu xmm9, [rsp + 48]",
        "movdqu xmm10, [rsp + 64]",
        "movdqu xmm11, [rsp + 80]",
        "movdqu xmm12, [rsp + 96]",
        "movdqu xmm13, [rsp + 112]",
        "movdqu xmm14, [rsp + 128]",
        "movdqu xmm15, [rsp + 144]",
        "add rsp, 168",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop rsi", "pop rdi", "pop rbp", "pop rbx",
        "ret",
        xin = const offset_of!(Block, xin),
        gin = const offset_of!(Block, gin),
        rsp_at = const offset_of!(Block, rsp),
        ready = const offset_of!(Block, ready),
        done = const offset_of!(Block, done),
        event = const offset_of!(Block, event),
        wait = sym WaitForSingleObject,
    )
}

extern "win64" fn waiter(b: u64) -> u32 {
    unsafe { wait_body(b as *mut Block) };
    0
}

/// Where `SetThreadContext` sends the waiter: the block in rcx, a mark
/// in r12, both set by the context. Says it arrived and ends the thread.
#[unsafe(naked)]
unsafe extern "win64" fn landing() {
    naked_asm!(
        "mov [rcx + {landed}], r12",
        "mov qword ptr [rcx + {done}], 1",
        "and rsp, -16",
        "sub rsp, 32",
        "xor ecx, ecx",
        "call {exit}",
        "ud2",
        landed = const offset_of!(Block, landed),
        done = const offset_of!(Block, done),
        exit = sym ExitThread,
    )
}

/// Pushes four words a collector would have to find, and counts in
/// memory for ever.
#[unsafe(naked)]
unsafe extern "win64" fn count_body(_block: *mut Block) {
    naked_asm!(
        "mov rax, 0x5ea70000000000a1",
        "push rax",
        "mov rax, 0x5ea70000000000b2",
        "push rax",
        "mov rax, 0x5ea70000000000c3",
        "push rax",
        "mov rax, 0x5ea70000000000d4",
        "push rax",
        "mov [rcx + {rsp_at}], rsp",
        "lea rax, [rip + 2f]",
        "mov [rcx + {start_at}], rax",
        "lea rax, [rip + 3f]",
        "mov [rcx + {end_at}], rax",
        "mov qword ptr [rcx + {ready}], 1",
        "lea rdx, [rcx + {counter}]",
        "2:",
        "inc qword ptr [rdx]",
        "jmp 2b",
        "3:",
        "ud2",
        rsp_at = const offset_of!(Block, rsp),
        start_at = const offset_of!(Block, loop_start),
        end_at = const offset_of!(Block, loop_end),
        ready = const offset_of!(Block, ready),
        counter = const offset_of!(Block, counter),
    )
}

const SENTINELS: [u64; 4] = [0x5ea7_0000_0000_00a1, 0x5ea7_0000_0000_00b2,
                             0x5ea7_0000_0000_00c3, 0x5ea7_0000_0000_00d4];

extern "win64" fn counter(b: u64) -> u32 {
    let b = b as *mut Block;
    unsafe {
        (*b).core = this_core() as u64;
        // The top of its stack, from its own thread block.
        let base: u64;
        core::arch::asm!("mov {}, gs:[8]", out(reg) base);
        (*b).stack_base = base;
        count_body(b);
    }
    0
}

/// Registers itself the way Boehm's collector registers a thread -
/// `DuplicateHandle` of its own pseudo-handle, left in the block for the
/// thread that will stop the world - then counts like `counter`.
extern "win64" fn registers(b: u64) -> u32 {
    let b = b as *mut Block;
    unsafe {
        (*b).core = this_core() as u64;
        let base: u64;
        core::arch::asm!("mov {}, gs:[8]", out(reg) base);
        (*b).stack_base = base;
        let mut own: Handle = core::ptr::null_mut();
        const DUPLICATE_SAME_ACCESS: u32 = 2;
        if DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut own,
                           0, 0, DUPLICATE_SAME_ACCESS) == 0 {
            own = core::ptr::null_mut();
        }
        (&raw mut (*b).answer).write_volatile(own as u64);
        count_body(b);
    }
    0
}

static WATCHED: AtomicU64 = AtomicU64::new(0);

/// Ends the process with a code if the thread it watches does not come
/// back from a call in ten seconds - which is how a thread that has
/// suspended itself by mistake can still be reported, rather than
/// leaving the program hung.
extern "win64" fn watchdog(_: u64) -> u32 {
    let began = unsafe { GetTickCount() };
    while WATCHED.load(Ordering::Acquire) == 0 {
        unsafe { Sleep(10) };
        if unsafe { GetTickCount() }.wrapping_sub(began) > 10_000 {
            fail(b"SuspendThread through another thread's own duplicated handle never came back - it suspended the caller", 130);
        }
    }
    0
}

extern "win64" fn suspends_itself(b: u64) -> u32 {
    let b = b as *mut Block;
    unsafe {
        (&raw mut (*b).ready).write_volatile(1);
        let was = SuspendThread(GetCurrentThread());
        (&raw mut (*b).answer).write_volatile(was as u64);
        (&raw mut (*b).done).write_volatile(1);
    }
    0
}

static FRESH_RAN: AtomicU64 = AtomicU64::new(0);

extern "win64" fn marks(_: u64) -> u32 {
    FRESH_RAN.fetch_add(1, Ordering::AcqRel);
    0
}

// ---- making threads -------------------------------------------------------------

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

/// A thread started on a given core, through the ideal-processor
/// attribute.
fn spawn_on(core: u32, routine: extern "win64" fn(u64) -> u32, arg: u64) -> Handle {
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
        const IDEAL_PROCESSOR: usize = 0x0003_0005;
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

fn wait_for(flag: *const u64, what: &[u8], code: u32) {
    let began = unsafe { GetTickCount() };
    while read(flag) == 0 {
        unsafe { Sleep(1) };
        if unsafe { GetTickCount() }.wrapping_sub(began) > 10_000 {
            fail(what, code);
        }
    }
}

/// The values a worker starts with: distinct in every register, nothing
/// that a register would hold by accident. r13 equals r12, which is
/// what keeps the spinner spinning.
fn fill_patterns(b: *mut Block, salt: u64) {
    unsafe {
        for i in 0..16u64 {
            (*b).gin[i as usize] = 0xC0DE_0000_0000_0000 | (salt << 44) | (i << 32) | (0x1111 * i);
            (*b).xin[i as usize] = [0xA5A5_0000_0000_0000 | (salt << 40) | i,
                                    0x5A5A_0000_0000_0000 | (salt << 40) | (i << 8)];
        }
        (*b).gin[13] = (*b).gin[12];
        // Round down, every exception masked: not the default 0x1F80.
        (*b).mxin = 0x3F80;
    }
}

// ---- the cases ------------------------------------------------------------------

/// A spinning thread, read exactly, changed, and let go.
fn spinning(which: usize, other_core: bool) {
    let b = block(which);
    fill_patterns(b, which as u64 + 1);
    let here = this_core();
    let h = if other_core { spawn_on(here ^ 1, spinner, b as u64) } else { spawn(spinner, b as u64, 0) };
    wait_for(unsafe { &raw const (*b).ready }, b"the spinner never started", 11);
    unsafe { Sleep(20) };
    let core = read(unsafe { &raw const (*b).core });
    if other_core && core == here as u64 {
        number(b"  both on core ", core);
        fail(b"a thread asked for another core started on this one", 12);
    }
    if unsafe { SuspendThread(h) } != 0 {
        fail(b"SuspendThread on the spinner did not report zero", 13);
    }
    let c = ctx();
    get_context(h, c, CONTEXT_ALL_WE_CHECK | CONTEXT_EXCEPTION_REQUEST);
    unsafe {
        for i in 0..16 {
            if i == 4 {
                continue;
            }
            let got = get64(c, C_RAX + i * 8);
            if got != (*b).gin[i] {
                number(b"  register ", i as u64);
                hex(b"  expected ", (*b).gin[i]);
                hex(b"  got      ", got);
                fail(b"a general register came back wrong", 14);
            }
        }
        if get64(c, C_RSP) != (*b).rsp {
            hex(b"  expected rsp ", (*b).rsp);
            hex(b"  got rsp      ", get64(c, C_RSP));
            fail(b"the stack pointer came back wrong", 15);
        }
        let rip = get64(c, C_RIP);
        if rip < (*b).loop_start || rip >= (*b).loop_end {
            hex(b"  rip ", rip);
            fail(b"the instruction pointer is not in the loop", 16);
        }
        let flags = get32(c, C_EFLAGS);
        if flags & 0x200 == 0 || flags & 0xCD5 != 0x44 {
            hex(b"  eflags ", flags as u64);
            fail(b"the flags are not the loop's (ZF and PF set, interrupts on)", 17);
        }
        if (c.add(C_SEGCS) as *const u16).read_unaligned() != 0x33 {
            fail(b"SegCs is not 0x33", 18);
        }
        for i in 0..16 {
            let lo = get64(c, C_XMM0 + i * 16);
            let hi = get64(c, C_XMM0 + i * 16 + 8);
            if [lo, hi] != (*b).xin[i] {
                number(b"  xmm", i as u64);
                hex(b"  got low  ", lo);
                hex(b"  got high ", hi);
                fail(b"an XMM register came back wrong", 19);
            }
        }
        if get32(c, C_MXCSR) != (*b).mxin || get32(c, C_FLTSAVE + 24) != (*b).mxin {
            hex(b"  mxcsr ", get32(c, C_MXCSR) as u64);
            fail(b"MXCSR came back wrong", 20);
        }
        let reported = get32(c, C_FLAGS);
        if reported & CONTEXT_EXCEPTION_REPORTING == 0 || reported & CONTEXT_SERVICE_ACTIVE != 0 {
            hex(b"  flags ", reported as u64);
            fail(b"a thread spinning in the program was reported inside a system call", 21);
        }

        // Read twice, the same both times: it is not moving.
        let c2 = ctx2();
        get_context(h, c2, CONTEXT_ALL_WE_CHECK | CONTEXT_EXCEPTION_REQUEST);
        if memcmp(c, c2, CONTEXT_SIZE) != 0 {
            fail(b"two reads of a suspended thread differed", 22);
        }

        // Changed: three registers, the one that ends the loop, two XMM
        // registers and the rounding mode.
        put64(c, C_RAX, 0x1234_5678_9ABC_DEF0);
        put64(c, C_RAX + 8 * 8, 0x0F0F_0F0F_F0F0_F0F0);
        put64(c, C_RAX + 6 * 8, 0x7777_6666_5555_4444);
        put64(c, C_RAX + 13 * 8, (*b).gin[13] ^ 1);
        put64(c, C_XMM0 + 3 * 16, 0x3333_3333_3333_3333);
        put64(c, C_XMM0 + 3 * 16 + 8, 0x4444_4444_4444_4444);
        put64(c, C_XMM0 + 15 * 16, 0xFFFF_0000_FFFF_0000);
        put64(c, C_XMM0 + 15 * 16 + 8, 0x0000_FFFF_0000_FFFF);
        put32(c, C_MXCSR, 0x5F80);
        put32(c, C_FLAGS, CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_FLOATING_POINT);
        if SetThreadContext(h, c) == 0 {
            number(b"  last error ", GetLastError() as u64);
            fail(b"SetThreadContext refused", 23);
        }
        // And read back before it runs: the write, not what was there.
        get_context(h, c2, CONTEXT_ALL_WE_CHECK);
        if get64(c2, C_RAX) != 0x1234_5678_9ABC_DEF0 || get64(c2, C_XMM0 + 15 * 16) != 0xFFFF_0000_FFFF_0000
            || get32(c2, C_MXCSR) != 0x5F80 {
            fail(b"a read after SetThreadContext did not see the write", 24);
        }
        if ResumeThread(h) != 1 {
            fail(b"ResumeThread on the spinner did not report one", 25);
        }
        wait_for(&raw const (*b).done, b"the spinner did not leave its loop after SetThreadContext", 26);

        let mut want = (*b).gin;
        want[0] = 0x1234_5678_9ABC_DEF0;
        want[8] = 0x0F0F_0F0F_F0F0_F0F0;
        want[6] = 0x7777_6666_5555_4444;
        want[13] ^= 1;
        for i in 0..16 {
            if i != 4 && (*b).gout[i] != want[i] {
                number(b"  register ", i as u64);
                hex(b"  expected ", want[i]);
                hex(b"  saw      ", (*b).gout[i]);
                fail(b"the thread did not resume with the registers it was given", 27);
            }
        }
        let mut xwant = (*b).xin;
        xwant[3] = [0x3333_3333_3333_3333, 0x4444_4444_4444_4444];
        xwant[15] = [0xFFFF_0000_FFFF_0000, 0x0000_FFFF_0000_FFFF];
        for i in 0..16 {
            if (*b).xout[i] != xwant[i] {
                number(b"  xmm", i as u64);
                fail(b"the thread did not resume with the XMM registers it was given", 28);
            }
        }
        if (*b).mxout != 0x5F80 {
            hex(b"  mxcsr ", (*b).mxout as u64);
            fail(b"the thread did not resume with the MXCSR it was given", 29);
        }
    }
    if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 {
        fail(b"the spinner did not finish", 30);
    }
    unsafe { CloseHandle(h) };
    if other_core {
        number(b"  on another core, every register exact, SetThreadContext took - the worker's core: ", core);
    } else {
        say(b"  spinning: 15 general registers, rsp, rip, flags, 16 XMM, MXCSR exact; \
SetThreadContext took and the thread saw it\n");
    }
}

/// A thread asleep in a system call: its context is the call's, its
/// callee-saved values are all findable from its stack pointer, and a
/// new instruction pointer takes effect when the call returns.
fn asleep_in_a_call() {
    let b = block(2);
    fill_patterns(b, 3);
    let event = unsafe { CreateEventA(core::ptr::null_mut(), 1, 0, core::ptr::null()) };
    if event.is_null() {
        fail(b"CreateEventA refused", 40);
    }
    unsafe { (*b).event = event as u64 };
    let h = spawn(waiter, b as u64, 0);
    wait_for(unsafe { &raw const (*b).ready }, b"the waiter never started", 41);
    let c = ctx();
    // It spends nearly all its time inside the call, and a little in
    // the library's loop around it. Asked until it is caught inside.
    let mut tries = 0;
    loop {
        unsafe { Sleep(10) };
        if unsafe { SuspendThread(h) } != 0 {
            fail(b"SuspendThread on the waiter did not report zero", 42);
        }
        get_context(h, c, CONTEXT_ALL_WE_CHECK | CONTEXT_EXCEPTION_REQUEST);
        if get32(c, C_FLAGS) & CONTEXT_SERVICE_ACTIVE != 0 {
            break;
        }
        if unsafe { ResumeThread(h) } != 1 {
            fail(b"ResumeThread on the waiter did not report one", 43);
        }
        tries += 1;
        if tries > 100 {
            fail(b"a thread waiting for ever was never reported inside a system call", 44);
        }
    }
    unsafe {
        let rip = get64(c, C_RIP);
        let code = core::slice::from_raw_parts((rip - 2) as *const u8, 2);
        if code != [0x0F, 0x05] {
            hex(b"  rip ", rip);
            fail(b"a thread in a system call is not just after a syscall instruction", 45);
        }
        if get64(c, C_RAX + 8) != rip {
            fail(b"rcx of a thread in a system call is not its return address", 46);
        }
        if get64(c, C_RAX + 11 * 8) as u32 != get32(c, C_EFLAGS) {
            fail(b"r11 of a thread in a system call is not its flags", 47);
        }
        let rsp = get64(c, C_RSP);
        if rsp >= (*b).rsp || (*b).rsp - rsp > 64 * 1024 {
            hex(b"  rsp     ", rsp);
            hex(b"  waiter's", (*b).rsp);
            fail(b"the stack pointer of a thread in a system call is not below its caller's", 48);
        }
        // What a conservative collector does: every value the thread
        // had in a callee-saved register is either still in one or
        // somewhere between the stack pointer and the caller's frame.
        let words = ((*b).rsp - rsp) / 8;
        let found = |v: u64| -> bool {
            for i in 0..16 {
                if i != 4 && get64(c, C_RAX + i * 8) == v {
                    return true;
                }
            }
            for k in 0..words {
                if ((rsp + k * 8) as *const u64).read_volatile() == v {
                    return true;
                }
            }
            false
        };
        for i in [3usize, 5, 6, 7, 12, 13, 14, 15] {
            if !found((*b).gin[i]) {
                number(b"  register ", i as u64);
                fail(b"a callee-saved value is neither in a register nor on the stack", 49);
            }
        }
        let found_xmm = |v: [u64; 2]| -> bool {
            for i in 0..16 {
                if get64(c, C_XMM0 + i * 16) == v[0] && get64(c, C_XMM0 + i * 16 + 8) == v[1] {
                    return true;
                }
            }
            for k in 0..words.saturating_sub(1) {
                let at = (rsp + k * 8) as *const u64;
                if at.read_volatile() == v[0] && at.add(1).read_volatile() == v[1] {
                    return true;
                }
            }
            false
        };
        for i in 6..16 {
            if !found_xmm((*b).xin[i]) {
                number(b"  xmm", i as u64);
                fail(b"a callee-saved XMM value is neither in a register nor on the stack", 50);
            }
        }

        // Sent elsewhere when the call comes back.
        put64(c, C_RIP, landing as *const () as usize as u64);
        put64(c, C_RSP, (*b).rsp - 8);
        put64(c, C_RAX + 8, b as u64);
        put64(c, C_RAX + 12 * 8, 0x1A4D_1A4D_1A4D_1A4D);
        put32(c, C_FLAGS, CONTEXT_CONTROL | CONTEXT_INTEGER);
        if SetThreadContext(h, c) == 0 {
            fail(b"SetThreadContext refused a thread in a system call", 51);
        }
        if ResumeThread(h) != 1 {
            fail(b"ResumeThread on the waiter did not report one", 52);
        }
        wait_for(&raw const (*b).done, b"the waiter never arrived where its context sent it", 53);
        if (*b).done != 1 || (*b).landed != 0x1A4D_1A4D_1A4D_1A4D {
            fail(b"the waiter came back from its call somewhere other than where it was sent", 54);
        }
    }
    if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 {
        fail(b"the redirected waiter did not end", 55);
    }
    unsafe { CloseHandle(h) };
    say(b"  asleep in a call: just after syscall, rcx/r11 as Windows reports them, every callee-saved \
value findable from rsp, and a new rip taken on the way out\n");
    number(b"    suspends until caught inside the call: ", tries + 1);
}

/// Counts to Windows' limit and back, and a thread that has never run.
fn counts() {
    FRESH_RAN.store(0, Ordering::Release);
    let h = spawn(marks, 0, CREATE_SUSPENDED);
    // Never run: still has registers, the ones it will start with.
    let c = ctx();
    get_context(h, c, CONTEXT_CONTROL | CONTEXT_INTEGER);
    if get64(c, C_RIP) == 0 || get64(c, C_RSP) % 16 != 8 {
        hex(b"  rip ", get64(c, C_RIP));
        hex(b"  rsp ", get64(c, C_RSP));
        fail(b"a thread created suspended has no sensible starting context", 60);
    }
    for n in 1..127u32 {
        let was = unsafe { SuspendThread(h) };
        if was != n {
            number(b"  expected ", n as u64);
            number(b"  got      ", was as u64);
            fail(b"SuspendThread did not count up", 61);
        }
    }
    let refused = unsafe { SuspendThread(h) };
    if refused != u32::MAX || unsafe { GetLastError() } != 156 {
        fail(b"a 128th suspend was not refused with ERROR_SIGNAL_REFUSED", 62);
    }
    for n in (1..=127u32).rev() {
        let was = unsafe { ResumeThread(h) };
        if was != n {
            number(b"  expected ", n as u64);
            number(b"  got      ", was as u64);
            fail(b"ResumeThread did not count down", 63);
        }
    }
    if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 || FRESH_RAN.load(Ordering::Acquire) != 1 {
        fail(b"the thread did not run once its count reached zero", 64);
    }
    if unsafe { ResumeThread(h) } != 0 {
        fail(b"ResumeThread on a finished thread did not report zero", 65);
    }
    unsafe { CloseHandle(h) };
    say(b"  counts: 1..127, the 128th refused, back to zero; a never-run thread has a context\n");
}

/// A thread that suspends itself stops there, and goes on when resumed.
fn self_suspension() {
    let b = block(3);
    let h = spawn(suspends_itself, b as u64, 0);
    wait_for(unsafe { &raw const (*b).ready }, b"the self-suspender never started", 70);
    // Until its own suspend has happened: then a suspend from here finds
    // the count at one.
    let began = unsafe { GetTickCount() };
    loop {
        let was = unsafe { SuspendThread(h) };
        if was == 1 {
            break;
        }
        unsafe { ResumeThread(h) };
        if unsafe { GetTickCount() }.wrapping_sub(began) > 10_000 {
            fail(b"a thread that suspended itself never had a count of one", 71);
        }
        unsafe { Sleep(1) };
    }
    let c = ctx();
    get_context(h, c, CONTEXT_CONTROL | CONTEXT_EXCEPTION_REQUEST);
    if get32(c, C_FLAGS) & CONTEXT_SERVICE_ACTIVE == 0 {
        fail(b"a thread suspended by itself was not reported inside its SuspendThread call", 72);
    }
    if read(unsafe { &raw const (*b).done }) != 0 {
        fail(b"a thread that suspended itself went on running", 73);
    }
    if unsafe { ResumeThread(h) } != 2 || unsafe { ResumeThread(h) } != 1 {
        fail(b"resuming a self-suspended thread did not count down from two", 74);
    }
    wait_for(unsafe { &raw const (*b).done }, b"a self-suspended thread did not go on once resumed", 75);
    if read(unsafe { &raw const (*b).answer }) != 0 {
        fail(b"SuspendThread on itself did not report zero", 76);
    }
    unsafe { WaitForSingleObject(h, 5000) };
    unsafe { CloseHandle(h) };
    say(b"  self-suspension: stopped inside its own call, went on when resumed, answered zero\n");
}

/// Reads its own registers at the call: r12 as set just before it, and
/// the return address of the call to `GetThreadContext` as Rip.
#[unsafe(naked)]
unsafe extern "win64" fn own_context(_context: *mut u8, _after: *mut u64) {
    naked_asm!(
        "push r12",
        "push rbx",
        "sub rsp, 40",
        "mov rbx, rdx",
        "mov r12, 0x0123456789abcdef",
        "mov rdx, rcx",
        "mov rcx, -2",
        "call {get}",
        "2:",
        "lea rax, [rip + 2b]",
        "mov [rbx], rax",
        "add rsp, 40",
        "pop rbx",
        "pop r12",
        "ret",
        get = sym GetThreadContext,
    )
}

/// A collector's stop-the-world, on the handles the threads gave it: each
/// a duplicate of the thread's own `GetCurrentThread()`. The duplicate
/// must name the thread that made it. kernel32 handed the pseudo-handle
/// back unchanged, so every registered thread's handle was -2, and
/// IL2CPP's collector, suspending "another thread", suspended itself and
/// never woke - Monsters & Memories' main thread, for good.
fn a_collectors_own_handles() {
    let b = block(5 + GC_THREADS);
    let created = spawn(registers, b as u64, 0);
    wait_for(unsafe { &raw const (*b).ready }, b"the registering thread never started", 131);
    let own = read(unsafe { &raw const (*b).answer }) as Handle;
    if own.is_null() || own as isize == -2 || own as isize == -1 {
        hex(b"  handle ", own as u64);
        fail(b"DuplicateHandle of GetCurrentThread() did not give a handle of its own", 132);
    }
    let dog = spawn(watchdog, 0, 0);
    let was = unsafe { SuspendThread(own) };
    WATCHED.store(1, Ordering::Release);
    if was != 0 {
        fail(b"SuspendThread through a duplicated handle did not report zero", 133);
    }
    let frozen = read(unsafe { &raw const (*b).counter });
    unsafe { Sleep(20) };
    if read(unsafe { &raw const (*b).counter }) != frozen {
        fail(b"the thread a duplicated handle names kept running once suspended through it", 134);
    }
    let c = ctx();
    get_context(own, c, CONTEXT_CONTROL | CONTEXT_INTEGER);
    let (rsp, rip) = (get64(c, C_RSP), get64(c, C_RIP));
    unsafe {
        if rsp != (*b).rsp || rip < (*b).loop_start || rip >= (*b).loop_end {
            hex(b"  rsp ", rsp);
            hex(b"  rip ", rip);
            fail(b"GetThreadContext through a duplicated handle did not read that thread", 135);
        }
    }
    // One thread, two handles, one count.
    unsafe {
        if SuspendThread(created) != 1 || ResumeThread(own) != 2 || ResumeThread(created) != 1 {
            fail(b"a thread's duplicated handle and CreateThread's did not share one suspend count", 136);
        }
    }
    let began = unsafe { GetTickCount() };
    while read(unsafe { &raw const (*b).counter }) == frozen {
        unsafe { Sleep(1) };
        if unsafe { GetTickCount() }.wrapping_sub(began) > 10_000 {
            fail(b"the thread did not go on once resumed through its handles", 137);
        }
    }
    unsafe {
        WaitForSingleObject(dog, 5000);
        CloseHandle(dog);
        // Held to the end of the process, as the stop-the-world's are.
        SuspendThread(created);
    }
    say(b"  a thread's own duplicated handle: suspends that thread, not the caller, on one count with CreateThread's\n");
}

fn own_thread() {
    let c = ctx();
    let mut after = 0u64;
    unsafe {
        memset(c, 0, CONTEXT_SIZE);
        put32(c, C_FLAGS, CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_FLOATING_POINT);
        own_context(c, &mut after);
    }
    if get64(c, C_RAX + 12 * 8) != 0x0123_4567_89AB_CDEF {
        fail(b"GetThreadContext on this thread did not have r12 as it was at the call", 80);
    }
    if get64(c, C_RIP) != after {
        hex(b"  rip   ", get64(c, C_RIP));
        hex(b"  after ", after);
        fail(b"GetThreadContext on this thread did not have Rip at the call's return", 81);
    }
    if get32(c, C_MXCSR) != 0x1F80 {
        fail(b"GetThreadContext on this thread did not have this thread's MXCSR", 82);
    }
    say(b"  this thread: registers as at the call\n");
}

/// XCR0 as ring 3 can read it: XGETBV, which is only allowed when
/// CPUID's OSXSAVE bit says the kernel turned XSAVE on.
fn xcr0() -> u64 {
    let osxsave = core::arch::x86_64::__cpuid_count(1, 0).ecx & (1 << 27) != 0;
    if !osxsave {
        return 3;
    }
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") lo, out("edx") hi,
                         options(nostack, preserves_flags, nomem));
    }
    (hi as u64) << 32 | lo as u64
}

/// The extended-context calls, and the refusals.
fn the_calls_around_it() {
    unsafe {
        // What the processor says is enabled: XCR0, when CPUID's OSXSAVE
        // says XGETBV may be asked; the legacy two when not. AVX is the
        // only feature the kernel adds (AVXTEST.EXE checks it whole).
        let enabled = xcr0();
        let avx = enabled & 4 != 0;
        if GetEnabledXStateFeatures() != enabled || enabled & !7 != 0 || enabled & 3 != 3 {
            fail(b"GetEnabledXStateFeatures did not say what XGETBV says", 90);
        }
        let mut length = 0u32;
        if InitializeContext(core::ptr::null_mut(), CONTEXT_ALL_WE_CHECK, core::ptr::null_mut(), &mut length) != 0
            || GetLastError() != 122 || (length as usize) < CONTEXT_SIZE {
            fail(b"InitializeContext with no buffer did not ask for one", 91);
        }
        static mut BUFFER: [u8; 1400] = [0; 1400];
        let mut at: *mut u8 = core::ptr::null_mut();
        let mut size = 1400u32;
        if InitializeContext((&raw mut BUFFER) as *mut c_void, CONTEXT_ALL_WE_CHECK, &mut at, &mut size) == 0
            || at as usize % 16 != 0 || get32(at, C_FLAGS) != CONTEXT_ALL_WE_CHECK {
            fail(b"InitializeContext did not lay out an aligned CONTEXT", 92);
        }
        let mut xsize = 1400u32;
        let laid = InitializeContext((&raw mut BUFFER) as *mut c_void, CONTEXT_ALL_WE_CHECK | CONTEXT_XSTATE,
                                     &mut at, &mut xsize);
        let error = GetLastError();
        if avx {
            // Room for the extended state too, which 1400 bytes is not.
            if laid != 0 || error != 122 || (xsize as usize) < CONTEXT_SIZE + 24 + 64 + 256 {
                fail(b"InitializeContext with XSTATE did not ask for room for the extended state", 93);
            }
        } else if laid != 0 || error != 50 {
            fail(b"InitializeContext with XSTATE was not refused as unsupported", 93);
        }
        let mut len = 0u32;
        if LocateXStateFeature(ctx(), 1, &mut len) != ctx().add(C_XMM0) || len != 256
            || !LocateXStateFeature(ctx(), 2, &mut len).is_null() {
            fail(b"LocateXStateFeature did not find SSE in FltSave and nothing else", 94);
        }
        // CopyContext: the integer part only.
        memset(ctx(), 0x11, CONTEXT_SIZE);
        put32(ctx(), C_FLAGS, CONTEXT_ALL_WE_CHECK);
        memset(ctx2(), 0, CONTEXT_SIZE);
        if CopyContext(ctx2(), CONTEXT_INTEGER, ctx()) == 0 || get64(ctx2(), C_RAX) != 0x1111_1111_1111_1111
            || get64(ctx2(), C_RIP) != 0 {
            fail(b"CopyContext did not copy the integer part and only that", 95);
        }
        // Refusals: an unaligned CONTEXT, a handle that is no thread, a
        // stack pointer in the kernel's half.
        let h = spawn(marks, 0, CREATE_SUSPENDED);
        let odd = ctx().add(8);
        put32(odd, C_FLAGS, CONTEXT_CONTROL);
        if GetThreadContext(h, odd) != 0 || GetLastError() != 998 {
            fail(b"an unaligned CONTEXT was not refused with ERROR_NOACCESS", 96);
        }
        put32(ctx(), C_FLAGS, CONTEXT_CONTROL);
        if GetThreadContext(0x1234 as Handle, ctx()) != 0 || GetLastError() != 6 {
            fail(b"a handle that names no thread was not refused", 97);
        }
        get_context(h, ctx(), CONTEXT_CONTROL);
        put64(ctx(), C_RSP, 0xFFFF_8000_0000_0000);
        if SetThreadContext(h, ctx()) != 0 || GetLastError() != 87 {
            fail(b"a kernel stack pointer was not refused", 98);
        }
        ResumeThread(h);
        WaitForSingleObject(h, 5000);
        CloseHandle(h);
    }
    say(b"  InitializeContext, CopyContext, the XState calls and the refusals answered as Windows does\n");
}

/// Stop the world, a thousand times: every thread suspended, every stack
/// scanned from its reported pointer, every counter unmoved until the
/// resume.
fn stop_the_world() {
    let here = this_core();
    let mut threads = [core::ptr::null_mut::<c_void>(); GC_THREADS];
    let mut elsewhere = 0;
    for i in 0..GC_THREADS {
        let b = block(4 + i);
        // The last two on other cores, the rest here.
        threads[i] = if i >= GC_THREADS - 2 {
            spawn_on(here ^ 1, counter, b as u64)
        } else {
            spawn(counter, b as u64, 0)
        };
        wait_for(unsafe { &raw const (*b).ready }, b"a counting thread never started", 100);
        if read(unsafe { &raw const (*b).core }) != here as u64 {
            elsewhere += 1;
        }
    }
    let c = ctx();
    let mut frozen = [0u64; GC_THREADS];
    let mut scanned = 0u64;
    let began = unsafe { GetTickCount() };
    for round in 0..1000u32 {
        for (i, &h) in threads.iter().enumerate() {
            if unsafe { SuspendThread(h) } != 0 {
                fail(b"SuspendThread in a stop-the-world did not report zero", 101);
            }
            frozen[i] = read(unsafe { &raw const (*block(4 + i)).counter });
        }
        for (i, &h) in threads.iter().enumerate() {
            let b = block(4 + i);
            get_context(h, c, CONTEXT_CONTROL | CONTEXT_INTEGER);
            let rsp = get64(c, C_RSP);
            let rip = get64(c, C_RIP);
            unsafe {
                if rsp != (*b).rsp || rip < (*b).loop_start || rip >= (*b).loop_end {
                    hex(b"  rsp ", rsp);
                    hex(b"  rip ", rip);
                    fail(b"a stopped thread's stack or instruction pointer was wrong", 102);
                }
                // The scan: every word from the reported stack pointer to
                // the top of the stack, as a collector reads them.
                let mut seen = 0;
                let mut at = rsp;
                while at < (*b).stack_base {
                    let v = (at as *const u64).read_volatile();
                    if SENTINELS.contains(&v) {
                        seen += 1;
                    }
                    at += 8;
                    scanned += 1;
                }
                if seen < 4 {
                    fail(b"a scan from the reported stack pointer missed what was pushed", 103);
                }
            }
        }
        for i in 0..GC_THREADS {
            if read(unsafe { &raw const (*block(4 + i)).counter }) != frozen[i] {
                number(b"  round ", round as u64);
                number(b"  thread ", i as u64);
                fail(b"a thread ran between its suspend and its resume", 104);
            }
        }
        for &h in threads.iter() {
            if unsafe { ResumeThread(h) } != 1 {
                fail(b"ResumeThread in a stop-the-world did not report one", 105);
            }
        }
        if round % 8 == 0 {
            unsafe { Sleep(0) };
        }
    }
    let took = unsafe { GetTickCount() }.wrapping_sub(began);
    // They ran in between, or this proved nothing.
    unsafe { Sleep(50) };
    for i in 0..GC_THREADS {
        if read(unsafe { &raw const (*block(4 + i)).counter }) == 0 {
            fail(b"a counting thread never counted", 106);
        }
    }
    // Held from here to the end of the process, so that the cases after
    // this have the cores to themselves - the two-core one needs both
    // threads it starts actually running at once.
    for &h in threads.iter() {
        unsafe { SuspendThread(h) };
    }
    number(b"  stop-the-world: 1000 rounds of 8 threads, on another core: ", elsewhere);
    number(b"    words scanned: ", scanned);
    number(b"    milliseconds: ", took as u64);
    if elsewhere == 0 {
        fail(b"no counting thread was on another core", 107);
    }
}

// ---- a call's arguments are the call's own -------------------------------------

/// The kernel's call that lists a directory entry by index: `entry(dir,
/// len, index, record)`, the record 832 bytes - size, flag, alias, then
/// the name at 64. Made directly, not through kernel32, so that nothing
/// in this program depends on the registers the call comes back with: a
/// `SetThreadContext` of the general registers decides those.
const SYS_ENTRY: u64 = 19;
const RECORD: usize = 832;
const NAME_AT: usize = 64;

#[unsafe(naked)]
unsafe extern "win64" fn entry_call(_dir: *const u8, _len: u64, _index: u64, _record: *mut u8) -> u64 {
    naked_asm!(
        "push rdi",
        "push rsi",
        "mov rdi, rcx",
        "mov rsi, rdx",
        "mov rdx, r8",
        "mov r10, r9",
        "mov eax, {n}",
        "syscall",
        "pop rsi",
        "pop rdi",
        "ret",
        n = const SYS_ENTRY,
    )
}

#[repr(C, align(16))]
struct Record([u8; RECORD]);

static mut REAL: Record = Record([0; RECORD]);
static mut DECOY: Record = Record([0; RECORD]);
static mut EXPECTED: [[u8; 64]; 2] = [[0; 64]; 2];
static ROOT: [u8; 1] = [b'\\'];
static ARGS_STOP: AtomicU64 = AtomicU64::new(0);
static ARGS_CALLS: AtomicU64 = AtomicU64::new(0);
static ARGS_WRONG: AtomicU64 = AtomicU64::new(0);
static CHURNED: AtomicU64 = AtomicU64::new(0);

/// Lists the root's first two entries over and over, and checks each
/// answer is the entry it asked for, in the record it named.
extern "win64" fn lists(_: u64) -> u32 {
    while ARGS_STOP.load(Ordering::Acquire) == 0 {
        for index in 0..2u64 {
            unsafe {
                let real = (&raw mut REAL.0) as *mut u8;
                memset(real, 0, RECORD);
                entry_call(ROOT.as_ptr(), 1, index, real);
                let got = core::slice::from_raw_parts(real.add(NAME_AT), 64);
                let expected = &*(&raw const EXPECTED);
                if got != &expected[index as usize][..] {
                    ARGS_WRONG.fetch_add(1, Ordering::AcqRel);
                }
            }
            ARGS_CALLS.fetch_add(1, Ordering::AcqRel);
        }
    }
    0
}

/// Writes and deletes a file in a loop, so that the listing above finds
/// the volume busy and gives up its core in the middle of its call -
/// which is the moment this case is about.
extern "win64" fn churns(_: u64) -> u32 {
    static BYTES: [u8; 16384] = [0x5A; 16384];
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    while ARGS_STOP.load(Ordering::Acquire) == 0 {
        unsafe {
            let f = CreateFileA(b"CTXCHURN.TMP\0".as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(),
                                CREATE_ALWAYS, 0, core::ptr::null_mut());
            if !f.is_null() && f as isize != -1 {
                let mut wrote = 0u32;
                WriteFile(f, BYTES.as_ptr(), BYTES.len() as u32, &mut wrote, core::ptr::null_mut());
                CloseHandle(f);
                DeleteFileA(b"CTXCHURN.TMP\0".as_ptr());
            }
            CHURNED.fetch_add(1, Ordering::AcqRel);
            Sleep(0);
        }
    }
    0
}

/// A thread inside a call that gives up its core partway - after the
/// kernel has checked the buffer it was handed and before it writes it -
/// has its general registers rewritten by `SetThreadContext`, over and
/// over: the record pointer moved to a decoy, the index changed. The
/// call must finish with the arguments it was made with: the decoy never
/// written, every answer the entry asked for.
///
/// What this catches: a kernel that reads a call's arguments out of the
/// thread's trap frame - which belongs to `SetThreadContext` while the
/// thread is stopped - rather than a copy taken when the call began. The
/// first version did, and a sibling thread could turn a call's checked
/// buffer into a write anywhere.
fn arguments_are_the_calls_own() {
    unsafe {
        for index in 0..2u64 {
            let real = (&raw mut REAL.0) as *mut u8;
            memset(real, 0, RECORD);
            if entry_call(ROOT.as_ptr(), 1, index, real) != 0 {
                fail(b"the root's first two entries could not be listed", 110);
            }
            let name = core::slice::from_raw_parts(real.add(NAME_AT), 64);
            let expected = &mut *(&raw mut EXPECTED);
            expected[index as usize].copy_from_slice(name);
        }
        let expected = &*(&raw const EXPECTED);
        if expected[0] == expected[1] {
            fail(b"the root's first two entries have the same name", 111);
        }
    }
    let lister = spawn(lists, 0, 0);
    let churner = spawn(churns, 0, 0);
    let c = ctx();
    let decoy = unsafe { (&raw mut DECOY.0) as *mut u8 as u64 };
    let mut caught = 0u64;
    let began = unsafe { GetTickCount() };
    while caught < 300 && unsafe { GetTickCount() }.wrapping_sub(began) < 15_000 {
        unsafe {
            if SuspendThread(lister) == u32::MAX {
                fail(b"SuspendThread on the lister refused", 112);
            }
            get_context(lister, c, CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_EXCEPTION_REQUEST);
            // Inside its own call - the only call it makes - and so
            // stopped where the call gave up the core.
            if get32(c, C_FLAGS) & CONTEXT_SERVICE_ACTIVE != 0 && get64(c, C_RAX) == SYS_ENTRY {
                let index = get64(c, C_RAX + 2 * 8);
                put64(c, C_RAX + 10 * 8, decoy);
                put64(c, C_RAX + 2 * 8, index ^ 1);
                put32(c, C_FLAGS, CONTEXT_INTEGER);
                if SetThreadContext(lister, c) == 0 {
                    fail(b"SetThreadContext refused the lister inside its call", 113);
                }
                caught += 1;
            }
            if ResumeThread(lister) != 1 {
                fail(b"ResumeThread on the lister did not report one", 114);
            }
            Sleep(0);
        }
    }
    ARGS_STOP.store(1, Ordering::Release);
    unsafe {
        WaitForSingleObject(lister, 10_000);
        WaitForSingleObject(churner, 10_000);
        CloseHandle(lister);
        CloseHandle(churner);
        let d = core::slice::from_raw_parts((&raw const DECOY.0) as *const u8, RECORD);
        if d.iter().any(|&b| b != 0) {
            fail(b"a call wrote to a buffer SetThreadContext named after the call began", 115);
        }
    }
    if ARGS_WRONG.load(Ordering::Acquire) != 0 {
        number(b"  wrong answers: ", ARGS_WRONG.load(Ordering::Acquire));
        fail(b"a call answered for an index SetThreadContext named after the call began", 116);
    }
    number(b"  a call's arguments are its own - stopped inside the call and rewritten, times: ", caught);
    number(b"    calls made: ", ARGS_CALLS.load(Ordering::Acquire));
    // Under QEMU the volume is slow enough that the lister gives up its
    // core inside the call hundreds of times a run. On real hardware the
    // root is in the cache and the call may never wait at all - so there
    // a catch is not owed, and `a_blocked_calls_registers` below makes
    // the same point with a call that always waits.
    if caught == 0 {
        if virtualised() {
            fail(b"the lister was never caught inside its call, so nothing was tested", 117);
        }
        say(b"    never caught inside the call here - the listing came from the cache; the pipe case covers it\n");
    }
}

/// Whether this runs under a hypervisor: CPUID leaf 1, ECX bit 31.
fn virtualised() -> bool {
    unsafe { core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0 }
}

// ---- a call that always waits -----------------------------------------------------

const SYS_READ: u64 = 6;
const SYS_PIPE: u64 = 24;
const SYS_WRITE_TO: u64 = 25;

#[unsafe(naked)]
unsafe extern "win64" fn raw3(_n: u64, _a: u64, _b: u64, _c: u64) -> u64 {
    naked_asm!(
        "push rdi",
        "push rsi",
        "mov eax, ecx",
        "mov rdi, rdx",
        "mov rsi, r8",
        "mov rdx, r9",
        "syscall",
        "pop rsi",
        "pop rdi",
        "ret",
    )
}

static mut PIPE_INTO: Record = Record([0; RECORD]);
static mut PIPE_DECOY: Record = Record([0; RECORD]);
static PIPE_READ_END: AtomicU64 = AtomicU64::new(0);
static PIPE_ANSWER: AtomicU64 = AtomicU64::new(0);
static PIPE_DONE: AtomicU64 = AtomicU64::new(0);
const PIPE_MESSAGE: &[u8; 16] = b"muninn-pipe-case";
const PIPE_MARKER: u64 = 0x5EED_0F_C0FFEE;

/// Reads 64 bytes from an empty pipe with a raw call, and keeps what the
/// call came back with in `rax`.
extern "win64" fn reads_the_pipe(_: u64) -> u32 {
    unsafe {
        let into = (&raw mut PIPE_INTO.0) as *mut u8 as u64;
        let answer = raw3(SYS_READ, PIPE_READ_END.load(Ordering::Acquire), into, 64);
        PIPE_ANSWER.store(answer, Ordering::Release);
    }
    PIPE_DONE.store(1, Ordering::Release);
    0
}

/// The same point as `arguments_are_the_calls_own`, made with a call
/// that is certain to wait: a read from an empty pipe sleeps inside the
/// kernel after its buffer has been checked, until somebody writes.
///
/// While it sleeps its general registers are rewritten - the buffer
/// moved to a decoy, the length to 1, `rax` to a marker. When the write
/// comes, the call must copy into the buffer it was given, all 16 bytes,
/// and the program must come back with the marker in `rax`: the
/// registers a `SetThreadContext` wrote are the program's from then on,
/// and the call's own answer does not overwrite them. A kernel that runs
/// calls on the live frame fails the last check whatever it reads.
fn a_blocked_calls_registers() {
    let pair = unsafe { raw3(SYS_PIPE, 0, 0, 0) };
    let (read_end, write_end) = (pair & 0xFFFF_FFFF, pair >> 32);
    if pair == u64::MAX || read_end == 0 || write_end == 0 {
        fail(b"a pipe could not be made", 120);
    }
    PIPE_READ_END.store(read_end, Ordering::Release);
    let reader = spawn(reads_the_pipe, 0, 0);
    let c = ctx();
    let decoy = unsafe { (&raw mut PIPE_DECOY.0) as *mut u8 as u64 };
    let began = unsafe { GetTickCount() };
    loop {
        if unsafe { GetTickCount() }.wrapping_sub(began) > 5_000 {
            fail(b"the pipe reader was never seen inside its read", 121);
        }
        unsafe {
            if SuspendThread(reader) == u32::MAX {
                fail(b"SuspendThread on the pipe reader refused", 122);
            }
            get_context(reader, c, CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_EXCEPTION_REQUEST);
            let inside = get32(c, C_FLAGS) & CONTEXT_SERVICE_ACTIVE != 0 && get64(c, C_RAX) == SYS_READ;
            if inside {
                put64(c, C_RAX, PIPE_MARKER);
                put64(c, C_RAX + 2 * 8, 1);
                put64(c, C_RAX + 6 * 8, decoy);
                put32(c, C_FLAGS, CONTEXT_INTEGER);
                if SetThreadContext(reader, c) == 0 {
                    fail(b"SetThreadContext refused the pipe reader inside its read", 123);
                }
            }
            if ResumeThread(reader) != 1 {
                fail(b"ResumeThread on the pipe reader did not report one", 124);
            }
            if inside {
                break;
            }
            Sleep(1);
        }
    }
    let wrote = unsafe { raw3(SYS_WRITE_TO, write_end, PIPE_MESSAGE.as_ptr() as u64, PIPE_MESSAGE.len() as u64) };
    if wrote != PIPE_MESSAGE.len() as u64 {
        number(b"  the write answered: ", wrote);
        fail(b"the pipe write did not take all 16 bytes", 125);
    }
    unsafe {
        WaitForSingleObject(reader, 5_000);
        CloseHandle(reader);
    }
    if PIPE_DONE.load(Ordering::Acquire) == 0 {
        fail(b"the pipe reader never came back from its read", 126);
    }
    let d = unsafe { core::slice::from_raw_parts((&raw const PIPE_DECOY.0) as *const u8, RECORD) };
    if d.iter().any(|&b| b != 0) {
        fail(b"the pipe read wrote to the decoy SetThreadContext named while it waited", 127);
    }
    let got = unsafe { core::slice::from_raw_parts((&raw const PIPE_INTO.0) as *const u8, 16) };
    if got != &PIPE_MESSAGE[..] {
        fail(b"the pipe read did not put all 16 bytes in the buffer it was given", 128);
    }
    let answer = PIPE_ANSWER.load(Ordering::Acquire);
    if answer != PIPE_MARKER {
        hex(b"  rax came back as ", answer);
        fail(b"the call's answer overwrote the rax SetThreadContext wrote", 129);
    }
    say(b"  a call that waits: rewritten while asleep in a pipe read, it filled its own buffer, all 16 bytes, and rax stayed as written\n");
}

// ---- reads and writes from two cores at once ------------------------------------

static mut CTX3: Ctx = Ctx([0; CONTEXT_SIZE]);
static SETS_DONE: AtomicU64 = AtomicU64::new(0);
static SET_TARGET: AtomicU64 = AtomicU64::new(0);

/// How many writes the two-core case makes.
const SETS: u64 = 20_000;

/// Writes every general register and every XMM register of the target
/// as one value, a different value each time - the XMM part being the
/// 512-byte image, which is the widest window a read could land in.
extern "win64" fn sets(_: u64) -> u32 {
    let target = SET_TARGET.load(Ordering::Acquire) as Handle;
    let c = unsafe { (&raw mut CTX3.0) as *mut u8 };
    for i in 1..=SETS {
        let v = 0x7E57_0000_0000_0000 | i;
        unsafe {
            memset(c, 0, CONTEXT_SIZE);
            for r in 0..16 {
                if r != 4 {
                    put64(c, C_RAX + r * 8, v);
                }
                put64(c, C_XMM0 + r * 16, v);
                put64(c, C_XMM0 + r * 16 + 8, !v);
            }
            put32(c, C_MXCSR, 0x1F80);
            put32(c, C_FLTSAVE + 24, 0x1F80);
            put32(c, C_FLAGS, CONTEXT_INTEGER | CONTEXT_FLOATING_POINT);
            if SetThreadContext(target, c) == 0 {
                SETS_DONE.store(2, Ordering::Release);
                return 1;
            }
        }
    }
    SETS_DONE.store(1, Ordering::Release);
    0
}

/// One thread writing a suspended thread's registers from another core
/// while this one reads them: every read must be one write's registers,
/// never two writes' mixed - general and vector registers alike.
fn reads_and_writes_at_once() {
    let here = this_core();
    let b = block(4 + GC_THREADS);
    // A counting thread, held for good once suspended: its registers are
    // about to be nonsense, and the process's end takes it.
    let target = spawn(counter, b as u64, CREATE_SUSPENDED);
    if unsafe { ResumeThread(target) } != 1 {
        fail(b"could not start the target", 120);
    }
    unsafe { Sleep(10) };
    if unsafe { SuspendThread(target) } != 0 {
        fail(b"SuspendThread on the target did not report zero", 121);
    }
    SET_TARGET.store(target as u64, Ordering::Release);
    let setter = spawn_on(here ^ 1, sets, 0);
    let c = ctx();
    let mut reads = 0u64;
    let mut distinct = 0u64;
    let mut last = 0u64;
    while SETS_DONE.load(Ordering::Acquire) == 0 {
        get_context(target, c, CONTEXT_INTEGER | CONTEXT_FLOATING_POINT);
        let first = get64(c, C_RAX);
        if first >> 48 != 0x7E57 {
            // Before the first write landed: the thread's own registers.
            continue;
        }
        for r in 0..16 {
            let general = if r == 4 { first } else { get64(c, C_RAX + r * 8) };
            let low = get64(c, C_XMM0 + r * 16);
            let high = get64(c, C_XMM0 + r * 16 + 8);
            if general != first || low != first || high != !first {
                number(b"  register ", r as u64);
                hex(b"  rax  ", first);
                hex(b"  this ", general);
                hex(b"  xmm  ", low);
                fail(b"one GetThreadContext returned two SetThreadContexts' registers mixed", 122);
            }
        }
        if first != last {
            distinct += 1;
            last = first;
        }
        reads += 1;
    }
    if SETS_DONE.load(Ordering::Acquire) != 1 {
        fail(b"SetThreadContext from another core refused", 123);
    }
    unsafe {
        WaitForSingleObject(setter, 5000);
        CloseHandle(setter);
    }
    number(b"  reads and writes at once from two cores, never mixed - reads: ", reads);
    number(b"    different writes seen: ", distinct);
}

// ---- TerminateThread ------------------------------------------------------------

static STANDING: AtomicU64 = AtomicU64::new(0);
static NEVER_SET: AtomicU64 = AtomicU64::new(0);

/// What a thread does until it is terminated: 0 spins, 1 sleeps for good,
/// 2 waits for an event nobody sets, 3 ends itself by a real handle to
/// itself, 4 by the pseudo-handle, 5 returns 77.
extern "win64" fn stands(how: u64) -> u32 {
    STANDING.store(1, Ordering::Release);
    unsafe {
        match how {
            0 => loop { core::hint::spin_loop() },
            1 => Sleep(u32::MAX),
            2 => { WaitForSingleObject(NEVER_SET.load(Ordering::Acquire) as Handle, u32::MAX); }
            3 => {
                let mut real = core::ptr::null_mut();
                DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(),
                                &mut real, 0, 0, 2);
                TerminateThread(real, 1003);
            }
            4 => { TerminateThread(GetCurrentThread(), 1004); }
            _ => return 77,
        }
    }
    // Only a thread that outlived its end gets here.
    FRESH_RAN.fetch_add(1, Ordering::AcqRel);
    1
}

fn ended_with(h: Handle, code: u32, what: &[u8], number_of_it: u32) {
    let mut got = 0u32;
    if unsafe { WaitForSingleObject(h, 5000) } != WAIT_OBJECT_0 {
        fail(what, number_of_it);
    }
    if unsafe { GetExitCodeThread(h, &mut got) } == 0 || got != code {
        number(b"  expected ", code as u64);
        number(b"  got      ", got as u64);
        fail(what, number_of_it);
    }
    unsafe { CloseHandle(h) };
}

fn terminated() {
    FRESH_RAN.store(0, Ordering::Release);
    let event = unsafe { CreateEventA(core::ptr::null_mut(), 1, 0, core::ptr::null()) };
    NEVER_SET.store(event as u64, Ordering::Release);
    let end = |h: Handle, code: u32| {
        if unsafe { TerminateThread(h, code) } == 0 {
            number(b"  last error ", unsafe { GetLastError() } as u64);
            fail(b"TerminateThread refused", 160);
        }
    };
    let other = (this_core() + 1) % 4;
    // Round and round, so that a slot not given back runs out.
    for round in 0..20u32 {
        for how in 0..5u64 {
            STANDING.store(0, Ordering::Release);
            let h = if round % 2 == 0 { spawn(stands, how, 0) } else { spawn_on(other, stands, how) };
            wait_for(STANDING.as_ptr(), b"a thread to terminate never started", 161);
            if how == 1 || how == 2 {
                unsafe { Sleep(2) };
            }
            if how < 3 {
                end(h, 1000 + how as u32);
            }
            ended_with(h, 1000 + how as u32, b"a terminated thread did not end with its code", 162);
        }
        // Suspended where it spins, and before its first instruction.
        STANDING.store(0, Ordering::Release);
        let h = spawn(stands, 0, 0);
        wait_for(STANDING.as_ptr(), b"a thread to terminate never started", 163);
        unsafe { SuspendThread(h) };
        end(h, 1005);
        ended_with(h, 1005, b"a suspended thread was not terminated", 164);
        let h = spawn(marks, 0, CREATE_SUSPENDED);
        end(h, 1006);
        ended_with(h, 1006, b"a thread that never ran was not terminated", 165);
    }
    if FRESH_RAN.load(Ordering::Acquire) != 0 {
        fail(b"a terminated thread went on running", 166);
    }
    // One that has finished keeps its own exit code.
    let h = spawn(stands, 5, 0);
    unsafe { WaitForSingleObject(h, 5000) };
    end(h, 9);
    ended_with(h, 77, b"terminating a finished thread changed its exit code", 167);
    if unsafe { TerminateThread(core::ptr::null_mut(), 1) } != 0 || unsafe { GetLastError() } != 6 {
        fail(b"terminating no thread was not refused as an invalid handle", 168);
    }
    unsafe { CloseHandle(event) };
    say(b"  terminated: spinning, asleep, waiting, suspended, never run, and by themselves\n");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"ctxtest: another thread's registers, exactly\n");
    own_thread();
    the_calls_around_it();
    spinning(0, false);
    spinning(1, true);
    asleep_in_a_call();
    counts();
    self_suspension();
    a_collectors_own_handles();
    stop_the_world();
    arguments_are_the_calls_own();
    a_blocked_calls_registers();
    reads_and_writes_at_once();
    terminated();
    say(b"  every answer was right\n");
    unsafe { ExitProcess(0) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
