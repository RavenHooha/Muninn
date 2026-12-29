//! `CommandLineToArgvW`: one string into the `argv` a C program
//! expects.
//!
//! Windows hands a program its command line whole, and splitting it is
//! the program's business - which is why the rules are written down so
//! carefully, and why two parsers that disagree make the same command
//! mean two things. These are Microsoft's documented rules:
//!
//! - Outside quotes, spaces and tabs end an argument. Inside, they are
//!   part of it. A quote toggles between the two and is not kept.
//! - 2n backslashes then a quote are n backslashes, and the quote
//!   toggles; 2n+1 backslashes then a quote are n backslashes and a
//!   literal quote. Backslashes anywhere else are themselves.
//! - Inside quotes, two quotes in a row are one literal quote, and the
//!   quoting ends there: `"a""b" c` is `a"b c`. This one is not on the
//!   function's page; it is what Windows' own `CommandLineToArgvW` does
//!   with such a line, and a program that was tested on Windows was
//!   tested against that. (The C runtime since 2008 stays inside the
//!   quotes instead - one of the places the two parsers part.)
//! - The first argument is the program's name and is a path, so a
//!   backslash in it is only a backslash. Quotes in it still keep its
//!   spaces together and are not kept. A line that starts with
//!   whitespace has an empty first argument.
//! - Whitespace at the end makes no argument. An empty line is the
//!   program's own path, as one argument.
//!
//! The answer is a single block from `LocalAlloc` - the pointers, a
//! null after them as `argv` has, then the strings - so that one
//! `LocalFree` frees all of it, as documented.

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LocalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, into: *mut u16, room: u32) -> u32;
    fn SetLastError(code: u32);
}

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;

fn is_blank(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16
}

/// Where the parse puts what it finds: counted on the first pass,
/// written on the second, so both see exactly the same arguments.
trait Sink {
    fn unit(&mut self, c: u16);
    fn end(&mut self);
}

struct Count {
    arguments: usize,
    units: usize,
}

impl Sink for Count {
    fn unit(&mut self, _: u16) {
        self.units += 1;
    }
    fn end(&mut self) {
        self.arguments += 1;
        // The terminator.
        self.units += 1;
    }
}

struct Write {
    pointers: *mut *mut u16,
    text: *mut u16,
    arguments: usize,
    started: bool,
}

impl Sink for Write {
    fn unit(&mut self, c: u16) {
        unsafe {
            if !self.started {
                self.pointers.add(self.arguments).write(self.text);
                self.started = true;
            }
            self.text.write(c);
            self.text = self.text.add(1);
        }
    }
    fn end(&mut self) {
        unsafe {
            if !self.started {
                self.pointers.add(self.arguments).write(self.text);
            }
            self.text.write(0);
            self.text = self.text.add(1);
        }
        self.arguments += 1;
        self.started = false;
    }
}

unsafe fn parse(line: *const u16, sink: &mut dyn Sink) {
    let at = |i: usize| unsafe { line.add(i).read_unaligned() };
    let mut i = 0usize;

    // The program's name: quotes group, nothing escapes.
    let mut quoted = false;
    loop {
        let c = at(i);
        if c == 0 || (is_blank(c) && !quoted) {
            break;
        }
        if c == QUOTE {
            quoted = !quoted;
        } else {
            sink.unit(c);
        }
        i += 1;
    }
    sink.end();

    loop {
        while is_blank(at(i)) {
            i += 1;
        }
        if at(i) == 0 {
            return;
        }
        let mut quoted = false;
        loop {
            let c = at(i);
            if c == 0 || (is_blank(c) && !quoted) {
                break;
            }
            if c == BACKSLASH {
                let mut n = 0;
                while at(i + n) == BACKSLASH {
                    n += 1;
                }
                if at(i + n) == QUOTE {
                    for _ in 0..n / 2 {
                        sink.unit(BACKSLASH);
                    }
                    if n % 2 == 1 {
                        sink.unit(QUOTE);
                        i += n + 1;
                    } else {
                        // The quote is left for the next turn, where it
                        // toggles.
                        i += n;
                    }
                } else {
                    for _ in 0..n {
                        sink.unit(BACKSLASH);
                    }
                    i += n;
                }
                continue;
            }
            if c == QUOTE {
                if quoted && at(i + 1) == QUOTE {
                    sink.unit(QUOTE);
                    quoted = false;
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
                continue;
            }
            sink.unit(c);
            i += 1;
        }
        sink.end();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16 {
    unsafe {
        if count.is_null() {
            SetLastError(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        // An empty line is the program's own path: parsed as a line of
        // its own, quoted so that spaces in the path keep it whole.
        let mut own_path = core::mem::MaybeUninit::<[u16; 264]>::uninit();
        let mut line = line;
        if line.is_null() || line.read_unaligned() == 0 {
            let own = own_path.as_mut_ptr() as *mut u16;
            let n = GetModuleFileNameW(core::ptr::null_mut(), own.add(1), 260) as usize;
            own.write(QUOTE);
            own.add(n + 1).write(QUOTE);
            own.add(n + 2).write(0);
            line = own;
        }
        let mut counted = Count { arguments: 0, units: 0 };
        parse(line, &mut counted);
        let table = (counted.arguments + 1) * core::mem::size_of::<*mut u16>();
        let block = LocalAlloc(0, table + counted.units * 2) as *mut u8;
        if block.is_null() {
            SetLastError(ERROR_NOT_ENOUGH_MEMORY);
            return core::ptr::null_mut();
        }
        let pointers = block as *mut *mut u16;
        let mut writer = Write {
            pointers,
            text: block.add(table) as *mut u16,
            arguments: 0,
            started: false,
        };
        parse(line, &mut writer);
        pointers.add(counted.arguments).write(core::ptr::null_mut());
        *count = counted.arguments as i32;
        pointers
    }
}
