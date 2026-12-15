//! A program that asks for its C runtime the way a modern one does.
//!
//! Every Windows binary built in the last decade imports its C runtime
//! from `ucrtbase.dll`, usually through the `api-ms-win-crt-*`
//! forwarder libraries Microsoft split it into - there are dozens, each
//! forwarding a slice of the same set of functions to the same place.
//! A program that imports from `msvcrt.dll` by name, as everything else
//! here does, is the old way and is not what a downloaded binary looks
//! like.
//!
//! So this imports under those names, through `raw-dylib` so the linker
//! writes the import entries without needing Microsoft's import
//! libraries. If it runs, the loader's name mapping works - and every
//! modern binary's C runtime imports can resolve against the one C
//! runtime this system has.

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

// Three different forwarder libraries, which is the point: a real
// program's imports are spread across several of them and every one has
// to land in the same place.
#[link(name = "api-ms-win-crt-heap-l1-1-0.dll", kind = "raw-dylib")]
unsafe extern "C" {
    fn malloc(bytes: usize) -> *mut u8;
    fn free(mem: *mut u8);
}

#[link(name = "api-ms-win-crt-string-l1-1-0.dll", kind = "raw-dylib")]
unsafe extern "C" {
    fn strlen(s: *const u8) -> usize;
    fn strcmp(a: *const u8, b: *const u8) -> i32;
}

#[link(name = "api-ms-win-crt-convert-l1-1-0.dll", kind = "raw-dylib")]
unsafe extern "C" {
    fn atoi(s: *const u8) -> i32;
}

// And `ucrtbase` itself under its own name, which is what a program
// built without the forwarders imports.
#[link(name = "ucrtbase.dll", kind = "raw-dylib")]
unsafe extern "C" {
    fn qsort(
        base: *mut c_void, count: usize, size: usize,
        compare: extern "C" fn(*const c_void, *const c_void) -> i32,
    );
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, n: usize) -> *mut u8 {
    unsafe {
        let mut i = 0;
        while i < n {
            dst.add(i).write_volatile(value as u8);
            i += 1;
        }
    }
    dst
}

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

extern "C" fn by_value(a: *const c_void, b: *const c_void) -> i32 {
    unsafe { (*(a as *const i32)) - (*(b as *const i32)) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    say(out, b"  imports asked for under the modern names\n");

    unsafe {
        let n = strlen(b"twenty-one characters\0".as_ptr());
        if n != 21 {
            say(out, b"  WRONG strlen through the string forwarder\n");
            ExitProcess(50)
        }

        if strcmp(b"same\0".as_ptr(), b"same\0".as_ptr()) != 0 {
            say(out, b"  WRONG strcmp through the string forwarder\n");
            ExitProcess(51)
        }

        if atoi(b"4321\0".as_ptr()) != 4321 {
            say(out, b"  WRONG atoi through the convert forwarder\n");
            ExitProcess(52)
        }

        let block = malloc(4096);
        if block.is_null() {
            say(out, b"  WRONG malloc through the heap forwarder\n");
            ExitProcess(53)
        }
        block.write_volatile(0x7E);
        if block.read_volatile() != 0x7E {
            say(out, b"  WRONG the block does not hold anything\n");
            ExitProcess(54)
        }
        free(block);

        let mut values: [i32; 5] = [9, 2, 7, 1, 5];
        qsort(values.as_mut_ptr() as *mut c_void, 5, 4, by_value);
        if values != [1, 2, 5, 7, 9] {
            say(out, b"  WRONG qsort through ucrtbase itself\n");
            ExitProcess(55)
        }
    }

    say(out, b"  every modern name resolved to the runtime this system has\n");
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
