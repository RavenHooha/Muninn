//! `bcryptprimitives.dll`: one function, `ProcessPrng`.
//!
//! Chromium (through BoringSSL), Go's runtime and Rust's standard
//! library all take their random bytes from it, in preference to
//! `BCryptGenRandom`, because it cannot fail: Microsoft documents that
//! it always returns TRUE. So its callers do not look at the answer, and
//! keys are made of whatever is in the buffer afterwards.
//!
//! The bytes are the same ones `BCryptGenRandom` gives: the processor's
//! own generator (common/hwrandom.rs), which can fail - a processor
//! without one, or one that keeps refusing. Returning FALSE then would
//! be read by nobody, and returning TRUE over a buffer of zeros would
//! hand out a key anyone can guess. What is left is not to return: the
//! process is ended, with a line on the log saying why.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

/// The generator, shared with every other library that hands out
/// random bytes - see that file.
#[path = "../../common/hwrandom.rs"]
mod hwrandom;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
    fn muninn_log(text: *const u8, len: u64);
}

const STATUS_UNSUCCESSFUL: u32 = 0xC000_0001;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// `ProcessPrng(pbData, cbData)`. The length is a SIZE_T, not the ULONG
/// `BCryptGenRandom` takes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ProcessPrng(data: *mut u8, length: usize) -> i32 {
    if unsafe { hwrandom::fill(data, length) } {
        return 1;
    }
    give_up()
}

#[cold]
fn give_up() -> ! {
    let why = b"bcryptprimitives: ProcessPrng has no hardware random generator to draw on, and may not \
                fail; the process is ended rather than given bytes that are not random";
    unsafe {
        muninn_log(why.as_ptr(), why.len() as u64);
        TerminateProcess(GetCurrentProcess(), STATUS_UNSUCCESSFUL);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // An illegal instruction, which the kernel reports with the name of
    // this library and the address, and which ends the program. Spinning
    // here left it running with nothing said.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
