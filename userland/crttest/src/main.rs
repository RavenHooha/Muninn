//! Checks the C runtime against what it is supposed to produce.
//!
//! Every case here is one the standard specifies and at least one of
//! which a formatter written from memory gets wrong. They are compared
//! against expected strings rather than printed for somebody to read,
//! because a formatter that is subtly wrong produces output that looks
//! fine until something depends on the column it lands in.

#![no_std]
#![no_main]

use core::ffi::c_void;

// What VLC's libraries ask of the runtime, in a file of its own.
mod vlc;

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
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "msvcrt", kind = "raw-dylib")]
unsafe extern "C" {
    fn sprintf(into: *mut u8, fmt: *const u8, ...) -> i32;
    fn _vscprintf(fmt: *const u8, args: *const u64) -> i32;
    fn _vsnprintf(into: *mut u8, size: usize, fmt: *const u8, args: *const u64) -> i32;
    fn strcmp(a: *const u8, b: *const u8) -> i32;
    fn strlen(s: *const u8) -> usize;
    fn atoi(s: *const u8) -> i32;
    fn strtol(s: *const u8, end: *mut *mut u8, base: i32) -> i64;
    fn qsort(
        base: *mut c_void,
        count: usize,
        size: usize,
        compare: unsafe extern "C" fn(*const c_void, *const c_void) -> i32,
    );
    fn toupper(c: i32) -> i32;
    fn isdigit(c: i32) -> i32;
    fn _set_invalid_parameter_handler(handler: usize) -> usize;
    fn _get_invalid_parameter_handler() -> usize;
    fn _invalid_parameter_noinfo();
}

/// How many times the invalid parameter handler below has run.
static mut HANDLED: u32 = 0;

unsafe extern "C" fn count_invalid_parameter(_e: *const u16, _f: *const u16, _file: *const u16, _line: u32, _r: usize) {
    unsafe { HANDLED += 1 };
}

/// The linker wants this the moment a float appears, and this program
/// checks %f. Its value is never read.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;

fn say(handle: Handle, text: &[u8]) {
    let mut written: u32 = 0;
    unsafe {
        WriteConsoleA(handle, text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

static mut FAILURES: u32 = 0;

unsafe fn check(out: Handle, label: &[u8], got: *const u8, want: &[u8]) {
    unsafe {
        // Announced before comparing, so a crash inside the comparison
        // or inside the next case says which case it was. Inferring that
        // from the last line printed is how an afternoon goes.
        say(out, b"    case ");
        say(out, label);
        say(out, b"\n");
        if strcmp(got, want.as_ptr()) == 0 {
            return;
        }
        FAILURES += 1;
        say(out, b"  WRONG ");
        say(out, label);
        say(out, b": got \"");
        say(out, core::slice::from_raw_parts(got, strlen(got)));
        say(out, b"\" wanted \"");
        say(out, &want[..want.len() - 1]);
        say(out, b"\"\n");
    }
}

unsafe extern "C" fn by_value(a: *const c_void, b: *const c_void) -> i32 {
    unsafe { *(a as *const i32) - *(b as *const i32) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        say(out, b"hello from a program using a C runtime\n");

        let mut b = [0u8; 128];
        let p = b.as_mut_ptr();

        sprintf(p, b"%d\0".as_ptr(), 42);
        check(out, b"%d", p, b"42\0");

        // Width and alignment, which is where a formatter that pads in
        // the wrong order shows itself.
        sprintf(p, b"[%5d]\0".as_ptr(), 42);
        check(out, b"%5d", p, b"[   42]\0");
        sprintf(p, b"[%-5d]\0".as_ptr(), 42);
        check(out, b"%-5d", p, b"[42   ]\0");
        sprintf(p, b"[%05d]\0".as_ptr(), 42);
        check(out, b"%05d", p, b"[00042]\0");

        // A negative with zero padding: the sign goes before the zeros,
        // not after them.
        sprintf(p, b"[%06d]\0".as_ptr(), -42);
        check(out, b"%06d negative", p, b"[-00042]\0");

        sprintf(p, b"[%+d]\0".as_ptr(), 42);
        check(out, b"%+d", p, b"[+42]\0");

        // Unsigned, where the same bits mean something different.
        sprintf(p, b"%u\0".as_ptr(), -1i32);
        check(out, b"%u of -1", p, b"4294967295\0");

        sprintf(p, b"%x\0".as_ptr(), 255);
        check(out, b"%x", p, b"ff\0");
        sprintf(p, b"%X\0".as_ptr(), 255);
        check(out, b"%X", p, b"FF\0");
        sprintf(p, b"%#x\0".as_ptr(), 255);
        check(out, b"%#x", p, b"0xff\0");
        sprintf(p, b"%o\0".as_ptr(), 8);
        check(out, b"%o", p, b"10\0");

        // Precision on an integer is a minimum number of digits, and it
        // turns zero padding off.
        sprintf(p, b"[%.5d]\0".as_ptr(), 42);
        check(out, b"%.5d", p, b"[00042]\0");
        sprintf(p, b"[%8.5d]\0".as_ptr(), 42);
        check(out, b"%8.5d", p, b"[   00042]\0");

        sprintf(p, b"%s\0".as_ptr(), b"hello\0".as_ptr());
        check(out, b"%s", p, b"hello\0");
        sprintf(p, b"[%10s]\0".as_ptr(), b"hello\0".as_ptr());
        check(out, b"%10s", p, b"[     hello]\0");
        sprintf(p, b"[%-10s]\0".as_ptr(), b"hello\0".as_ptr());
        check(out, b"%-10s", p, b"[hello     ]\0");
        // Precision on a string is a maximum.
        sprintf(p, b"[%.2s]\0".as_ptr(), b"hello\0".as_ptr());
        check(out, b"%.2s", p, b"[he]\0");

        sprintf(p, b"%c%c\0".as_ptr(), 65, 66);
        check(out, b"%c", p, b"AB\0");
        sprintf(p, b"100%%\0".as_ptr());
        check(out, b"%%", p, b"100%\0");

        // 64-bit, in both spellings, because Microsoft's is the one
        // busybox uses.
        sprintf(p, b"%lld\0".as_ptr(), 4294967296i64);
        check(out, b"%lld", p, b"4294967296\0");
        sprintf(p, b"%I64d\0".as_ptr(), 4294967296i64);
        check(out, b"%I64d", p, b"4294967296\0");

        // Width from an argument, including the negative form that means
        // left-aligned.
        sprintf(p, b"[%*d]\0".as_ptr(), 6, 42);
        check(out, b"%*d", p, b"[    42]\0");
        sprintf(p, b"[%*d]\0".as_ptr(), -6, 42);
        check(out, b"negative %*d", p, b"[42    ]\0");

        // Several conversions in one string, which is the case that
        // catches an argument walker that steps the wrong distance.
        sprintf(p, b"%s=%d (%x)\0".as_ptr(), b"n\0".as_ptr(), 10, 10);
        check(out, b"mixed", p, b"n=10 (a)\0");

        sprintf(p, b"%.3f\0".as_ptr(), 1.5f64);
        check(out, b"%.3f", p, b"1.500\0");

        // The rest of the library.
        if atoi(b"  -123abc\0".as_ptr()) != -123 {
            FAILURES += 1;
            say(out, b"  WRONG atoi\n");
        }
        if strtol(b"0x1f\0".as_ptr(), core::ptr::null_mut(), 0) != 31 {
            FAILURES += 1;
            say(out, b"  WRONG strtol base 0 hex\n");
        }
        if strtol(b"070\0".as_ptr(), core::ptr::null_mut(), 0) != 56 {
            FAILURES += 1;
            say(out, b"  WRONG strtol base 0 octal\n");
        }
        if toupper(b'q' as i32) != b'Q' as i32 || isdigit(b'7' as i32) == 0 {
            FAILURES += 1;
            say(out, b"  WRONG character tests\n");
        }

        let mut values: [i32; 6] = [5, 3, 9, 1, 4, 1];
        qsort(values.as_mut_ptr() as *mut c_void, 6, 4, by_value);
        if values != [1, 1, 3, 4, 5, 9] {
            FAILURES += 1;
            say(out, b"  WRONG qsort\n");
        }

        // The two every error message in busybox is built with. Checked
        // because `busybox ash` was printing its own name and nothing
        // else, and the message was being assembled from these two
        // numbers - so whichever of them was wrong decided where the
        // newline landed.
        //
        // The contracts differ and both matter: `_vscprintf` says how
        // long the result would be and never fails, while `_vsnprintf`
        // returns -1 when the result did not fit, which is Microsoft's
        // and not the C standard's.
        {
            // One argument, in a home area of this function's own.
            let word = b"ash\0".as_ptr() as u64;
            let args = [word, 0u64, 0u64, 0u64];
            let n = _vscprintf(b"%s: not found\0".as_ptr(), args.as_ptr());
            if n != 14 {
                FAILURES += 1;
                say(out, b"  WRONG _vscprintf length\n");
            }

            let mut room = [0u8; 32];
            let fits = _vsnprintf(room.as_mut_ptr(), 32, b"%s: not found\0".as_ptr(),
                                  args.as_ptr());
            if fits != 14 || &room[..14] != b"ash: not found" {
                FAILURES += 1;
                say(out, b"  WRONG _vsnprintf when it fits\n");
            }

            // Exactly enough for the text and its terminator.
            let mut exact = [0u8; 15];
            let snug = _vsnprintf(exact.as_mut_ptr(), 15, b"%s: not found\0".as_ptr(),
                                  args.as_ptr());
            if snug != 14 {
                FAILURES += 1;
                say(out, b"  WRONG _vsnprintf at exactly the right size\n");
            }

            // One byte short, where Microsoft's answer is -1.
            let mut tight = [0u8; 8];
            let cut = _vsnprintf(tight.as_mut_ptr(), 8, b"%s: not found\0".as_ptr(),
                                 args.as_ptr());
            if cut != -1 {
                FAILURES += 1;
                say(out, b"  WRONG _vsnprintf when it does not fit\n");
            }
        }

        // The invalid parameter handler: none installed at first, the one
        // installed is the one called - and returning from it returns
        // from `_invalid_parameter_noinfo` - and installing another hands
        // back the one it replaced. (With none installed the default ends
        // the process, which this program cannot watch from inside.)
        {
            let ours = count_invalid_parameter as *const () as usize;
            let before = _set_invalid_parameter_handler(ours);
            _invalid_parameter_noinfo();
            let got = _get_invalid_parameter_handler();
            let back = _set_invalid_parameter_handler(before);
            if before != 0 || HANDLED != 1 || got != ours || back != ours {
                FAILURES += 1;
                say(out, b"  WRONG invalid parameter handler: installed, called once, handed back\n");
            }
        }

        vlc::check(out);

        if FAILURES == 0 {
            say(out, b"  every format and function matched what was expected\n");
            ExitProcess(7)
        }
        say(out, b"  the C runtime does not agree with the standard\n");
        ExitProcess(40)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}
