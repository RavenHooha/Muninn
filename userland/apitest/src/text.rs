//! Text between code pages and UTF-16, letter case, and the calls that
//! say which pages there are. Every answer expected here is the one
//! Windows 11 gave when this was run there.

use crate::{last_error, section, set_last_error};
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MultiByteToWideChar(page: u32, flags: u32, a: *const u8, an: i32, w: *mut u16, wn: i32) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, w: *const u16, wn: i32, a: *mut u8, an: i32,
                           default: *const u8, used: *mut i32) -> i32;
    fn GetACP() -> u32;
    fn GetOEMCP() -> u32;
    fn IsValidCodePage(page: u32) -> i32;
    fn GetCPInfo(page: u32, into: *mut u8) -> i32;
    fn GetCPInfoExW(page: u32, flags: u32, into: *mut CpInfoEx) -> i32;
    fn GetConsoleOutputCP() -> u32;
    fn SetConsoleOutputCP(page: u32) -> i32;
    fn LCMapStringW(locale: u32, flags: u32, s: *const u16, n: i32, into: *mut u16, room: i32) -> i32;
    fn CompareStringW(locale: u32, flags: u32, a: *const u16, an: i32, b: *const u16, bn: i32) -> i32;
    fn CompareStringOrdinal(a: *const u16, an: i32, b: *const u16, bn: i32, ignore: i32) -> i32;
    fn lstrcmpiA(a: *const u8, b: *const u8) -> i32;
}

#[repr(C)]
struct CpInfoEx {
    size: u32,
    default: [u8; 2],
    lead: [u8; 12],
    unit: u16,
    page: u32,
    name: [u16; 260],
}

fn check(what: &[u8], ok: bool) {
    crate::check(ok, what);
}

fn check_val(what: &[u8], ok: bool, got: u64) {
    crate::check_val(ok, what, got);
}

/// What a conversion answered: the count, the error, and the text.
fn wide(page: u32, flags: u32, from: &[u8], room: i32) -> (i32, u32, [u16; 4]) {
    let mut out = [0u16; 4];
    set_last_error(0);
    let n = unsafe { MultiByteToWideChar(page, flags, from.as_ptr(), from.len() as i32, out.as_mut_ptr(), room) };
    (n, last_error(), out)
}

fn narrow(page: u32, flags: u32, from: &[u16], default: *const u8) -> (i32, u32, [u8; 4], i32) {
    let (mut out, mut used) = ([0u8; 4], 7);
    set_last_error(0);
    let n = unsafe {
        WideCharToMultiByte(page, flags, from.as_ptr(), from.len() as i32, out.as_mut_ptr(), 4, default, &mut used)
    };
    (n, last_error(), out, used)
}

fn case(flags: u32, from: &[u16]) -> (i32, [u16; 6]) {
    let mut out = [0u16; 6];
    let n = unsafe { LCMapStringW(0x409, flags, from.as_ptr(), from.len() as i32, out.as_mut_ptr(), 6) };
    (n, out)
}

pub fn run() {
    section(b"text: code pages and letter case\n");
    pages();
    to_wide();
    to_narrow();
    letters();
}

fn pages() {
    unsafe {
        check_val(b"GetACP is 1252", GetACP() == 1252, GetACP() as u64);
        check_val(b"GetOEMCP is 437", GetOEMCP() == 437, GetOEMCP() as u64);
        let valid = [437, 850, 1250, 1251, 1252, 20127, 28591, 65001].iter().all(|&p| IsValidCodePage(p) == 1);
        check(b"IsValidCodePage: the common ones", valid);
        check(b"  and not 0, 1200 or 12345", [0, 1200, 12345].iter().all(|&p| IsValidCodePage(p) == 0));
        let mut i = [0xAAu8; 20];
        let ok = GetCPInfo(0, i.as_mut_ptr());
        check(b"GetCPInfo of the ANSI page: a byte a character, '?'", ok == 1 && i[..6] == [1, 0, 0, 0, b'?', 0]);
        let mut x = CpInfoEx { size: 9, default: [9; 2], lead: [9; 12], unit: 9, page: 9, name: [9; 260] };
        let ok = GetCPInfoExW(1, 0, &mut x);
        check(b"GetCPInfoExW of the OEM page gives its number and name",
              ok == 1 && x.size == 1 && x.page == 437 && x.unit == b'?' as u16
              && x.name[..3] == [b'4' as u16, b'3' as u16, b'7' as u16] && x.lead == [0; 12]);
        let ok = GetCPInfoExW(65001, 0, &mut x);
        check(b"  and of UTF-8, four bytes and U+FFFD", ok == 1 && x.size == 4 && x.unit == 0xFFFD && x.page == 65001);
        set_last_error(0);
        let no = GetCPInfoExW(12345, 0, &mut x);
        check_val(b"  and of one there is not, error 87", no == 0 && last_error() == 87, last_error() as u64);
        let was = GetConsoleOutputCP();
        set_last_error(0);
        let no = SetConsoleOutputCP(12345);
        check_val(b"SetConsoleOutputCP of one there is not is error 87", no == 0 && last_error() == 87, last_error() as u64);
        if SetConsoleOutputCP(65001) != 0 {
            check(b"  and UTF-8 is what the console is then in", GetConsoleOutputCP() == 65001);
            SetConsoleOutputCP(was);
        }
    }
}

fn to_wide() {
    let is = |what: &[u8], got: (i32, u32, [u16; 4]), n: i32, error: u32, text: &[u16]| {
        check_val(what, got.0 == n && got.1 == error && got.2[..text.len()] == *text,
                  got.0 as u64 | (got.1 as u64) << 16 | (got.2[0] as u64) << 32);
    };
    is(b"1252: 0xE9 and 0x80 are e acute and the euro", wide(0, 0, &[0xE9, 0x80], 4), 2, 0, &[0xE9, 0x20AC]);
    is(b"437: 0x82 is e acute", wide(1, 0, &[0x82], 4), 1, 0, &[0xE9]);
    is(b"1251: 0xFF is ya", wide(1251, 0, &[0xFF], 4), 1, 0, &[0x44F]);
    is(b"ASCII drops the top bit", wide(20127, 0, &[0xE9], 4), 1, 0, &[0x69]);
    is(b"1252 keeps the bytes it leaves undefined, even asked to be strict", wide(1252, 8, &[0x81], 4), 1, 0, &[0x81]);
    is(b"1253 asked to be strict refuses its own, 1113", wide(1253, 8, &[0xAA], 4), 0, 1113, &[]);
    is(b"UTF-8: a bad byte is U+FFFD", wide(65001, 0, b"a\xFFb", 4), 3, 0, &[0x61, 0xFFFD, 0x62]);
    is(b"  and 1113 if strict", wide(65001, 8, b"a\xFFb", 4), 0, 1113, &[]);
    is(b"  a character cut short is one U+FFFD", wide(65001, 0, b"\xE2\x82a", 4), 2, 0, &[0xFFFD, 0x61]);
    is(b"  and four bytes cut to three", wide(65001, 0, b"\xF0\x9F\x98a", 4), 2, 0, &[0xFFFD, 0x61]);
    is(b"  an overlong one is a U+FFFD for each byte", wide(65001, 0, b"\xC0\x80a", 4), 3, 0, &[0xFFFD, 0xFFFD, 0x61]);
    is(b"  an encoded surrogate two", wide(65001, 0, b"\xED\xA0\x80", 4), 2, 0, &[0xFFFD, 0xFFFD]);
    is(b"  past ASCII's plane, two units", wide(65001, 0, b"\xF0\x9F\x98\x80", 4), 2, 0, &[0xD83D, 0xDE00]);
    is(b"too little room: what fits, and error 122", wide(0, 0, b"abc", 1), 0, 122, &[0x61, 0]);
    is(b"no room asks how much", wide(0, 0, b"abc", 0), 3, 0, &[0]);
    is(b"unknown flags are error 1004", wide(0, 0x40, b"a", 4), 0, 1004, &[]);
    is(b"an unknown page is error 87", wide(12345, 0, b"a", 4), 0, 87, &[]);
    is(b"no length is error 87", wide(0, 0, b"", 4), 0, 87, &[]);
    set_last_error(0);
    let n = unsafe { MultiByteToWideChar(0, 0, b"abc".as_ptr(), 3, null_mut(), 4) };
    check_val(b"room with nowhere to put it is error 87", n == 0 && last_error() == 87, last_error() as u64);
}

fn to_narrow() {
    let is = |what: &[u8], got: (i32, u32, [u8; 4], i32), n: i32, error: u32, text: &[u8], used: i32| {
        check_val(what, got.0 == n && got.1 == error && got.2[..text.len()] == *text && got.3 == used,
                  got.0 as u64 | (got.1 as u64) << 16 | (got.2[0] as u64) << 32 | (got.3 as u64) << 40);
    };
    let to = |page, flags, from: &[u16]| narrow(page, flags, from, null());
    is(b"e acute is 0xE9 in 1252", to(0, 0, &[0xE9]), 1, 0, &[0xE9], 0);
    is(b"  and 0x82 in 437", to(1, 0, &[0xE9]), 1, 0, &[0x82], 0);
    is(b"A with a macron is the nearest, A, and no default was used", to(1252, 0, &[0x100]), 1, 0, b"A", 0);
    is(b"  unless told not to", to(1252, 0x400, &[0x100]), 1, 0, b"?", 1);
    is(b"  and then the caller's own default", narrow(1252, 0x400, &[0x100], b"#\0".as_ptr()), 1, 0, b"#", 1);
    is(b"a surrogate pair is two question marks", to(1252, 0, &[0xD83D, 0xDE00]), 2, 0, b"??", 1);
    is(b"UTF-8: half a pair is U+FFFD", to(65001, 0, &[0xD800]), 3, 0, &[0xEF, 0xBF, 0xBD], 1);
    is(b"  and 1113 if strict", to(65001, 0x80, &[0xD800]), 0, 1113, &[], 1);
    is(b"  which no other page takes, 1004", to(1252, 0x80, &[65]), 0, 1004, &[], 7);
    is(b"too little room is error 122", to(1252, 0, &[65, 66, 67, 68, 69]), 0, 122, b"ABCD", 0);
    is(b"an unknown page is error 87", to(12345, 0, &[65]), 0, 87, &[], 7);
}

fn letters() {
    let small = [0x61u16, 0xE9, 0xFF, 0x3B1, 0x451, 0x142];
    let large = [0x41u16, 0xC9, 0x178, 0x391, 0x401, 0x141];
    check(b"LCMapStringW: a, e acute, y diaeresis, alpha, yo, l stroke in capitals", case(0x200, &small) == (6, large));
    check(b"  and back", case(0x100, &large) == (6, small));
    let alone = [0xDFu16, 0x131, 0xB5, 0xD7, 0xF7, 0x1C5];
    check(b"  sharp s, dotless i, micro, times, divide and Dz stay",
          case(0x200, &alone) == (6, alone) && case(0x100, &alone) == (6, alone));
    let mut here = [0xE9u16, 0];
    let n = unsafe { LCMapStringW(0x409, 0x200, here.as_ptr(), -1, here.as_mut_ptr(), 2) };
    check(b"  in place, counting the end", n == 2 && here == [0xC9, 0]);
    let words = [b'a' as u16, b'B' as u16, b' ' as u16, b'c' as u16, b'D' as u16];
    let (n, t) = case(0x300, &words);
    check(b"  both together: a capital for each word",
          n == 5 && t[..5] == [b'A' as u16, b'b' as u16, b' ' as u16, b'C' as u16, b'd' as u16]);
    set_last_error(0);
    check_val(b"  nothing to do is error 1004", case(0, &small).0 == 0 && last_error() == 1004, last_error() as u64);
    unsafe {
        set_last_error(0);
        let n = LCMapStringW(0x409, 0x200, small.as_ptr(), 0, null_mut(), 0);
        check_val(b"  no length is error 87", n == 0 && last_error() == 87, last_error() as u64);
        let key = |s: &[u16], flags: u32| {
            let mut k = [0u8; 64];
            let n = LCMapStringW(0x409, 0x400 | flags, s.as_ptr(), s.len() as i32, k.as_mut_ptr() as *mut u16, 64);
            (n, k)
        };
        let (a, b) = ([0x436u16, 0x61], [0x437u16, 0x61]);
        check(b"sort keys: zhe comes before ze", key(&a, 0).1 < key(&b, 0).1 && key(&a, 0).0 > 1);
        check(b"  case makes a difference unless told not to",
              key(&small[..2], 0) != key(&large[..2], 0) && key(&small[..2], 1) == key(&large[..2], 1));
        let same = |f| CompareStringW(0x409, f, small.as_ptr(), 6, large.as_ptr(), 6);
        check(b"CompareStringW says the same", same(1) == 2 && same(0) != 2);
        check(b"CompareStringOrdinal too", CompareStringOrdinal(small.as_ptr(), 6, large.as_ptr(), 6, 1) == 2);
        check(b"lstrcmpiA: e acute in the ANSI page, either case", lstrcmpiA(b"\xE9\0".as_ptr(), b"\xC9\0".as_ptr()) == 0);
    }
}
