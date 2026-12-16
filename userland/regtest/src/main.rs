//! The registry, from a Windows program's side.
//!
//! Through `RegOpenKeyEx`, `RegCreateKeyEx`, `RegQueryValueEx`,
//! `RegSetValueEx`, `RegEnumValue` and `RegDeleteKey` - which is how a
//! program does it, and the only way to know that layer is real rather
//! than merely present.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

use core::ffi::c_void;

type Handle = *mut c_void;

const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
const HKEY_CURRENT_USER: usize = 0x8000_0001;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(
        handle: Handle, buffer: *const u8, to_write: u32,
        written: *mut u32, reserved: *mut c_void,
    ) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegOpenKeyExA(key: usize, subkey: *const u8, options: u32, access: u32,
                     out: *mut usize) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn RegCreateKeyExA(key: usize, subkey: *const u8, reserved: u32, class: *mut u8,
                       options: u32, access: u32, security: *mut c_void,
                       out: *mut usize, disposition: *mut u32) -> i32;
    fn RegCloseKey(key: usize) -> i32;
    fn RegQueryValueExA(key: usize, name: *const u8, reserved: *mut u32,
                        kind: *mut u32, data: *mut u8, length: *mut u32) -> i32;
    fn RegSetValueExA(key: usize, name: *const u8, reserved: u32, kind: u32,
                      data: *const u8, length: u32) -> i32;
    fn RegDeleteValueA(key: usize, name: *const u8) -> i32;
    fn RegDeleteKeyA(key: usize, subkey: *const u8) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn RegEnumValueA(key: usize, index: u32, name: *mut u8, name_length: *mut u32,
                     reserved: *mut u32, kind: *mut u32, data: *mut u8,
                     length: *mut u32) -> i32;
    fn RegFlushKey(key: usize) -> i32;
}

static mut OUT: Handle = core::ptr::null_mut();
static mut BUFFER: [u8; 256] = [0; 256];
static mut NAME: [u8; 128] = [0; 128];

fn say(text: &str) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(OUT, text.as_ptr(), text.len() as u32, &raw mut written,
                      core::ptr::null_mut());
    }
}

fn raw(bytes: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(OUT, bytes.as_ptr(), bytes.len() as u32, &raw mut written,
                      core::ptr::null_mut());
    }
}

fn number(mut n: u32) {
    let mut digits = [0u8; 12];
    let mut at = digits.len();
    if n == 0 {
        at -= 1;
        digits[at] = b'0';
    }
    while n > 0 {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    raw(&digits[at..]);
}

/// Reads what the machine calls itself, which the kernel seeded.
fn reads_what_was_there() -> i32 {
    let mut key = 0usize;
    let opened = unsafe {
        RegOpenKeyExA(HKEY_LOCAL_MACHINE,
                      b"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0".as_ptr(),
                      0, 0, &raw mut key)
    };
    if opened != 0 {
        say("    WRONG - could not open the version key\n");
        return 0;
    }
    let mut kind = 0u32;
    let mut length = 256u32;
    let read = unsafe {
        RegQueryValueExA(key, b"ProductName\0".as_ptr(), core::ptr::null_mut(),
                         &raw mut kind, (&raw mut BUFFER).cast(), &raw mut length)
    };
    unsafe { RegCloseKey(key) };
    if read != 0 {
        say("    WRONG - could not read ProductName\n");
        return 0;
    }
    if kind != REG_SZ {
        say("    WRONG - it came back as the wrong kind\n");
        return 0;
    }
    say("    ProductName is \"");
    // Without the terminator, which is counted in the length.
    let shown = if length > 0 { length as usize - 1 } else { 0 };
    unsafe { raw(core::slice::from_raw_parts((&raw const BUFFER).cast::<u8>(), shown)) };
    say("\"\n");
    1
}

/// Makes a key, puts two values in it, and reads them back.
fn writes_and_reads_back() -> i32 {
    let mut key = 0usize;
    let mut disposition = 0u32;
    let made = unsafe {
        RegCreateKeyExA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr(),
                        0, core::ptr::null_mut(), 0, 0, core::ptr::null_mut(),
                        &raw mut key, &raw mut disposition)
    };
    if made != 0 {
        say("    WRONG - could not create the key\n");
        return 0;
    }

    let text = b"a value with a space\0";
    if unsafe {
        RegSetValueExA(key, b"Text\0".as_ptr(), 0, REG_SZ, text.as_ptr(),
                       text.len() as u32)
    } != 0 {
        say("    WRONG - could not write the string\n");
        return 0;
    }
    let count: u32 = 1234;
    if unsafe {
        RegSetValueExA(key, b"Count\0".as_ptr(), 0, REG_DWORD,
                       (&raw const count).cast(), 4)
    } != 0 {
        say("    WRONG - could not write the number\n");
        return 0;
    }

    let mut kind = 0u32;
    let mut length = 4u32;
    let mut back = 0u32;
    let read = unsafe {
        RegQueryValueExA(key, b"Count\0".as_ptr(), core::ptr::null_mut(),
                         &raw mut kind, (&raw mut back).cast(), &raw mut length)
    };
    unsafe { RegCloseKey(key) };
    if read != 0 || kind != REG_DWORD || back != 1234 {
        say("    WRONG - the number did not come back\n");
        return 0;
    }
    say("    wrote a string and a number, and the number came back as 1234\n");
    1
}

/// Asks how much room a value needs before reading it, which is how
/// every program that reads a string from here begins.
fn asks_before_reading() -> i32 {
    let mut key = 0usize;
    if unsafe {
        RegOpenKeyExA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr(),
                      0, 0, &raw mut key)
    } != 0 {
        say("    WRONG - could not reopen the key\n");
        return 0;
    }
    let mut length = 0u32;
    let asked = unsafe {
        RegQueryValueExA(key, b"Text\0".as_ptr(), core::ptr::null_mut(),
                         core::ptr::null_mut(), core::ptr::null_mut(), &raw mut length)
    };
    if asked != 0 || length != 21 {
        say("    WRONG - it did not say how much room it needed\n");
        unsafe { RegCloseKey(key) };
        return 0;
    }
    let mut kind = 0u32;
    let read = unsafe {
        RegQueryValueExA(key, b"Text\0".as_ptr(), core::ptr::null_mut(),
                         &raw mut kind, (&raw mut BUFFER).cast(), &raw mut length)
    };
    unsafe { RegCloseKey(key) };
    if read != 0 {
        say("    WRONG - the second read failed\n");
        return 0;
    }
    say("    it asked for ");
    number(21);
    say(" bytes and got \"");
    unsafe { raw(core::slice::from_raw_parts((&raw const BUFFER).cast::<u8>(), 20)) };
    say("\"\n");
    1
}

/// Walks what is in the key.
fn enumerates() -> i32 {
    let mut key = 0usize;
    if unsafe {
        RegOpenKeyExA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr(),
                      0, 0, &raw mut key)
    } != 0 {
        return 0;
    }
    let mut seen = 0;
    let mut index = 0u32;
    loop {
        let mut name_length = 128u32;
        let mut kind = 0u32;
        let mut length = 256u32;
        let got = unsafe {
            RegEnumValueA(key, index, (&raw mut NAME).cast(), &raw mut name_length,
                          core::ptr::null_mut(), &raw mut kind,
                          (&raw mut BUFFER).cast(), &raw mut length)
        };
        if got != 0 {
            break;
        }
        say("    value ");
        unsafe { raw(core::slice::from_raw_parts((&raw const NAME).cast::<u8>(), name_length as usize)) };
        say("\n");
        seen += 1;
        index += 1;
        if index > 8 {
            break;
        }
    }
    unsafe { RegCloseKey(key) };
    if seen != 2 {
        say("    WRONG - expected two values\n");
        return 0;
    }
    1
}

/// Takes it all away again, and checks that it went.
fn deletes() -> i32 {
    let mut key = 0usize;
    if unsafe {
        RegOpenKeyExA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr(),
                      0, 0, &raw mut key)
    } != 0 {
        return 0;
    }
    unsafe {
        RegDeleteValueA(key, b"Text\0".as_ptr());
        RegDeleteValueA(key, b"Count\0".as_ptr());
        RegCloseKey(key);
    }
    if unsafe { RegDeleteKeyA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr()) } != 0 {
        say("    WRONG - the key would not delete\n");
        return 0;
    }
    let mut again = 0usize;
    if unsafe {
        RegOpenKeyExA(HKEY_CURRENT_USER, b"SOFTWARE\\MuninnTest\0".as_ptr(),
                      0, 0, &raw mut again)
    } == 0 {
        say("    WRONG - it is still there\n");
        unsafe { RegCloseKey(again) };
        return 0;
    }
    say("    deleted, and opening it again fails as it should\n");
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    unsafe { OUT = GetStdHandle(0xFFFF_FFF5) };
    let mut score = 0;

    say("  reading what the machine says it is\n");
    score += reads_what_was_there();
    say("  writing a string and a number\n");
    score += writes_and_reads_back();
    say("  asking how much room a value needs\n");
    score += asks_before_reading();
    say("  walking the values\n");
    score += enumerates();
    say("  taking it away again\n");
    score += deletes();

    unsafe { RegFlushKey(HKEY_CURRENT_USER) };

    if score == 5 {
        say("  all five behaved\n");
        unsafe { ExitProcess(7) };
    }
    say("  not all of them behaved\n");
    unsafe { ExitProcess(50 + score as u32) };
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(99) }
}
