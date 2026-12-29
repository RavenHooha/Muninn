//! Two processes, one region of memory, and a number passed through it.
//!
//! Run with no arguments it is the parent: it makes a named region,
//! writes a number into it, starts a copy of itself with `child` on the
//! command line, waits, and reads the region back. Run as the child it
//! opens the region by the same name, reads the number, doubles it and
//! writes it back.
//!
//! The point is the thing neither process can fake: the child's answer
//! is only visible to the parent if they were looking at the same
//! physical frames. A copy would pass every other test.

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
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn CreateFileMappingA(
        file: Handle, security: *mut c_void, protect: u32,
        high: u32, low: u32, name: *const u8,
    ) -> Handle;
    fn OpenFileMappingA(access: u32, inherit: i32, name: *const u8) -> Handle;
    fn MapViewOfFile(
        mapping: Handle, access: u32, high: u32, low: u32, bytes: usize,
    ) -> *mut c_void;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateProcessA(
        application: *const u8, command_line: *const u8,
        process_attributes: *mut c_void, thread_attributes: *mut c_void,
        inherit: i32, flags: u32, environment: *mut c_void,
        directory: *const u8, startup: *mut c_void,
        info: *mut ProcessInformation,
    ) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn GetLastError() -> u32;
    fn ExitProcess(code: u32) -> !;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;
const NAME: &[u8] = b"MuninnSharedTest\0";

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn number(handle: Handle, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 { break }
    }
    let mut out = [0u8; 20];
    for i in 0..n { out[i] = digits[n - 1 - i]; }
    say(handle, &out[..n]);
}

/// Is `child` anywhere on the command line.
unsafe fn is_child() -> bool {
    unsafe {
        let line = GetCommandLineA();
        let mut i = 0usize;
        while *line.add(i) != 0 {
            if *line.add(i) == b'c'
                && *line.add(i + 1) == b'h'
                && *line.add(i + 2) == b'i'
                && *line.add(i + 3) == b'l'
                && *line.add(i + 4) == b'd'
            {
                return true;
            }
            i += 1;
        }
        false
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };

    if unsafe { is_child() } {
        let mapping = unsafe { OpenFileMappingA(FILE_MAP_ALL_ACCESS, 0, NAME.as_ptr()) };
        if mapping.is_null() {
            say(out, b"  child: no region, error ");
            number(out, unsafe { GetLastError() } as u64);
            say(out, b"\n");
            unsafe { ExitProcess(1) }
        }
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0) } as *mut u64;
        if view.is_null() {
            say(out, b"  child: no view\n");
            unsafe { ExitProcess(2) }
        }
        let got = unsafe { view.read_volatile() };
        say(out, b"  child: read ");
        number(out, got);
        unsafe { view.write_volatile(got * 2) };
        say(out, b", wrote ");
        number(out, got * 2);
        say(out, b"\n");
        unsafe { CloseHandle(mapping) };
        unsafe { ExitProcess(0) }
    }

    say(out, b"  parent: making a region\n");
    let mapping = unsafe {
        CreateFileMappingA((-1isize) as Handle, core::ptr::null_mut(),
                           PAGE_READWRITE, 0, 4096, NAME.as_ptr())
    };
    if mapping.is_null() {
        say(out, b"  parent: could not make one, error ");
        number(out, unsafe { GetLastError() } as u64);
        say(out, b"\n");
        unsafe { ExitProcess(3) }
    }
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0) } as *mut u64;
    if view.is_null() {
        say(out, b"  parent: could not map it\n");
        unsafe { ExitProcess(4) }
    }

    const SENT: u64 = 21;
    unsafe { view.write_volatile(SENT) };
    say(out, b"  parent: wrote ");
    number(out, SENT);
    say(out, b", starting the child\n");

    let mut info = ProcessInformation {
        process: core::ptr::null_mut(), thread: core::ptr::null_mut(),
        process_id: 0, thread_id: 0,
    };
    // A STARTUPINFO with nothing chosen but its size: without one
    // Windows starts nothing.
    let mut startup = [104u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let started = unsafe {
        CreateProcessA(b"SHARED.EXE\0".as_ptr(), b"SHARED.EXE child\0".as_ptr(),
                       core::ptr::null_mut(), core::ptr::null_mut(), 0, 0,
                       core::ptr::null_mut(), core::ptr::null(),
                       startup.as_mut_ptr() as *mut c_void, &mut info)
    };
    if started == 0 {
        say(out, b"  parent: the child would not start\n");
        unsafe { ExitProcess(5) }
    }
    unsafe { WaitForSingleObject(info.process, 0xFFFF_FFFF) };

    let back = unsafe { view.read_volatile() };
    say(out, b"  parent: now reads ");
    number(out, back);
    say(out, b"\n");
    unsafe { CloseHandle(mapping) };

    // 7 if the child's write came back, which only happens if both were
    // looking at the same frames.
    unsafe { ExitProcess(if back == SENT * 2 { 7 } else { 6 }) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
