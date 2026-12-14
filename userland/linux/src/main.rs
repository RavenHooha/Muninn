//! A Linux program, for proving Muninn speaks Linux.
//!
//! No libc, on purpose. A static musl binary is the real target and it
//! needs more than this - an auxiliary vector it believes, `arch_prctl`
//! for its thread pointer, `set_tid_address`, and a handful of calls
//! made during startup before `main` is reached. All of that is easier
//! to get right once the two things underneath it are known to work:
//! that the loader reads ELF correctly, and that `syscall` with Linux
//! numbering reaches the right handler.
//!
//! So this asks for exactly what it needs and nothing more. Every call
//! here is a real Linux call number against the real Linux convention:
//! the number in `rax`, arguments in `rdi`, `rsi`, `rdx`, and the result
//! back in `rax` as either a count or a negative errno.

#![no_std]
#![no_main]

use core::arch::asm;

const WRITE: u64 = 1;
const WRITEV: u64 = 20;
const GETPID: u64 = 39;
const EXIT_GROUP: u64 = 231;

#[inline(always)]
unsafe fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let out: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            // `syscall` destroys both of these, which is the whole
            // reason Linux passes its fourth argument in r10.
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

fn write(s: &str) -> i64 {
    unsafe { syscall3(WRITE, 1, s.as_ptr() as u64, s.len() as u64) }
}

#[repr(C)]
struct IoVec {
    base: *const u8,
    len: usize,
}

/// What a C runtime actually reaches for, so it is worth proving
/// separately: one call that emits several pieces without joining them.
fn write_pieces(pieces: &[&str]) -> i64 {
    let mut vec: [IoVec; 4] = [
        IoVec { base: core::ptr::null(), len: 0 },
        IoVec { base: core::ptr::null(), len: 0 },
        IoVec { base: core::ptr::null(), len: 0 },
        IoVec { base: core::ptr::null(), len: 0 },
    ];
    let n = pieces.len().min(4);
    for i in 0..n {
        vec[i] = IoVec { base: pieces[i].as_ptr(), len: pieces[i].len() };
    }
    unsafe { syscall3(WRITEV, 1, vec.as_ptr() as u64, n as u64) }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    write("hello from a linux binary\n");
    write_pieces(&["it wrote ", "three pieces ", "in one call\n"]);

    // Something with a result worth checking, rather than only output.
    let pid = unsafe { syscall3(GETPID, 0, 0, 0) };
    if pid > 0 {
        write("getpid answered\n");
    }

    // 42 rather than 0, so the kernel's report distinguishes "the
    // program set this" from "nothing happened".
    unsafe {
        syscall3(EXIT_GROUP, 42, 0, 0);
        core::hint::unreachable_unchecked()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe {
        syscall3(EXIT_GROUP, 101, 0, 0);
        core::hint::unreachable_unchecked()
    }
}
