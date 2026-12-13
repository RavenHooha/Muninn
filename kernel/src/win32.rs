//! The thinnest possible kernel32.
//!
//! A Windows program calls `WriteConsoleA`. Something has to be at
//! that address, and it cannot be kernel code: the program runs in
//! ring 3 and the kernel's pages are not user-accessible, so a call
//! into one faults before it does anything. Whatever the import table
//! points at has to be ring 3 code that makes a system call.
//!
//! So: a page in the process's own address space, holding one small
//! thunk per function. Each takes arguments in the Windows x64
//! convention - rcx, rdx, r8, r9 - moves them into the register
//! positions this kernel's system calls use, and asks.
//!
//! They are written here as naked functions and copied into that page,
//! the same way the built-in ring 3 programs are. That means they must
//! refer to nothing by address: no strings, no statics, no calls. Each
//! is a handful of instructions and a `syscall`, which is all a thunk
//! should ever be.
//!
//! This is thirty functions short of running anything real. It is
//! three functions long because three is what proves the mechanism,
//! and the mechanism is the part that was uncertain.

use crate::syscall::{SYS_EXIT, SYS_WRITE};

/// Bytes reserved for each thunk in the shim page. Generous: the
/// longest of these is under forty.
pub const SLOT: u64 = 64;

/// A made-up console handle.
///
/// Windows programs pass whatever `GetStdHandle` returned straight
/// back in, and this kernel has exactly one place for text to go, so
/// the value only has to be distinguishable from null.
const CONSOLE: u64 = 1;

/// `GetStdHandle(which)` - the same handle whatever is asked for.
#[unsafe(naked)]
unsafe extern "C" fn get_std_handle() {
    core::arch::naked_asm!("mov eax, {h}", "ret", h = const CONSOLE as u32)
}

/// `WriteConsoleA(handle, buffer, length, written, reserved)`.
///
/// Windows puts the buffer in rdx and the length in r8; the write
/// system call wants them in rdi and rsi. `written` is an out
/// parameter the caller may or may not have provided, and a program
/// that passes null for it is within its rights, so it is checked.
#[unsafe(naked)]
unsafe extern "C" fn write_console() {
    core::arch::naked_asm!(
        "mov rdi, rdx",
        "mov rsi, r8",
        "mov rax, {write}",
        "syscall",
        // rsi still holds the length: the system call stub restores
        // every register but rax from the frame it saved.
        "test r9, r9",
        "jz 2f",
        "mov [r9], esi",
        "2:",
        // TRUE. A Windows program checks this and gives up if it is
        // zero, which would be a confusing way to find out that a
        // thunk forgot to set it.
        "mov eax, 1",
        "ret",
        write = const SYS_WRITE,
    )
}

/// `ExitProcess(code)`. Does not return, and says so by faulting if it
/// somehow does.
#[unsafe(naked)]
unsafe extern "C" fn exit_process() {
    core::arch::naked_asm!(
        "mov rdi, rcx",
        "mov rax, {exit}",
        "syscall",
        "ud2",
        exit = const SYS_EXIT,
    )
}

/// What this kernel provides, in the order they are laid out in the
/// shim page.
pub const PROVIDED: &[(&str, unsafe extern "C" fn())] = &[
    ("GetStdHandle", get_std_handle),
    ("WriteConsoleA", write_console),
    ("ExitProcess", exit_process),
];

/// Where a function's thunk sits, as an offset into the shim page.
pub fn offset_of(name: &str) -> Option<u64> {
    PROVIDED
        .iter()
        .position(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|i| i as u64 * SLOT)
}

/// How much room the whole shim needs.
pub fn size() -> u64 {
    (PROVIDED.len() as u64 * SLOT).next_multiple_of(0x1000)
}

/// Copies every thunk into a page the process can execute.
///
/// # Safety
/// `at` must be a mapped, writable, user-accessible address with
/// `size()` bytes behind it, in the address space currently loaded.
pub unsafe fn install(at: u64) {
    unsafe {
        core::ptr::write_bytes(at as *mut u8, 0xCC, size() as usize);
        for (i, (_, f)) in PROVIDED.iter().enumerate() {
            core::ptr::copy_nonoverlapping(
                *f as *const u8,
                (at + i as u64 * SLOT) as *mut u8,
                SLOT as usize,
            );
        }
    }
}
