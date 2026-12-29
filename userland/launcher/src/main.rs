//! A program that starts another program.
//!
//! The thing that separates an operating system from a program loader.
//! Everything underneath this has existed for a while - laying out a PE,
//! resolving imports, placing libraries, running ring 3 - but only the
//! kernel's own startup could ask for any of it, so the set of programs
//! that could ever run was the set compiled into the kernel.
//!
//! It launches WINHELLO.EXE, which is a program that already works on
//! its own, so a failure here is about starting it rather than about it.

#![no_std]
#![no_main]

use core::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}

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
    fn CreateProcessA(
        application: *const u8,
        command_line: *const u8,
        process_attributes: *mut c_void,
        thread_attributes: *mut c_void,
        inherit_handles: i32,
        flags: u32,
        environment: *mut c_void,
        directory: *const u8,
        startup: *mut c_void,
        info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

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

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"hello from a program that starts programs\n");

        let mut info = ProcessInformation {
            process: core::ptr::null_mut(),
            thread: core::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        // A STARTUPINFO with nothing chosen but its size: without one
        // Windows starts nothing.
        let mut startup = [104u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let ok = CreateProcessA(
            b"WINHELLO.EXE\0".as_ptr(),
            core::ptr::null(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
            0,
            core::ptr::null_mut(),
            core::ptr::null(),
            startup.as_mut_ptr() as *mut c_void,
            &mut info,
        );
        if ok == 0 {
            say(out, b"  WRONG - CreateProcess refused\n");
            ExitProcess(90)
        }
        say(out, b"  it started, waiting for it to finish\n");

        WaitForSingleObject(info.process, 0xFFFF_FFFF);
        say(out, b"  the program it started has finished\n");

        // Asking for something that is not there has to fail rather than
        // start nothing and report success.
        let mut nothing = ProcessInformation {
            process: core::ptr::null_mut(),
            thread: core::ptr::null_mut(),
            process_id: 0,
            thread_id: 0,
        };
        if CreateProcessA(
            b"NOSUCH.EXE\0".as_ptr(),
            core::ptr::null(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0, 0,
            core::ptr::null_mut(),
            core::ptr::null(),
            startup.as_mut_ptr() as *mut c_void,
            &mut nothing,
        ) != 0 {
            say(out, b"  WRONG - it claimed to start a file that does not exist\n");
            ExitProcess(91)
        }
        say(out, b"  and it refused a program that is not there\n");

        ExitProcess(7)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
