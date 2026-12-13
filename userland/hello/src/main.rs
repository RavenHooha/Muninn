//! A program. Not part of the kernel: compiled on its own, linked for
//! the address the loader puts it at, and read off a disk at boot.
//!
//! It knows five numbers and one instruction. That is the whole of
//! what a program is allowed to know about the machine it runs on.

#![no_std]
#![no_main]

const SYS_EXIT: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_ALLOC: u64 = 3;
const SYS_UPTIME: u64 = 4;
const SYS_OPEN: u64 = 5;
const SYS_READ: u64 = 6;
const SYS_CLOSE: u64 = 7;

/// rax carries the number in and the answer out. rcx and r11 belong to
/// the instruction - it puts the return address and the flags there -
/// so they are declared clobbered and never used for arguments.
#[inline(always)]
unsafe fn call3(n: u64, a: u64, b: u64, c: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

#[inline(always)]
unsafe fn call(n: u64, a: u64, b: u64) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a,
            in("rsi") b,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

/// Proves the writable half of the image is actually writable, and
/// that it arrived with the value it was built with rather than zeroed.
static mut COUNT: u64 = 1;

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let hello = b"  hello from a file on the disk\n";
    unsafe {
        call(SYS_WRITE, hello.as_ptr() as u64, hello.len() as u64);

        COUNT += 1;
        let line = if COUNT == 2 {
            &b"  its data arrived intact and is writable\n"[..]
        } else {
            &b"  its data did not survive the trip\n"[..]
        };
        call(SYS_WRITE, line.as_ptr() as u64, line.len() as u64);

        // Memory the program did not start with. Written to and read
        // back, because an address the kernel returns and a page the
        // program can actually use are two different claims.
        let p = call(SYS_ALLOC, 64, 0) as *mut u64;
        let heap_ok = if p.is_null() {
            false
        } else {
            p.write_volatile(0x0123_4567_89AB_CDEF);
            p.add(7).write_volatile(1);
            p.read_volatile() == 0x0123_4567_89AB_CDEF && p.add(7).read_volatile() == 1
        };
        let line = if heap_ok {
            &b"  it asked for memory and got some it can write\n"[..]
        } else {
            &b"  it asked for memory and did not get any\n"[..]
        };
        call(SYS_WRITE, line.as_ptr() as u64, line.len() as u64);

        // A file, by name, from a program that was handed nothing but
        // a stack. It does not know which disk this is on, what a
        // cluster is, or that the filesystem is FAT32 - which is the
        // whole point of there being a layer.
        let want = b"HELLO.TXT";
        let handle = call(SYS_OPEN, want.as_ptr() as u64, want.len() as u64);
        let file_ok = if handle == 0 {
            let m = &b"  it could not open HELLO.TXT\n"[..];
            call(SYS_WRITE, m.as_ptr() as u64, m.len() as u64);
            false
        } else {
            let buf = call(SYS_ALLOC, 512, 0);
            let n = call3(SYS_READ, handle, buf, 512);
            call(SYS_CLOSE, handle, 0);
            if n == u64::MAX || n == 0 {
                let m = &b"  it opened HELLO.TXT and read nothing\n"[..];
                call(SYS_WRITE, m.as_ptr() as u64, m.len() as u64);
                false
            } else {
                let m = &b"  it opened HELLO.TXT and read it:\n"[..];
                call(SYS_WRITE, m.as_ptr() as u64, m.len() as u64);
                call(SYS_WRITE, buf, n);
                true
            }
        };

        // An answer coming back the other way.
        let up = call(SYS_UPTIME, 0, 0);

        // One code per thing that can go wrong. Exiting 1 for any of
        // them means the kernel reports "did not finish properly" and
        // the reader has to guess which half failed - which is exactly
        // what happened the first time this ran on real hardware, where
        // the file it wanted was not on the disk.
        let status = if !heap_ok {
            2
        } else if !file_ok {
            3
        } else if up == 0 {
            4
        } else {
            7
        };
        call(SYS_EXIT, status, 0);
    }
    // exit does not return. If it ever does, stop rather than wander.
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { call(SYS_EXIT, 101, 0) };
    loop {
        core::hint::spin_loop();
    }
}
