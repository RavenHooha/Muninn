//! A Windows program with more than one thread.
//!
//! What this is actually testing is that two threads of one process can
//! both be in ring 3, which is a harder thing than it sounds: they share
//! an address space and a set of page tables, and everything else - the
//! kernel stack they land on, the place the kernel records to return to,
//! the thread block - has to be per thread or they overwrite each
//! other's. Both of those have been exactly this project's bugs before.
//!
//! The shared counter is the evidence. If the second thread never ran,
//! it stays zero; if both ran, it holds what only the second thread
//! writes. Printing alone would not distinguish "the thread ran" from
//! "the main thread fell through and printed anyway".

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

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
    fn CreateThread(
        security: *mut c_void,
        stack_size: u64,
        routine: *mut c_void,
        parameter: *mut c_void,
        flags: u32,
        thread_id: *mut u32,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

/// Written only by the second thread.
static WITNESS: AtomicU64 = AtomicU64::new(0);
/// What it writes, chosen so a slot that is merely non-zero cannot pass.
const MARK: u64 = 0x7472_6561_64; // "tread"

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(
            handle,
            text.as_ptr(),
            text.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
    }
}

/// The thread procedure. A Win64 function taking its argument in rcx,
/// which is the thing the shim's trampoline exists to arrange.
extern "win64" fn worker(parameter: u64) -> u32 {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    say(out, b"  the second thread is running\n");
    // The parameter proves the argument survived the trip through the
    // kernel and back into ring 3 on another stack.
    if parameter == 0x1234_5678 {
        say(out, b"  and it was given the right parameter\n");
        WITNESS.store(MARK, Ordering::Release);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"hello from a program with two threads\n");

        let mut id: u32 = 0;
        let handle = CreateThread(
            core::ptr::null_mut(),
            0,
            worker as *mut c_void,
            0x1234_5678 as *mut c_void,
            0,
            &mut id,
        );
        if handle.is_null() {
            say(out, b"  WRONG - CreateThread refused\n");
            ExitProcess(80)
        }
        say(out, b"  created it, waiting\n");

        WaitForSingleObject(handle, 0xFFFF_FFFF);

        if WITNESS.load(Ordering::Acquire) != MARK {
            say(out, b"  WRONG - it never ran, or wrote nothing\n");
            ExitProcess(81)
        }
        say(out, b"  it finished and left its mark behind\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
