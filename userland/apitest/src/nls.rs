//! kernel32's locale by name and dates and times as text: what Unity's
//! C runtime looks up at start (`EnumSystemLocalesEx`, `GetDateFormatEx`,
//! `GetTimeFormatEx`, `IsValidLocaleName`, `LCIDToLocaleName`) and the
//! neighbours a runtime probes with them. Every expected string was
//! worked out by hand from the format pictures, and checked against what
//! Windows 11 gives for the same call.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq};
use core::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDateFormatEx(name: *const u16, flags: u32, date: *const SystemTime, format: *const u16,
                       into: *mut u16, room: i32, calendar: *const u16) -> i32;
    fn GetTimeFormatEx(name: *const u16, flags: u32, time: *const SystemTime, format: *const u16,
                       into: *mut u16, room: i32) -> i32;
    fn GetDateFormatW(lcid: u32, flags: u32, date: *const SystemTime, format: *const u16,
                      into: *mut u16, room: i32) -> i32;
    fn GetTimeFormatW(lcid: u32, flags: u32, time: *const SystemTime, format: *const u16,
                      into: *mut u16, room: i32) -> i32;
    fn EnumSystemLocalesEx(callback: extern "system" fn(*const u16, u32, isize) -> i32, flags: u32,
                           param: isize, reserved: *mut c_void) -> i32;
    fn IsValidLocaleName(name: *const u16) -> i32;
    fn IsValidLocale(lcid: u32, flags: u32) -> i32;
    fn LCIDToLocaleName(lcid: u32, into: *mut u16, room: i32, flags: u32) -> i32;
    fn LocaleNameToLCID(name: *const u16, flags: u32) -> u32;
    fn GetSystemDefaultLocaleName(into: *mut u16, room: i32) -> i32;
    fn ResolveLocaleName(name: *const u16, into: *mut u16, room: i32) -> i32;
    fn GetNLSVersionEx(function: u32, name: *const u16, info: *mut u32) -> i32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_FLAGS: u32 = 1004;

/// Thursday 3 December 2026, 09:05:07 - with the weekday deliberately
/// wrong (Sunday), which a date formatter must ignore.
const THURSDAY: SystemTime = SystemTime {
    year: 2026, month: 12, weekday: 0, day: 3, hour: 9, minute: 5, second: 7, millis: 0,
};
/// Friday 9 January 2009, 21:00:00: one-digit day and month, a year
/// whose two-digit form has a leading zero, an afternoon hour.
const FRIDAY: SystemTime = SystemTime {
    year: 2009, month: 1, weekday: 5, day: 9, hour: 21, minute: 0, second: 0, millis: 0,
};

fn null() -> *const u16 {
    core::ptr::null()
}

/// A date as `GetDateFormatEx` gives it: returns (result, text-matches).
fn date(name: *const u16, flags: u32, t: &SystemTime, picture: *const u16, want: &str) -> bool {
    let mut out = [0u16; 64];
    let n = unsafe { GetDateFormatEx(name, flags, t, picture, out.as_mut_ptr(), 64, null()) };
    n == want.len() as i32 + 1 && wide_eq(out.as_ptr(), want)
}

fn time(name: *const u16, flags: u32, t: &SystemTime, picture: *const u16, want: &str) -> bool {
    let mut out = [0u16; 64];
    let n = unsafe { GetTimeFormatEx(name, flags, t, picture, out.as_mut_ptr(), 64) };
    n == want.len() as i32 + 1 && wide_eq(out.as_ptr(), want)
}

/// A call that must fail with `code`.
fn refused(result: i32, code: u32) -> bool {
    result == 0 && last_error() == code
}

pub fn run() {
    section(b"kernel32: dates as text (GetDateFormatEx)");
    let en = w!("en-US").as_ptr();
    let inv = w!("").as_ptr();
    check(date(en, 0, &THURSDAY, null(), "12/3/2026"), b"en-US short date: \"12/3/2026\"");
    check(date(en, 2, &THURSDAY, null(), "Thursday, December 3, 2026"),
          b"en-US DATE_LONGDATE: \"Thursday, December 3, 2026\" (the wrong weekday corrected)");
    check(date(en, 8, &THURSDAY, null(), "December 2026"), b"en-US DATE_YEARMONTH: \"December 2026\"");
    check(date(null(), 0, &FRIDAY, null(), "1/9/2009"), b"LOCALE_NAME_USER_DEFAULT (null) is en-US: \"1/9/2009\"");
    check(date(w!("!x-sys-default-locale").as_ptr(), 0, &FRIDAY, null(), "1/9/2009"),
          b"LOCALE_NAME_SYSTEM_DEFAULT is en-US too");
    check(date(inv, 0, &THURSDAY, null(), "12/03/2026"), b"invariant short date: \"12/03/2026\"");
    check(date(inv, 2, &THURSDAY, null(), "Thursday, 03 December 2026"),
          b"invariant long date: \"Thursday, 03 December 2026\"");
    check(date(inv, 8, &THURSDAY, null(), "2026 December"), b"invariant year-month: \"2026 December\"");
    check(date(en, 0, &THURSDAY, w!("ddd',' MMM dd yy").as_ptr(), "Thu, Dec 03 26"),
          b"picture \"ddd',' MMM dd yy\": \"Thu, Dec 03 26\"");
    check(date(en, 0, &FRIDAY, w!("y|yy|yyy|yyyyy").as_ptr(), "9|09|2009|2009"),
          b"y, yy, yyy, yyyyy: \"9|09|2009|2009\"");
    check(date(en, 0, &FRIDAY, w!("dddd d MMMM M g").as_ptr(), "Friday 9 January 1 A.D."),
          b"dddd d MMMM M g: \"Friday 9 January 1 A.D.\"");
    check(date(en, 0, &FRIDAY, w!("'it''s' d h:m").as_ptr(), "it's 9 h:m"),
          b"quoted text, a doubled quote, and time letters as plain text");
    check(date(en, 0, &FRIDAY, w!("ddddd MMMMM 'open").as_ptr(), "Friday January open"),
          b"five d's and M's are four, and an unclosed quote runs to the end");
    {
        // U+200E, LEFT-TO-RIGHT MARK, in front of each of the three.
        let want: [u16; 13] = [0x200E, 0x31, 0x32, 0x2F, 0x200E, 0x33, 0x2F, 0x200E, 0x32, 0x30, 0x32, 0x36, 0];
        let mut out = [0u16; 32];
        let n = unsafe { GetDateFormatEx(en, 0x10, &THURSDAY, null(), out.as_mut_ptr(), 32, null()) };
        check(n == 13 && out[..13] == want, b"DATE_LTRREADING: a left-to-right mark before each element");
    }
    unsafe {
        check_val(GetDateFormatEx(en, 0, &THURSDAY, null(), core::ptr::null_mut(), 0, null()) == 10,
                  b"a count of zero asks for the room: 10, the NUL included",
                  GetDateFormatEx(en, 0, &THURSDAY, null(), core::ptr::null_mut(), 0, null()) as u64);
        let mut out = [0u16; 16];
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 0, &THURSDAY, null(), out.as_mut_ptr(), 9, null()), ERROR_INSUFFICIENT_BUFFER),
              b"one short: ERROR_INSUFFICIENT_BUFFER");
        check(GetDateFormatEx(en, 0, &THURSDAY, null(), out.as_mut_ptr(), 10, null()) == 10, b"exactly enough: 10");
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 3, &THURSDAY, null(), out.as_mut_ptr(), 16, null()), ERROR_INVALID_FLAGS),
              b"DATE_SHORTDATE | DATE_LONGDATE: ERROR_INVALID_FLAGS");
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 2, &THURSDAY, w!("d").as_ptr(), out.as_mut_ptr(), 16, null()), ERROR_INVALID_FLAGS),
              b"a picture with DATE_LONGDATE: ERROR_INVALID_FLAGS");
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 0x80, &THURSDAY, null(), out.as_mut_ptr(), 16, null()), ERROR_INVALID_FLAGS),
              b"DATE_MONTHDAY: ERROR_INVALID_FLAGS, as Windows 11 answers");
        let leap_day = SystemTime { year: 2026, month: 2, day: 29, ..THURSDAY };
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 0, &leap_day, null(), out.as_mut_ptr(), 16, null()), ERROR_INVALID_PARAMETER),
              b"29 February 2026 does not exist: ERROR_INVALID_PARAMETER");
        let leap_day = SystemTime { year: 2024, month: 2, day: 29, hour: 25, ..THURSDAY };
        check(date(en, 0, &leap_day, null(), "2/29/2024"), b"29 February 2024 does, and the time fields are not read");
        set_last_error(0);
        check(refused(GetDateFormatEx(en, 0, &THURSDAY, null(), out.as_mut_ptr(), 16, w!("x").as_ptr()), ERROR_INVALID_PARAMETER),
              b"a calendar (reserved): ERROR_INVALID_PARAMETER");
        set_last_error(0);
        check(refused(GetDateFormatEx(w!("fr-FR").as_ptr(), 0, &THURSDAY, null(), out.as_mut_ptr(), 16, null()), ERROR_INVALID_PARAMETER),
              b"\"fr-FR\": no data here, ERROR_INVALID_PARAMETER");
        check(GetDateFormatW(0x0409, 0, &THURSDAY, null(), out.as_mut_ptr(), 16) == 10 && wide_eq(out.as_ptr(), "12/3/2026"),
              b"GetDateFormatW(0x0409) is the same engine");
        check(GetDateFormatW(0x007F, 0, &THURSDAY, null(), out.as_mut_ptr(), 16) == 11 && wide_eq(out.as_ptr(), "12/03/2026"),
              b"GetDateFormatW(LOCALE_INVARIANT)");
        set_last_error(0);
        check(refused(GetDateFormatW(0x040C, 0, &THURSDAY, null(), out.as_mut_ptr(), 16), ERROR_INVALID_PARAMETER),
              b"GetDateFormatW(0x040C, French): ERROR_INVALID_PARAMETER");
    }

    section(b"kernel32: times as text (GetTimeFormatEx)");
    check(time(en, 0, &THURSDAY, null(), "9:05:07 AM"), b"en-US: \"9:05:07 AM\"");
    check(time(en, 2, &THURSDAY, null(), "9:05 AM"), b"TIME_NOSECONDS: \"9:05 AM\"");
    check(time(en, 1, &THURSDAY, null(), "9 AM"), b"TIME_NOMINUTESORSECONDS: \"9 AM\"");
    check(time(en, 4, &THURSDAY, null(), "9:05:07"), b"TIME_NOTIMEMARKER: \"9:05:07\"");
    check(time(en, 8, &FRIDAY, null(), "21:00:00 PM"), b"TIME_FORCE24HOURFORMAT keeps the marker: \"21:00:00 PM\"");
    check(time(en, 0xC, &FRIDAY, null(), "21:00:00"), b"  and with TIME_NOTIMEMARKER: \"21:00:00\"");
    check(time(inv, 0, &THURSDAY, null(), "09:05:07"), b"invariant: \"09:05:07\"");
    check(time(inv, 1, &FRIDAY, null(), "21"), b"invariant, TIME_NOMINUTESORSECONDS: \"21\"");
    check(time(en, 0, &THURSDAY, w!("hh:mm:ss tt").as_ptr(), "09:05:07 AM"), b"picture \"hh:mm:ss tt\"");
    check(time(en, 0, &FRIDAY, w!("t hhh").as_ptr(), "P 09"), b"t is one letter of the marker; hhh is hh");
    check(time(en, 0, &THURSDAY, w!("h 'o''clock' tt").as_ptr(), "9 o'clock AM"), b"quoted text in a time");
    check(time(en, 4, &THURSDAY, w!("h 'o''clock' tt").as_ptr(), "9"),
          b"  without the marker, the text before it goes too");
    check(time(en, 4, &THURSDAY, w!("tt h:mm").as_ptr(), "9:05"), b"a leading marker left out takes the text after it");
    check(time(en, 1, &THURSDAY, w!("mm:ss tt").as_ptr(), " AM"),
          b"\"mm:ss tt\" without minutes or seconds: \" AM\"");
    check(time(en, 2, &THURSDAY, w!("H 'h' mm 'm' ss 's'").as_ptr(), "9 h 05m"),
          b"seconds left out keep the quoted text before them: \"9 h 05m\"");
    check(time(en, 0, &THURSDAY, w!("d M y").as_ptr(), "d M y"), b"date letters are plain text in a time");
    unsafe {
        let mut out = [0u16; 16];
        let bad = SystemTime { hour: 24, ..THURSDAY };
        set_last_error(0);
        check(refused(GetTimeFormatEx(en, 0, &bad, null(), out.as_mut_ptr(), 16), ERROR_INVALID_PARAMETER),
              b"hour 24: ERROR_INVALID_PARAMETER");
        let no_date = SystemTime { year: 0, month: 0, day: 0, ..THURSDAY };
        check(time(en, 0, &no_date, null(), "9:05:07 AM"), b"the date fields are not read");
        set_last_error(0);
        check(refused(GetTimeFormatEx(en, 0x10, &THURSDAY, null(), out.as_mut_ptr(), 16), ERROR_INVALID_FLAGS),
              b"an unknown flag: ERROR_INVALID_FLAGS");
        set_last_error(0);
        check(refused(GetTimeFormatEx(en, 0x8000_0000, &THURSDAY, w!("h").as_ptr(), out.as_mut_ptr(), 16), ERROR_INVALID_FLAGS),
              b"a picture with LOCALE_NOUSEROVERRIDE: ERROR_INVALID_FLAGS");
        check(GetTimeFormatEx(en, 0, &THURSDAY, null(), core::ptr::null_mut(), 0) == 11, b"the room needed: 11");
        set_last_error(0);
        check(refused(GetTimeFormatEx(en, 0, &THURSDAY, null(), out.as_mut_ptr(), 5), ERROR_INSUFFICIENT_BUFFER),
              b"too little room: ERROR_INSUFFICIENT_BUFFER");
        check(GetTimeFormatW(0x0400, 2, &FRIDAY, null(), out.as_mut_ptr(), 16) == 8 && wide_eq(out.as_ptr(), "9:00 PM"),
              b"GetTimeFormatW(LOCALE_USER_DEFAULT, TIME_NOSECONDS): \"9:00 PM\"");
    }

    section(b"kernel32: the locales there are");
    unsafe {
        SEEN = 0;
        STOP_AFTER = 99;
        check(EnumSystemLocalesEx(remember, 0, 7, core::ptr::null_mut()) == 1, b"EnumSystemLocalesEx(LOCALE_ALL)");
        check(SEEN == 2 && SEEN_NAMES[0] == 1 && SEEN_NAMES[1] == 2 && SEEN_FLAGS == 0x21 && SEEN_PARAM == 7,
              b"  the invariant locale then en-US, each LOCALE_WINDOWS | LOCALE_SPECIFICDATA, with the caller's lParam");
        SEEN = 0;
        SEEN_NAMES = [0; 4];
        EnumSystemLocalesEx(remember, 0x20, 7, core::ptr::null_mut());
        check(SEEN == 1 && SEEN_NAMES[0] == 2, b"LOCALE_SPECIFICDATA: en-US alone");
        SEEN = 0;
        SEEN_NAMES = [0; 4];
        EnumSystemLocalesEx(remember, 0x10, 7, core::ptr::null_mut());
        check(SEEN == 1 && SEEN_NAMES[0] == 1, b"LOCALE_NEUTRALDATA: the invariant locale alone, as Windows lists it");
        SEEN = 0;
        EnumSystemLocalesEx(remember, 0x02, 7, core::ptr::null_mut());
        check(SEEN == 0, b"LOCALE_SUPPLEMENTAL: none");
        SEEN = 0;
        STOP_AFTER = 1;
        EnumSystemLocalesEx(remember, 0, 7, core::ptr::null_mut());
        check(SEEN == 1, b"a callback that says stop is not called again");
        set_last_error(0);
        check(refused(EnumSystemLocalesEx(remember, 0x08, 7, core::ptr::null_mut()), ERROR_INVALID_FLAGS),
              b"LOCALE_REPLACEMENT as a filter: ERROR_INVALID_FLAGS");
        set_last_error(0);
        check(refused(EnumSystemLocalesEx(remember, 0, 7, 1 as *mut c_void), ERROR_INVALID_PARAMETER),
              b"something in the reserved argument: ERROR_INVALID_PARAMETER");

        check(IsValidLocaleName(en) == 1 && IsValidLocaleName(w!("EN-us").as_ptr()) == 1
              && IsValidLocaleName(w!("en_US").as_ptr()) == 1,
              b"IsValidLocaleName: \"en-US\", \"EN-us\", \"en_US\"");
        check(IsValidLocaleName(inv) == 1, b"IsValidLocaleName: the invariant locale's empty name");
        check(IsValidLocaleName(w!("fr-FR").as_ptr()) == 0, b"IsValidLocaleName(\"fr-FR\") is false: no data here");
        check(IsValidLocaleName(null()) == 0 && IsValidLocaleName(w!("!x-sys-default-locale").as_ptr()) == 0,
              b"IsValidLocaleName: no name, and the default placeholder, are not names");
        check(IsValidLocale(0x007F, 1) == 1, b"IsValidLocale(LOCALE_INVARIANT)");

        let mut out = [0u16; 16];
        check(LCIDToLocaleName(0x0409, out.as_mut_ptr(), 16, 0) == 6 && wide_eq(out.as_ptr(), "en-US"),
              b"LCIDToLocaleName(0x0409): \"en-US\", 6");
        check(LCIDToLocaleName(0x007F, out.as_mut_ptr(), 16, 0) == 1 && out[0] == 0,
              b"LCIDToLocaleName(LOCALE_INVARIANT): empty, 1");
        check(LCIDToLocaleName(0x0400, out.as_mut_ptr(), 16, 0x0800_0000) == 6 && wide_eq(out.as_ptr(), "en-US"),
              b"LCIDToLocaleName(LOCALE_USER_DEFAULT, LOCALE_ALLOW_NEUTRAL_NAMES): \"en-US\"");
        check(LCIDToLocaleName(0x0409, core::ptr::null_mut(), 0, 0) == 6, b"  the room needed: 6");
        set_last_error(0);
        check(refused(LCIDToLocaleName(0x0409, out.as_mut_ptr(), 5, 0), ERROR_INSUFFICIENT_BUFFER),
              b"  one short: ERROR_INSUFFICIENT_BUFFER");
        set_last_error(0);
        check(refused(LCIDToLocaleName(0x040C, out.as_mut_ptr(), 16, 0), ERROR_INVALID_PARAMETER),
              b"LCIDToLocaleName(0x040C): ERROR_INVALID_PARAMETER");
        set_last_error(0);
        check(refused(LCIDToLocaleName(0x0409, out.as_mut_ptr(), 16, 1), ERROR_INVALID_PARAMETER),
              b"LCIDToLocaleName with an unknown flag: ERROR_INVALID_PARAMETER");

        check(LocaleNameToLCID(en, 0) == 0x0409 && LocaleNameToLCID(null(), 0) == 0x0409,
              b"LocaleNameToLCID(\"en-US\") and the user default: 0x0409");
        check(LocaleNameToLCID(inv, 0) == 0x007F, b"LocaleNameToLCID(invariant): 0x007F");
        set_last_error(0);
        check(LocaleNameToLCID(w!("fr-FR").as_ptr(), 0) == 0 && last_error() == ERROR_INVALID_PARAMETER,
              b"LocaleNameToLCID(\"fr-FR\"): 0 and ERROR_INVALID_PARAMETER");

        check(GetSystemDefaultLocaleName(out.as_mut_ptr(), 16) == 6 && wide_eq(out.as_ptr(), "en-US"),
              b"GetSystemDefaultLocaleName: \"en-US\"");
        set_last_error(0);
        check(refused(GetSystemDefaultLocaleName(out.as_mut_ptr(), 5), ERROR_INSUFFICIENT_BUFFER),
              b"  too little room: ERROR_INSUFFICIENT_BUFFER");

        check(ResolveLocaleName(w!("en").as_ptr(), out.as_mut_ptr(), 16) == 6 && wide_eq(out.as_ptr(), "en-US"),
              b"ResolveLocaleName(\"en\"): \"en-US\"");
        check(ResolveLocaleName(w!("en-GB").as_ptr(), out.as_mut_ptr(), 16) == 6 && wide_eq(out.as_ptr(), "en-US"),
              b"ResolveLocaleName(\"en-GB\"): the closest here, \"en-US\"");
        check(ResolveLocaleName(w!("xx").as_ptr(), out.as_mut_ptr(), 16) == 1 && out[0] == 0,
              b"ResolveLocaleName(\"xx\"): nothing close, empty");
        check(ResolveLocaleName(null(), core::ptr::null_mut(), 0) == 6, b"ResolveLocaleName(user default): room 6");

        let mut info = [0u32; 8];
        info[0] = 32;
        check(GetNLSVersionEx(1, en, info.as_mut_ptr()) == 1 && info[3] == 0x0409 && info[1] != 0,
              b"GetNLSVersionEx(COMPARE_STRING, \"en-US\"): a version, sort id 0x0409");
        info[0] = 20;
        set_last_error(0);
        check(refused(GetNLSVersionEx(1, en, info.as_mut_ptr()), ERROR_INSUFFICIENT_BUFFER),
              b"  a structure of the wrong size: ERROR_INSUFFICIENT_BUFFER");
        info[0] = 32;
        set_last_error(0);
        check(refused(GetNLSVersionEx(2, en, info.as_mut_ptr()), ERROR_INVALID_FLAGS),
              b"  a function other than COMPARE_STRING: ERROR_INVALID_FLAGS");
    }
}

static mut SEEN: u32 = 0;
static mut SEEN_NAMES: [u8; 4] = [0; 4];
static mut SEEN_FLAGS: u32 = 0;
static mut SEEN_PARAM: isize = 0;
static mut STOP_AFTER: u32 = 99;

/// Records each locale it is handed: 1 for the empty name, 2 for
/// "en-US", 3 for anything else.
extern "system" fn remember(name: *const u16, flags: u32, param: isize) -> i32 {
    unsafe {
        let which = if wide_eq(name, "") { 1 } else if wide_eq(name, "en-US") { 2 } else { 3 };
        if (SEEN as usize) < 4 {
            SEEN_NAMES[SEEN as usize] = which;
        }
        SEEN += 1;
        SEEN_FLAGS |= flags;
        SEEN_PARAM = param;
        (SEEN < STOP_AFTER) as i32
    }
}
