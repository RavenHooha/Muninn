//! Faults on purpose, from a known depth.
//!
//! Four nested calls and then a write to a null pointer. The kernel
//! should report four frames rather than one: the program's own unwind
//! tables say what each prologue did, and undoing them in reverse is the
//! only way to walk a stack on this architecture - there is no frame
//! pointer convention to follow.
//!
//! Nested deliberately, and each function made large enough that the
//! compiler cannot fold them into one. A single frame proves nothing:
//! the faulting address is already known without walking anything.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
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

/// Something for each frame to hold, so each one has a prologue that
/// saves registers and makes room - a function that does nothing has
/// nothing for the table to describe.
static mut SINK: u64 = 0;

#[inline(never)]
fn deepest(out: Handle, a: u64, b: u64, c: u64, d: u64) -> u64 {
    say(out, b"  about to fault, four frames down\n");
    unsafe {
        // A write through a null pointer. Chosen over an invalid opcode
        // because a page fault leaves the stack intact, which is the
        // thing being walked - `ud2` is also a fault and also fine, and
        // this one is what a real program's bug looks like.
        let nowhere = 0usize as *mut u64;
        nowhere.write_volatile(a ^ b ^ c ^ d);
        SINK = nowhere.read_volatile();
        SINK
    }
}

#[inline(never)]
fn third(out: Handle, a: u64, b: u64, c: u64) -> u64 {
    let d = a.wrapping_mul(3).wrapping_add(c);
    unsafe { SINK = SINK.wrapping_add(d) };
    deepest(out, a, b, c, d).wrapping_add(d)
}

#[inline(never)]
fn second(out: Handle, a: u64, b: u64) -> u64 {
    let c = a.wrapping_add(b).rotate_left(7);
    unsafe { SINK = SINK.wrapping_add(c) };
    third(out, a, b, c).wrapping_add(c)
}

#[inline(never)]
fn first(out: Handle, a: u64) -> u64 {
    let b = a.rotate_left(13).wrapping_add(0x9E37_79B9);
    unsafe { SINK = SINK.wrapping_add(b) };
    second(out, a, b).wrapping_add(b)
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    say(out, b"  faulting on purpose\n");
    let answer = first(out, 0x0123_4567_89AB_CDEF);
    // Not reached. If it is, the fault did not happen and the exit code
    // says so rather than the program claiming success.
    unsafe {
        SINK = SINK.wrapping_add(answer);
        ExitProcess(9)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
