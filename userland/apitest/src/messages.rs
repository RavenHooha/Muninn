//! FormatMessage (kernel32's messages.rs): the text for an error number
//! and a caller's template with values put in.
//!
//! Both calls answered "no text" for everything, and Chromium's network
//! service, which asks for the text of a failed name lookup into a buffer
//! the system allocates and does not look at the return value, ended at
//! the first name that did not resolve while it kept a network log.
//!
//! Every expectation here holds on Windows, where `apitest only messages`
//! was run. The system's own words differ between the two - Muninn's are
//! Muninn's - so those checks are about the shape of the answer, not its
//! wording: that there is text, how long it says it is, how it ends.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FormatMessageW(
        flags: u32, source: *const c_void, id: u32, language: u32, buffer: *mut u16, size: u32, args: *mut c_void,
    ) -> u32;
    fn FormatMessageA(
        flags: u32, source: *const c_void, id: u32, language: u32, buffer: *mut u8, size: u32, args: *mut c_void,
    ) -> u32;
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn getaddrinfo(node: *const u8, service: *const u8, hints: *const c_void, out: *mut *mut c_void) -> i32;
    fn freeaddrinfo(info: *mut c_void);
}

const ALLOCATE: u32 = 0x100;
const IGNORE: u32 = 0x200;
const STRING: u32 = 0x400;
const HMODULE: u32 = 0x800;
const SYSTEM: u32 = 0x1000;
const ARRAY: u32 = 0x2000;
const NO_WRAP: u32 = 0xFF;

/// A value the last error is set to before a call, to see whether the
/// call touched it.
const UNTOUCHED: u32 = 0xDEAD;
const ROOM: usize = 300;

/// Three buffers for answers, so that two can be compared. They are not
/// on the stack: there is no C runtime here to probe a large frame.
static mut ANSWERS: [[u16; ROOM]; 3] = [[0; ROOM]; 3];

/// One of the buffers, filled with a letter so that what a call wrote
/// shows.
fn fresh(which: usize) -> *mut u16 {
    let at = unsafe { (&raw mut ANSWERS as *mut u16).add(which * ROOM) };
    for i in 0..ROOM {
        unsafe { at.add(i).write(0x58) };
    }
    at
}

/// What is in one of the buffers.
fn answer(which: usize) -> &'static [u16] {
    unsafe { core::slice::from_raw_parts((&raw const ANSWERS as *const u16).add(which * ROOM), ROOM) }
}

/// One call with a template of the caller's: what it returned and the
/// error it left. The text is in the first buffer.
fn template(flags: u32, text: &[u16], values: &[u64]) -> (u32, u32) {
    let into = fresh(0);
    set_last_error(UNTOUCHED);
    let n = unsafe {
        FormatMessageW(
            STRING | flags, text.as_ptr() as *const c_void, 0, 0, into, ROOM as u32,
            if values.is_empty() { null_mut() } else { values.as_ptr() as *mut c_void },
        )
    };
    (n, last_error())
}

/// Whether a template with these values comes out as this text, with the
/// length returned being the text's.
fn gives(flags: u32, text: &[u16], values: &[u64], want: &str) -> bool {
    let (n, error) = template(flags, text, values);
    n as usize == want.len() && error == UNTOUCHED && wide_eq(answer(0).as_ptr(), want)
}

/// Whether a template is refused with this error.
fn refused(flags: u32, text: &[u16], values: &[u64], want: u32) -> bool {
    let (n, error) = template(flags, text, values);
    n == 0 && error == want
}

/// The system's text for a number, in room of this size, into one of the
/// buffers: what the call returned and the error it left.
fn system(which: usize, flags: u32, id: u32, language: u32, room: u32) -> (u32, u32) {
    let into = fresh(which);
    set_last_error(UNTOUCHED);
    let n = unsafe { FormatMessageW(SYSTEM | IGNORE | flags, null(), id, language, into, room, null_mut()) };
    (n, last_error())
}

fn length(text: &[u16]) -> usize {
    text.iter().position(|c| *c == 0).unwrap_or(text.len())
}

pub fn run() {
    section(b"messages: the system's text for an error number");
    lookup();
    system_text();
    section(b"messages: a template with values put in");
    values();
    escapes();
    section(b"messages: lines");
    lines();
    section(b"messages: the narrow call");
    narrow();
}

#[inline(never)]
fn lookup() {

    // What Chromium's network service does when a name does not resolve
    // and it is keeping a log: the text for the lookup's error, in memory
    // the system allocates, the pointer used whatever was returned.
    let mut made = 0x1111 as *mut u16;
    set_last_error(UNTOUCHED);
    let n = unsafe {
        FormatMessageW(ALLOCATE | SYSTEM, null(), 11001, 0, &mut made as *mut *mut u16 as *mut u16, 0, null_mut())
    };
    let whole = n > 2 && !made.is_null() && made as usize != 0x1111 && unsafe {
        let text = core::slice::from_raw_parts(made, n as usize + 1);
        length(text) == n as usize && text[n as usize - 2] == 13 && text[n as usize - 1] == 10
    };
    check_val(whole, b"the text for \"no such host\" comes in memory the system allocated, with its length", n as u64);
    if whole {
        check(unsafe { LocalFree(made as *mut c_void) }.is_null(), b"and LocalFree takes the memory back");
    }
    // Every error a name lookup can end in has text: the caller above
    // does not check.
    let mut all = true;
    for id in [8u32, 10022, 10044, 10047, 10093, 10109, 11001, 11002, 11003, 11004] {
        let (n, _) = system(0, 0, id, 0, ROOM as u32);
        if n == 0 {
            all = check_val(false, b"an error a name lookup can end in has text", id as u64);
        }
    }
    check(all, b"every error a name lookup can end in has text");

    // And the lookup itself: the error it returns is also the thread's
    // last error, which is where that caller reads it. A name under
    // .invalid is one no resolver has, on a network or off it.
    let mut data = [0u8; 512];
    unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
    let mut found: *mut c_void = null_mut();
    set_last_error(38);
    let answer = unsafe { getaddrinfo(b"no-such-host.invalid\0".as_ptr(), null(), null(), &mut found) };
    let left = unsafe { WSAGetLastError() };
    check_val(answer == 11001, b"a name that does not exist: getaddrinfo returns WSAHOST_NOT_FOUND", answer as u64);
    check_val(left == answer, b"and leaves it as the last error, not what an earlier call left", left as u64);
    if answer == 0 && !found.is_null() {
        unsafe { freeaddrinfo(found) };
    }
}

#[inline(never)]
fn system_text() {
    // The text for error 2 stays in the first buffer, to compare with.
    let (n, error) = system(0, 0, 2, 0, ROOM as u32);
    let n = n as usize;
    let into = answer(0);
    check(n > 2 && error == UNTOUCHED && length(into) == n && into[n - 2] == 13 && into[n - 1] == 10,
          b"the text for \"file not found\" ends in a line break and is as long as the call says");
    if n <= 2 {
        return;
    }
    let (joined, _) = system(1, NO_WRAP, 2, 0, ROOM as u32);
    check(joined as usize == n - 1 && answer(1)[n - 2] == 32 && answer(1)[..n - 2] == into[..n - 2],
          b"with no wrapping asked for, the line break at its end is a space");
    let (same, _) = system(1, 0, 0x8007_0002, 0, ROOM as u32);
    check(same as usize == n && answer(1)[..n] == into[..n], b"a failure code that wraps error 2 has error 2's text");
    for language in [0x400u32, 0x409, 0x800] {
        let (again, _) = system(1, 0, 2, language, ROOM as u32);
        check_val(again as usize == n, b"the text is there in the default languages and in American English", language as u64);
    }
    let (none, error) = system(1, 0, 2, 0x436, ROOM as u32);
    check_val(none == 0 && error == 15100 && answer(1)[0] == 0x58,
              b"a language there is no text in: 0, ERROR_MUI_FILE_NOT_FOUND, the buffer untouched", error as u64);

    let (none, error) = system(1, 0, 0x1234_5678, 0, ROOM as u32);
    check_val(none == 0 && error == 317 && answer(1)[0] == 0x58,
              b"a number with no text: 0, ERROR_MR_MID_NOT_FOUND, the buffer untouched", error as u64);
    let mut made = 0x1111 as *mut u16;
    let none = unsafe {
        FormatMessageW(ALLOCATE | SYSTEM, null(), 0x1234_5678, 0, &mut made as *mut *mut u16 as *mut u16, 0, null_mut())
    };
    check(none == 0 && made.is_null() && last_error() == 317, b"and where memory was to be allocated, the pointer is null");

    let (short, error) = system(1, 0, 2, 0, 5);
    let cut = answer(1);
    check_val(short == 0 && error == 122 && cut[..4] == into[..4] && cut[4] == 0 && cut[5] == 0x58,
              b"room for five: 0, ERROR_INSUFFICIENT_BUFFER, and the first four characters ended", error as u64);
    let (exact, error) = system(1, 0, 2, 0, n as u32);
    check(exact == 0 && error == 122, b"room for the text and not its end is too small");
    let (fits, error) = system(1, 0, 2, 0, n as u32 + 1);
    check(fits as usize == n && error == UNTOUCHED, b"and one more is enough");
    let (none, error) = system(1, 0, 2, 0, 0);
    check(none == 0 && error == 122 && answer(1)[0] == 0x58, b"room for nothing: ERROR_INSUFFICIENT_BUFFER, nothing written");

    let into = fresh(1);
    set_last_error(UNTOUCHED);
    let none = unsafe { FormatMessageW(IGNORE, null(), 2, 0, into, ROOM as u32, null_mut()) };
    check(none == 0 && last_error() == 87, b"no source named: ERROR_INVALID_PARAMETER");
    set_last_error(UNTOUCHED);
    let none = unsafe { FormatMessageW(HMODULE | IGNORE, null(), 2, 0, into, ROOM as u32, null_mut()) };
    check_val(none == 0 && last_error() == 1812, b"this program has no resources to look for a message in: ERROR_RESOURCE_DATA_NOT_FOUND", last_error() as u64);
    set_last_error(UNTOUCHED);
    let none = unsafe { FormatMessageW(HMODULE | SYSTEM | IGNORE, null(), 2, 0, into, ROOM as u32, null_mut()) };
    check(none == 0 && last_error() == 1812, b"and asking for the system's as well does not change that");
}

#[inline(never)]
fn values() {
    let one = w!("one");
    let two = w!("two");
    let pair = [one.as_ptr() as u64, two.as_ptr() as u64];
    check(gives(ARRAY, w!("%1 and %2"), &pair, "one and two"), b"%1 and %2 are the first and second value");
    check(gives(ARRAY, w!("%2 then %1"), &pair, "two then one"), b"in whatever order the template names them");
    let ten: [&[u16]; 10] = [w!("1"), w!("2"), w!("3"), w!("4"), w!("5"), w!("6"), w!("7"), w!("8"), w!("9"), w!("10")];
    let ten = ten.map(|t| t.as_ptr() as u64);
    check(gives(ARRAY, w!("%10 %1"), &ten, "10 1"), b"%10 is the tenth value, not the first and a nought");
    check(gives(ARRAY, w!("n=%1!d!"), &[42], "n=42"), b"!d! is a number");
    check(gives(ARRAY, w!("n=%1!d!"), &[u64::MAX], "n=-1"), b"of 32 bits, signed");
    check(gives(ARRAY, w!("n=%1!u!"), &[0xFFFF_FFFF], "n=4294967295"), b"!u! is unsigned");
    check(gives(ARRAY, w!("%1!x! %1!X! %1!08x!"), &[0xBEEF], "beef BEEF 0000beef"), b"!x!, !X! and a zero-filled width");
    check(gives(ARRAY, w!("[%1!6d!] [%1!-6d!] [%1!06d!]"), &[42], "[    42] [42    ] [000042]"), b"a width pads on the left, the right, or with noughts");
    check(gives(ARRAY, w!("[%1!+d!] [%1! d!] [%1!#x!]"), &[42], "[+42] [ 42] [0x2a]"), b"the plus, space and # flags");
    check(gives(ARRAY, w!("[%1!.4d!]"), &[42], "[0042]"), b"a precision is the fewest digits");
    check(gives(ARRAY, w!("%1!I64d! %1!I64x! %1!lld! %1!ld! %1!lu!"), &[0x123_4567_89AB],
                "1250999896491 123456789ab 1250999896491 1164413355 1164413355"),
          b"I64 and ll are 64 bits, l is 32");
    check(gives(ARRAY, w!("%1!p!"), &[0x1234], "0000000000001234"), b"!p! is sixteen digits");
    check(gives(ARRAY, w!("%1!c!"), &[0x41], "A"), b"!c! is a character");
    let abc = w!("abc");
    check(gives(ARRAY, w!("[%1!8s!] [%1!-8s!] [%1!.2s!]"), &[abc.as_ptr() as u64], "[     abc] [abc     ] [ab]"),
          b"a string with a width, a left-justified one, and a precision");
    let long = w!("abcdef");
    let next = w!("next");
    check(gives(ARRAY, w!("[%1!*.*s!] %4"), &[6, 2, long.as_ptr() as u64, next.as_ptr() as u64], "[    ab] next"),
          b"a * takes the width or the precision from the values, and the numbering goes on after");
    check(gives(ARRAY, w!("%1!hs! %2!S!"), &[b"narrow\0".as_ptr() as u64, b"also\0".as_ptr() as u64], "narrow also"),
          b"!hs! and !S! are narrow strings in the wide call");
    check(gives(ARRAY, w!("%1!ls! %2!ws!"), &pair, "one two"), b"!ls! and !ws! are wide ones");
    // Without the array flag the argument is the address of a va_list.
    let slots = [one.as_ptr() as u64, 77];
    let list = slots.as_ptr();
    let into = fresh(0);
    let n = unsafe {
        FormatMessageW(STRING, w!("%1 %2!d!").as_ptr() as *const c_void, 0, 0, into, ROOM as u32,
                       &list as *const *const u64 as *mut c_void)
    };
    check(n == 6 && wide_eq(into, "one 77"), b"the values may come as a va_list");
}

#[inline(never)]
fn escapes() {
    check(gives(ARRAY, w!("100%% sure"), &[0], "100% sure"), b"%% is a percent sign");
    check(gives(ARRAY, w!("a%nb"), &[0], "a\r\nb"), b"%n is a line break");
    check(gives(ARRAY, w!("stop%0 here"), &[0], "stop"), b"%0 ends the message");
    check(gives(ARRAY, w!("a% b%.c%!d"), &[0], "a b.c!d"), b"an escaped space, full stop and exclamation mark are themselves");
    check(gives(ARRAY, w!("a%tb%rc"), &[0], "a\tb\rc"), b"%t is a tab and %r a carriage return");
    check(gives(ARRAY, w!("a%zb"), &[0], "azb"), b"any other escaped character is itself");
    check(refused(ARRAY, w!("end%"), &[0], 87), b"a percent sign with nothing after it: ERROR_INVALID_PARAMETER");
    check(refused(ARRAY, w!("%1!d"), &[5], 87), b"a format with no closing exclamation mark: ERROR_INVALID_PARAMETER");
    let (n, error) = template(IGNORE, w!(""), &[]);
    check_val(n == 0 && error == 235 && answer(0)[0] == 0, b"an empty message: 0, ERROR_NO_WORK_DONE, an empty string", error as u64);
    check(gives(IGNORE, w!("line1\nline2"), &[], "line1\r\nline2"), b"a line feed alone in a template is a whole line break");
    check(gives(IGNORE, w!("a\r\r\nb\n\rc"), &[], "a\r\n\r\nb\r\nc"), b"and a pair in either order is one");

    check(gives(IGNORE, w!("%1 and %2!d! 100%% a%nb% c%0d"), &[], "%1 and %2!d! 100%% a\r\nb% c"),
          b"with inserts ignored the places for values, %% and % space pass through; %n and %0 still act");
    check(gives(IGNORE, w!("a%.b%!c%td%re"), &[], "a%.b%!c\td\re"), b"and so do %. and %!, while %t and %r still act");
}

#[inline(never)]
fn lines() {
    check(gives(IGNORE | NO_WRAP, w!("one\r\ntwo\nthree\rfour%nfive"), &[], "one two three four\r\nfive"),
          b"with no wrapping asked for, the template's line breaks are spaces and %n is still a break");
    check(gives(IGNORE | 10, w!("aaa bbb ccc ddd eee fff ggg hhh"), &[], "aaa bbb\r\nccc ddd\r\neee fff\r\nggg hhh"),
          b"a width of 10 breaks each line at its last space before the tenth character");
    check(gives(IGNORE | 10, w!("aaa bbb cc dd"), &[], "aaa bbb\r\ncc dd"), b"a line that would be exactly the width is broken");
    check(gives(IGNORE | 10, w!("aaa bbb c dd"), &[], "aaa bbb c\r\ndd"), b"and one a character shorter is not");
    check(gives(IGNORE | 10, w!("aaaaaaaaaaaaaaaaaaaaaaa bbb ccc"), &[], "aaaaaaaaaa\r\naaaaaaaaaa\r\naaa bbb\r\nccc"),
          b"a word longer than the width is cut at the width");
    check(gives(IGNORE | 10, w!("aaa    bbb     ccc  "), &[], "aaa\r\nbbb\r\nccc  "), b"the spaces at a break all go");
    check(gives(IGNORE | 1, w!("ab cd"), &[], "a\r\nb\r\n\r\nc\r\nd\r\n"), b"a width of 1 is a character to a line");
    check(gives(IGNORE | 6, w!("aa%nbb cc dd"), &[], "aa\r\nbb cc\r\ndd"), b"%n starts the count again");
    let wxyz = w!("wxyz");
    check(gives(ARRAY | 8, w!("%1 %1 %1"), &[wxyz.as_ptr() as u64], "wxyz\r\nwxyz\r\nwxyz"), b"values are wrapped with the rest");
}

#[inline(never)]
fn narrow() {
    let mut into = [0x58u8; ROOM];
    set_last_error(UNTOUCHED);
    let n = unsafe { FormatMessageA(SYSTEM | IGNORE, null(), 2, 0, into.as_mut_ptr(), ROOM as u32, null_mut()) } as usize;
    check(n > 2 && last_error() == UNTOUCHED && into[n] == 0 && into[n - 2] == 13 && into[n - 1] == 10
              && into[..n].iter().all(|b| *b != 0),
          b"the system's text, in bytes, with its line break and its length");
    let wide = w!("wide");
    let values = [b"narrow\0".as_ptr() as u64, wide.as_ptr() as u64, 9];
    let n = unsafe {
        FormatMessageA(STRING | ARRAY, b"%1 %2!S! %2!ls! %1!hs! %3!d!\0".as_ptr() as *const c_void, 0, 0,
                       into.as_mut_ptr(), ROOM as u32, values.as_ptr() as *mut c_void)
    } as usize;
    check(n == 25 && &into[..n + 1] == b"narrow wide wide narrow 9\0", b"a plain %1 is a narrow string there, and !S! a wide one");
    into[0] = 0x58;
    set_last_error(UNTOUCHED);
    let none = unsafe { FormatMessageA(SYSTEM | IGNORE, null(), 2, 0, into.as_mut_ptr(), 5, null_mut()) };
    check(none == 0 && last_error() == 122 && into[0] == 0x58,
          b"room too small is ERROR_INSUFFICIENT_BUFFER there too, and unlike the wide call nothing is written");
    let mut made = 0x1111 as *mut u8;
    let n = unsafe {
        FormatMessageA(ALLOCATE | SYSTEM, null(), 11001, 0, &mut made as *mut *mut u8 as *mut u8, 0, null_mut())
    } as usize;
    let whole = n > 2 && !made.is_null() && made as usize != 0x1111
        && unsafe { made.add(n).read() == 0 && made.add(n - 1).read() == 10 };
    check(whole, b"and it allocates the same way");
    if whole {
        unsafe { LocalFree(made as *mut c_void) };
    }
}
