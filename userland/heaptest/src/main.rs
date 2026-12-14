//! A program that allocates far more than it ever holds.
//!
//! The test a bump allocator cannot pass. It takes 64 KiB and gives it
//! back, two hundred times - thirteen megabytes of churn against a heap
//! that only ever has one block live. With a `HeapFree` that does
//! nothing, the thirty-third iteration gets a null on a machine with
//! gigabytes free; with one that works, the same address comes back
//! every time.
//!
//! The address is the part worth checking. A heap that merely grew would
//! also survive this, and would be hiding the same bug behind a larger
//! number.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle,
        buffer: *const u8,
        to_write: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, mem: *mut c_void) -> i32;
    fn HeapReAlloc(heap: Handle, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

/// Written by hand rather than through `write_bytes`, which compiles to
/// a call to `memset` that the linker wants at build time. The shim
/// provides one at run time, which is too late for this program's own
/// link step.
unsafe fn fill(at: *mut u8, value: u8, len: usize) {
    unsafe {
        for i in 0..len {
            at.add(i).write_volatile(value);
        }
    }
}

fn number(mut v: u64, into: &mut [u8; 20]) -> usize {
    if v == 0 {
        into[0] = b'0';
        return 1;
    }
    let mut digits = [0u8; 20];
    let mut n = 0;
    while v > 0 {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in 0..n {
        into[i] = digits[n - 1 - i];
    }
    n
}

fn say_number(out: Handle, label: &[u8], v: u64) {
    let mut buf = [0u8; 20];
    let n = number(v, &mut buf);
    say(out, label);
    say(out, &buf[..n]);
    say(out, b"\n");
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let heap = core::ptr::null_mut();
        say(out, b"hello from a program that allocates and frees\n");

        const BLOCK: usize = 64 * 1024;
        const ROUNDS: u64 = 200;

        let first = HeapAlloc(heap, 0, BLOCK);
        if first.is_null() {
            say(out, b"  WRONG - the very first allocation failed\n");
            ExitProcess(50)
        }
        // Written through, so a pointer into unmapped space faults here
        // rather than being reported as a success.
        fill(first as *mut u8, 0xA5, BLOCK);
        if HeapFree(heap, 0, first) == 0 {
            say(out, b"  WRONG - the first free was refused\n");
            ExitProcess(51)
        }

        let mut same = 0u64;
        for _ in 0..ROUNDS {
            let p = HeapAlloc(heap, 0, BLOCK);
            if p.is_null() {
                say(out, b"  WRONG - ran out, so nothing was being returned\n");
                ExitProcess(52)
            }
            fill(p as *mut u8, 0x5A, BLOCK);
            if p == first {
                same += 1;
            }
            if HeapFree(heap, 0, p) == 0 {
                say(out, b"  WRONG - a free was refused\n");
                ExitProcess(53)
            }
        }
        say_number(out, b"  took and returned 64 KiB this many times: ", ROUNDS);
        say_number(out, b"  and got the same address back this often: ", same);

        // Reuse, not growth. If every round handed back a fresh block
        // the heap grew thirteen megabytes and freed nothing.
        if same != ROUNDS {
            say(out, b"  WRONG - the memory was not being reused\n");
            ExitProcess(54)
        }

        // Two live at once must not overlap, which a heap that always
        // returns the same address would get wrong.
        let a = HeapAlloc(heap, 0, 1024);
        let b = HeapAlloc(heap, 0, 1024);
        if a.is_null() || b.is_null() || a == b {
            say(out, b"  WRONG - two live blocks were the same block\n");
            ExitProcess(55)
        }
        fill(a as *mut u8, 1, 1024);
        fill(b as *mut u8, 2, 1024);
        if *(a as *const u8) != 1 {
            say(out, b"  WRONG - one block was written over the other\n");
            ExitProcess(56)
        }
        say(out, b"  two live blocks are different memory\n");

        // And growing a block keeps what was in it.
        let grown = HeapReAlloc(heap, 0, a, 4096);
        if grown.is_null() || *(grown as *const u8) != 1 {
            say(out, b"  WRONG - growing a block lost its contents\n");
            ExitProcess(57)
        }
        say(out, b"  and growing one keeps what was in it\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
