//! The locale by name and by number, and dates and times as text.
//!
//! Two locales live here: en-US, which is the user's and the system's,
//! and the invariant one (the empty name, LCID 0x007F) that a runtime
//! asks for when it wants culture-independent text. Everything a
//! program can ask about a locale answers for those two and refuses the
//! documented way for any other - this system has no data for French,
//! and saying "fr-FR" is valid would only move the failure somewhere
//! harder to find.
//!
//! The behaviour follows Microsoft's documentation of each function and
//! of the format pictures, and where the documentation is silent or
//! disagrees with itself it follows what Windows 11 (build 26300)
//! answered when asked the same questions: `y` is the year without its
//! century and without a leading zero ("26", "9"), not "the last digit";
//! a picture together with `DATE_LONGDATE` or `LOCALE_NOUSEROVERRIDE`
//! is `ERROR_INVALID_FLAGS`; `DATE_MONTHDAY` is refused the same way;
//! the time flags apply to a picture the caller passed as much as to
//! the locale's own; the weekday a caller passes is ignored and the
//! right one used.
//!
//! These are the functions Unity's C runtime looks up by name at start
//! (`EnumSystemLocalesEx`, `GetDateFormatEx`, `GetTimeFormatEx`,
//! `IsValidLocaleName`, `LCIDToLocaleName`), their neighbours a runtime
//! probes alongside them, and the older LCID forms of the two
//! formatters, which share the engine.

use super::*;
use wanted_by_putty::{Civil, DAY_NAMES, MONTH_NAMES};
use wanted_by_unity::{locale_named, Locale};

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_FLAGS: u32 = 1004;

const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;
const LOCALE_ALLOW_NEUTRAL_NAMES: u32 = 0x0800_0000;

const LCID_US: u32 = 0x0409;
const LCID_INVARIANT: u32 = 0x007F;

/// How long a NUL-terminated wide string is, bounded.
unsafe fn wide_len(s: *const u16, most: usize) -> usize {
    if s.is_null() {
        return 0;
    }
    let mut n = 0;
    unsafe {
        while n < most && s.add(n).read_unaligned() != 0 {
            n += 1;
        }
    }
    n
}

/// A locale's name as Windows spells it.
fn name_of(locale: Locale) -> &'static str {
    match locale {
        Locale::UnitedStates => "en-US",
        Locale::Invariant => "",
    }
}

fn lcid_of(locale: Locale) -> u32 {
    match locale {
        Locale::UnitedStates => LCID_US,
        Locale::Invariant => LCID_INVARIANT,
    }
}

/// Which locale a number means. The user's, the system's, the custom
/// default and LOCALE_NEUTRAL all mean the user's here, as on Windows
/// (where `LCIDToLocaleName` gives "en-US" for each of 0x0400, 0x0800,
/// 0x0C00 and 0 on an en-US machine).
fn locale_numbered(lcid: u32) -> Option<Locale> {
    match lcid {
        0x0409 | 0x0400 | 0x0800 | 0x0C00 | 0x0000 => Some(Locale::UnitedStates),
        0x007F => Some(Locale::Invariant),
        _ => None,
    }
}

/// A short ASCII answer copied into a caller's wide buffer, the way the
/// name functions answer: the length with its NUL when it fits (or when
/// asked for the size with a zero count), `ERROR_INSUFFICIENT_BUFFER`
/// and zero when it does not.
unsafe fn answer_name(text: &str, into: *mut u16, room: i32) -> i32 {
    let needed = text.len() as i32 + 1;
    if room == 0 {
        return needed;
    }
    if room < needed {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe {
        for (i, b) in text.bytes().enumerate() {
            into.add(i).write_unaligned(b as u16);
        }
        into.add(text.len()).write_unaligned(0);
    }
    needed
}

// ---- names and numbers ----------------------------------------------

/// LOCALE_ENUMPROCEX's flags: where a locale comes from and what kind
/// it is. en-US and the invariant locale are both Windows' own,
/// specific (not language-only) locales - Windows 11 hands both to the
/// callback as `LOCALE_WINDOWS | LOCALE_SPECIFICDATA`.
const LOCALE_WINDOWS: u32 = 0x01;
const LOCALE_SUPPLEMENTAL: u32 = 0x02;
const LOCALE_ALTERNATE_SORTS: u32 = 0x04;
const LOCALE_NEUTRALDATA: u32 = 0x10;
const LOCALE_SPECIFICDATA: u32 = 0x20;

/// Every locale there is, in the order Windows enumerates them (by
/// name, so the invariant one's empty name comes first), with what a
/// filter has to include for it to be passed on. Windows 11 lists the
/// invariant locale for `LOCALE_NEUTRALDATA` but not for
/// `LOCALE_SPECIFICDATA`, and en-US the other way round; both for
/// `LOCALE_WINDOWS`. Neither is supplemental or an alternate sort.
const ENUMERATED: [(Locale, u32); 2] = [
    (Locale::Invariant, LOCALE_WINDOWS | LOCALE_NEUTRALDATA),
    (Locale::UnitedStates, LOCALE_WINDOWS | LOCALE_SPECIFICDATA),
];

/// Calls a program's function once per locale the filter takes, until
/// it says stop. Zero flags means all of them (`LOCALE_ALL`);
/// `LOCALE_REPLACEMENT` is something the callback can be told, not
/// something to ask for, and Windows refuses it as a filter.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumSystemLocalesEx(
    callback: usize, flags: u32, param: isize, reserved: *mut c_void,
) -> i32 {
    if callback == 0 || !reserved.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let valid = LOCALE_WINDOWS | LOCALE_SUPPLEMENTAL | LOCALE_ALTERNATE_SORTS
        | LOCALE_NEUTRALDATA | LOCALE_SPECIFICDATA;
    if flags & !valid != 0 {
        set_error(ERROR_INVALID_FLAGS);
        return 0;
    }
    let f: extern "win64" fn(*const u16, u32, isize) -> i32 =
        unsafe { core::mem::transmute(callback) };
    for (locale, wanted_by) in ENUMERATED {
        if flags != 0 && flags & wanted_by == 0 {
            continue;
        }
        // The callback's buffer is the program's to read but not to
        // keep, so a fresh copy each time.
        let mut name = [0u16; 8];
        for (i, b) in name_of(locale).bytes().enumerate() {
            name[i] = b as u16;
        }
        if f(name.as_ptr(), LOCALE_WINDOWS | LOCALE_SPECIFICDATA, param) == 0 {
            break;
        }
    }
    1
}

/// True for the names of the two locales here, in any case, with an
/// underscore or a hyphen. The "default" placeholders are not names of
/// a locale and Windows says false for them, and for no name at all.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn IsValidLocaleName(name: *const u16) -> i32 {
    unsafe {
        if name.is_null() {
            return 0;
        }
        if wide_len(name, 2) > 0 && name.read_unaligned() == b'!' as u16 {
            return 0;
        }
        locale_named(name).is_some() as i32
    }
}

/// A number's name. `LOCALE_ALLOW_NEUTRAL_NAMES` changes nothing for
/// these two - neither is language-only - and anything else in the
/// flags is refused, as Windows refuses it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LCIDToLocaleName(lcid: u32, into: *mut u16, room: i32, flags: u32) -> i32 {
    unsafe {
        if flags & !LOCALE_ALLOW_NEUTRAL_NAMES != 0 || room < 0 || (into.is_null() && room > 0) {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let Some(locale) = locale_numbered(lcid) else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        answer_name(name_of(locale), into, room)
    }
}

/// A name's number: 0x0409 for en-US and for the two "default"
/// spellings (no name, and "!x-sys-default-locale"), 0x007F for the
/// invariant locale's empty name, and zero with ERROR_INVALID_PARAMETER
/// for a locale this system does not have.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LocaleNameToLCID(name: *const u16, flags: u32) -> u32 {
    unsafe {
        if flags & !LOCALE_ALLOW_NEUTRAL_NAMES != 0 {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        match locale_named(name) {
            Some(locale) => lcid_of(locale),
            None => {
                set_error(ERROR_INVALID_PARAMETER);
                0
            }
        }
    }
}

/// "en-US". Too small a buffer, zero included, is
/// ERROR_INSUFFICIENT_BUFFER - this function has no "how big" form.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemDefaultLocaleName(into: *mut u16, room: i32) -> i32 {
    unsafe {
        if into.is_null() || room < 6 {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        answer_name("en-US", into, room)
    }
}

/// The closest locale this system has to the one named. Anything in
/// English ("en", "en-GB", "en-XA") is closest to en-US; the empty name
/// is the invariant locale; no name, or the system-default placeholder,
/// is the user's. A language with nothing here resolves to the empty
/// string, length one, with no error - which is what Windows answers
/// for a name it has nothing for ("xx", "zz-ZZ").
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ResolveLocaleName(name: *const u16, into: *mut u16, room: i32) -> i32 {
    unsafe {
        let answer = if name.is_null() {
            "en-US"
        } else {
            let n = wide_len(name, 85);
            let mut lower = [0u8; 85];
            let mut ascii = true;
            for i in 0..n {
                let c = name.add(i).read_unaligned();
                if c > 0x7F {
                    ascii = false;
                    break;
                }
                lower[i] = (c as u8).to_ascii_lowercase();
            }
            let text = &lower[..n];
            if !ascii {
                ""
            } else if text == b"!x-sys-default-locale" {
                "en-US"
            } else if text == b"en" || text.starts_with(b"en-") || text.starts_with(b"en_") {
                "en-US"
            } else {
                ""
            }
        };
        if room < 0 || (into.is_null() && room > 0) {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        answer_name(answer, into, room)
    }
}

/// NLSVERSIONINFOEX: its own size, then the version of the sort, the
/// Unicode repertoire's version, the locale's sort identifier and a
/// GUID for a custom sort. A caller may also pass the older twelve-byte
/// NLSVERSIONINFO, which ends after the repertoire's version - Windows
/// 11 fills that one too and refuses any other size.
///
/// The versions are this system's own, not Windows': sorting here is
/// by code point with case folded on request, and a program that keeps
/// an index sorted by `CompareStringEx` compares these numbers to know
/// whether it must sort again. The first version of that order is 1;
/// a change to it changes the number. No custom sorts, so no GUID.
const SORT_VERSION: u32 = 1;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNLSVersionEx(function: u32, name: *const u16, info: *mut u32) -> i32 {
    unsafe {
        const COMPARE_STRING: u32 = 1;
        if function != COMPARE_STRING {
            set_error(ERROR_INVALID_FLAGS);
            return 0;
        }
        if info.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let size = info.read_unaligned();
        if size != 32 && size != 12 {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        let Some(locale) = locale_named(name) else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        info.add(1).write_unaligned(SORT_VERSION);
        info.add(2).write_unaligned(SORT_VERSION);
        if size == 32 {
            info.add(3).write_unaligned(lcid_of(locale));
            for i in 4..8 {
                info.add(i).write_unaligned(0);
            }
        }
        1
    }
}

// ---- dates and times as text ------------------------------------------

/// What a locale says about dates and times. The names of days and
/// months and the AM/PM markers are English in both.
struct Pictures {
    short_date: &'static str,
    long_date: &'static str,
    year_month: &'static str,
    time: &'static str,
}

fn pictures(locale: Locale) -> Pictures {
    match locale {
        Locale::UnitedStates => Pictures {
            short_date: "M/d/yyyy",
            long_date: "dddd, MMMM d, yyyy",
            year_month: "MMMM yyyy",
            time: "h:mm:ss tt",
        },
        Locale::Invariant => Pictures {
            short_date: "MM/dd/yyyy",
            long_date: "dddd, dd MMMM yyyy",
            year_month: "yyyy MMMM",
            time: "HH:mm:ss",
        },
    }
}

/// The Gregorian calendar's era string (CAL_SERASTRING), in both.
const ERA: &str = "A.D.";

/// Where text goes: counted always, written only while it fits, so one
/// pass can say how much room a result needs and a second write it.
struct Out {
    into: *mut u16,
    room: usize,
    n: usize,
}

impl Out {
    fn put(&mut self, c: u16) {
        if self.n < self.room {
            unsafe { self.into.add(self.n).write_unaligned(c) };
        }
        self.n += 1;
    }

    fn text(&mut self, s: &str) {
        for b in s.bytes() {
            self.put(b as u16);
        }
    }

    fn number(&mut self, v: u32, width: usize) {
        let mut digits = [0u8; 10];
        let mut k = digits.len();
        let mut v = v;
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for _ in (digits.len() - k)..width {
            self.put(b'0' as u16);
        }
        for &d in &digits[k..] {
            self.put(d as u16);
        }
    }
}

/// One piece of a picture: an element (a run of one format letter), a
/// run of plain characters, or quoted text. Positions index the
/// picture; quoted text runs between its quotes.
#[derive(Clone, Copy)]
enum Piece {
    Element { letter: u16, count: usize },
    Plain { start: usize, end: usize },
    Quoted { start: usize, end: usize },
}

const MOST_PIECES: usize = 256;

/// Splits a picture into pieces. Format letters are `d M y g` for a
/// date and `h H m s t` for a time - case matters, so a time letter in
/// a date picture is plain text and the other way round, as on Windows.
/// Text between single quotes is literal, two quotes in a row are one
/// quote, and a quote never closed runs to the end. None when the
/// picture has more pieces than there is room to hold.
fn pieces(picture: &[u16], letters: &[u8], out: &mut [Piece; MOST_PIECES]) -> Option<usize> {
    let q = b'\'' as u16;
    let mut count = 0;
    let mut i = 0;
    while i < picture.len() {
        if count == MOST_PIECES {
            return None;
        }
        let c = picture[i];
        if c == q {
            if i + 1 < picture.len() && picture[i + 1] == q {
                // A quote, standing alone.
                out[count] = Piece::Quoted { start: i, end: i + 2 };
                count += 1;
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut j = start;
            while j < picture.len() {
                if picture[j] == q {
                    if j + 1 < picture.len() && picture[j + 1] == q {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            out[count] = Piece::Quoted { start, end: j };
            count += 1;
            i = j + 1;
            continue;
        }
        if c < 0x80 && letters.contains(&(c as u8)) {
            let mut run = 1;
            while i + run < picture.len() && picture[i + run] == c {
                run += 1;
            }
            out[count] = Piece::Element { letter: c, count: run };
            count += 1;
            i += run;
            continue;
        }
        let start = i;
        while i < picture.len()
            && picture[i] != q
            && !(picture[i] < 0x80 && letters.contains(&(picture[i] as u8)))
        {
            i += 1;
        }
        out[count] = Piece::Plain { start, end: i };
        count += 1;
    }
    Some(count)
}

/// Literal text out: quoted text with its doubled quotes made single.
fn literal(out: &mut Out, picture: &[u16], start: usize, end: usize, quoted: bool) {
    let q = b'\'' as u16;
    let mut i = start;
    while i < end {
        let c = picture[i];
        if quoted && c == q && i + 1 < end && picture[i + 1] == q {
            out.put(q);
            i += 2;
            continue;
        }
        out.put(c);
        i += 1;
    }
}

fn leap(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in(year: u32, month: u32) -> u32 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day of the week, Sunday 0, for a Gregorian date: days since
/// 1601-01-01, which was a Monday.
fn weekday_of(year: u32, month: u32, day: u32) -> usize {
    let y = year - 1601;
    let mut days = y * 365 + y / 4 - y / 100 + y / 400;
    for m in 1..month {
        days += days_in(year, m);
    }
    days += day - 1;
    ((days + 1) % 7) as usize
}

const LRM: u16 = 0x200E;
const RLM: u16 = 0x200F;

/// A date picture rendered. `mark` is the reading-order mark to put in
/// front of each element, or zero for none.
fn render_date(out: &mut Out, picture: &[u16], t: &Civil, mark: u16) -> bool {
    let mut list = [Piece::Plain { start: 0, end: 0 }; MOST_PIECES];
    let Some(count) = pieces(picture, b"dMyg", &mut list) else {
        return false;
    };
    let (year, month, day) = (t.year as u32, t.month as u32, t.day as u32);
    let weekday = weekday_of(year, month, day);
    for piece in &list[..count] {
        match *piece {
            Piece::Plain { start, end } => literal(out, picture, start, end, false),
            Piece::Quoted { start, end } => literal(out, picture, start, end, true),
            Piece::Element { letter, count } => {
                if mark != 0 {
                    out.put(mark);
                }
                match letter as u8 {
                    b'd' => match count {
                        1 | 2 => out.number(day, count),
                        3 => out.text(&DAY_NAMES[weekday][..3]),
                        _ => out.text(DAY_NAMES[weekday]),
                    },
                    b'M' => match count {
                        1 | 2 => out.number(month, count),
                        3 => out.text(&MONTH_NAMES[month as usize - 1][..3]),
                        _ => out.text(MONTH_NAMES[month as usize - 1]),
                    },
                    b'y' => match count {
                        1 => out.number(year % 100, 1),
                        2 => out.number(year % 100, 2),
                        _ => out.number(year, 4),
                    },
                    _ => out.text(ERA),
                }
            }
        }
    }
    true
}

const TIME_NOMINUTESORSECONDS: u32 = 1;
const TIME_NOSECONDS: u32 = 2;
const TIME_NOTIMEMARKER: u32 = 4;
const TIME_FORCE24HOURFORMAT: u32 = 8;

/// How much of a run of literal text survives the elements around it
/// being left out.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Keep {
    Nothing,
    QuotedOnly,
    All,
}

/// A time picture rendered, with the flags applied to it.
///
/// Left-out minutes and seconds take with them the separator before
/// them (":" in "h:mm:ss", where quoted text in it stays, so
/// "H 'h' mm 'm' ss" without seconds is "9 h 05m") and anything after
/// them up to the end; the separator after them stays when a kept
/// element follows (so "h:mm:ss tt" without seconds is "9:05 AM", and
/// "mm:ss tt" without minutes or seconds is " AM"). A left-out time
/// marker takes the whole of the text before it ("h 'o''clock' tt"
/// becomes "9"), or the text after it when it comes first ("tt h:mm"
/// becomes "9:05"). All as Windows 11 renders the same pictures.
fn render_time(out: &mut Out, picture: &[u16], t: &Civil, flags: u32) -> bool {
    let mut list = [Piece::Plain { start: 0, end: 0 }; MOST_PIECES];
    let Some(count) = pieces(picture, b"hHmst", &mut list) else {
        return false;
    };
    let left_out = |p: &Piece| -> bool {
        match *p {
            Piece::Element { letter, .. } => match letter as u8 {
                b'm' => flags & TIME_NOMINUTESORSECONDS != 0,
                b's' => flags & (TIME_NOMINUTESORSECONDS | TIME_NOSECONDS) != 0,
                b't' => flags & TIME_NOTIMEMARKER != 0,
                _ => false,
            },
            _ => false,
        }
    };
    let is_element = |p: &Piece| matches!(p, Piece::Element { .. });

    // How much of each literal piece is kept.
    let mut keep = [Keep::All; MOST_PIECES];
    let elements: usize = list[..count].iter().filter(|p| is_element(p)).count();
    let mut seen = 0usize;
    for i in 0..count {
        if !is_element(&list[i]) || !left_out(&list[i]) {
            if is_element(&list[i]) {
                seen += 1;
            }
            continue;
        }
        let marker = matches!(list[i], Piece::Element { letter, .. } if letter == b't' as u16);
        let first = seen == 0;
        let last = seen + 1 == elements;
        seen += 1;
        // The literal run before it, back to the previous element.
        let mut before = i;
        while before > 0 && !is_element(&list[before - 1]) {
            before -= 1;
        }
        let previous_left_out = before > 0 && left_out(&list[before - 1]);
        // And the run after it, up to the next element.
        let mut after = i + 1;
        while after < count && !is_element(&list[after]) {
            after += 1;
        }
        let mut lower = |range: core::ops::Range<usize>, to: Keep| {
            for k in range {
                if to < keep[k] {
                    keep[k] = to;
                }
            }
        };
        if marker {
            if first {
                lower(i + 1..after, Keep::Nothing);
            } else {
                lower(before..i, Keep::Nothing);
            }
        } else {
            lower(before..i, if previous_left_out { Keep::Nothing } else { Keep::QuotedOnly });
            if last {
                lower(i + 1..after, Keep::Nothing);
            }
        }
    }

    let hour12 = if t.hour % 12 == 0 { 12 } else { t.hour as u32 % 12 };
    let marker: &str = if t.hour < 12 { "AM" } else { "PM" };
    for i in 0..count {
        match list[i] {
            Piece::Plain { start, end } => {
                if keep[i] == Keep::All {
                    literal(out, picture, start, end, false);
                }
            }
            Piece::Quoted { start, end } => {
                if keep[i] != Keep::Nothing {
                    literal(out, picture, start, end, true);
                }
            }
            Piece::Element { letter, count } => {
                if left_out(&list[i]) {
                    continue;
                }
                // More than two of a letter is two.
                let width = count.min(2);
                match letter as u8 {
                    b'h' if flags & TIME_FORCE24HOURFORMAT != 0 => out.number(t.hour as u32, width),
                    b'h' => out.number(hour12, width),
                    b'H' => out.number(t.hour as u32, width),
                    b'm' => out.number(t.minute as u32, width),
                    b's' => out.number(t.second as u32, width),
                    _ => {
                        if count == 1 {
                            out.text(&marker[..1]);
                        } else {
                            out.text(marker);
                        }
                    }
                }
            }
        }
    }
    true
}

/// The local time now, which is universal time here.
fn now() -> Civil {
    let mut t = Civil { year: 0, month: 0, weekday: 0, day: 0, hour: 0, minute: 0, second: 0, millis: 0 };
    unsafe { wanted_by_putty::GetLocalTime(&mut t) };
    t
}

/// A picture, the caller's or the locale's, as a slice.
unsafe fn picture_from<'a>(format: *const u16, default: &str, room: &'a mut [u16; 64]) -> &'a [u16] {
    unsafe {
        if format.is_null() {
            for (i, b) in default.bytes().enumerate() {
                room[i] = b as u16;
            }
            return &room[..default.len()];
        }
        core::slice::from_raw_parts(format, wide_len(format, 1 << 16))
    }
}

/// Renders twice - once to measure, once to write - and answers the
/// way both formatters do: characters written with the NUL, the room
/// needed when asked with a count of zero, ERROR_INSUFFICIENT_BUFFER
/// when the room is short.
unsafe fn deliver(into: *mut u16, room: i32, render: &dyn Fn(&mut Out) -> bool) -> i32 {
    let mut measure = Out { into: core::ptr::null_mut(), room: 0, n: 0 };
    if !render(&mut measure) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let needed = measure.n + 1;
    if room == 0 {
        return needed as i32;
    }
    if (room as usize) < needed {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let mut write = Out { into, room: room as usize, n: 0 };
    render(&mut write);
    unsafe { into.add(write.n).write_unaligned(0) };
    needed as i32
}

const DATE_SHORTDATE: u32 = 0x01;
const DATE_LONGDATE: u32 = 0x02;
const DATE_USE_ALT_CALENDAR: u32 = 0x04;
const DATE_YEARMONTH: u32 = 0x08;
const DATE_LTRREADING: u32 = 0x10;
const DATE_RTLREADING: u32 = 0x20;
const DATE_AUTOLAYOUT: u32 = 0x40;

unsafe fn date_format(
    locale: Option<Locale>, flags: u32, date: *const Civil, format: *const u16,
    into: *mut u16, room: i32,
) -> i32 {
    unsafe {
        if room < 0 || (into.is_null() && room > 0) {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let valid = DATE_SHORTDATE | DATE_LONGDATE | DATE_USE_ALT_CALENDAR | DATE_YEARMONTH
            | DATE_LTRREADING | DATE_RTLREADING | DATE_AUTOLAYOUT
            | LOCALE_NOUSEROVERRIDE | LOCALE_USE_CP_ACP;
        let kinds = flags & (DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARMONTH);
        let reading = flags & (DATE_LTRREADING | DATE_RTLREADING | DATE_AUTOLAYOUT);
        if flags & !valid != 0
            || kinds.count_ones() > 1
            || reading.count_ones() > 1
            || (!format.is_null() && flags & (kinds | LOCALE_NOUSEROVERRIDE) != 0)
        {
            set_error(ERROR_INVALID_FLAGS);
            return 0;
        }
        let Some(locale) = locale else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        // The date: only year, month and day are read, and they must
        // be a real day no earlier than the FILETIME epoch.
        let t = if date.is_null() { now() } else { date.read_unaligned() };
        let (y, m, d) = (t.year as u32, t.month as u32, t.day as u32);
        if !(1601..=30827).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > days_in(y, m) {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let p = pictures(locale);
        let default = match kinds {
            DATE_LONGDATE => p.long_date,
            DATE_YEARMONTH => p.year_month,
            _ => p.short_date,
        };
        let mut room_for = [0u16; 64];
        let picture = picture_from(format, default, &mut room_for);
        // Both locales read left to right, so the automatic layout is
        // the left-to-right mark.
        let mark = if flags & (DATE_LTRREADING | DATE_AUTOLAYOUT) != 0 {
            LRM
        } else if flags & DATE_RTLREADING != 0 {
            RLM
        } else {
            0
        };
        deliver(into, room, &|out: &mut Out| render_date(out, picture, &t, mark))
    }
}

unsafe fn time_format(
    locale: Option<Locale>, flags: u32, time: *const Civil, format: *const u16,
    into: *mut u16, room: i32,
) -> i32 {
    unsafe {
        if room < 0 || (into.is_null() && room > 0) {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let valid = TIME_NOMINUTESORSECONDS | TIME_NOSECONDS | TIME_NOTIMEMARKER
            | TIME_FORCE24HOURFORMAT | LOCALE_NOUSEROVERRIDE | LOCALE_USE_CP_ACP;
        if flags & !valid != 0 || (!format.is_null() && flags & LOCALE_NOUSEROVERRIDE != 0) {
            set_error(ERROR_INVALID_FLAGS);
            return 0;
        }
        let Some(locale) = locale else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        // The time: the date fields are not read at all.
        let t = if time.is_null() { now() } else { time.read_unaligned() };
        if t.hour > 23 || t.minute > 59 || t.second > 59 || t.millis > 999 {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let mut room_for = [0u16; 64];
        let picture = picture_from(format, pictures(locale).time, &mut room_for);
        deliver(into, room, &|out: &mut Out| render_time(out, picture, &t, flags))
    }
}

/// `GetDateFormatEx`: a date as text for a locale named. The calendar
/// argument is reserved and must be null.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDateFormatEx(
    name: *const u16, flags: u32, date: *const Civil, format: *const u16,
    into: *mut u16, room: i32, calendar: *const u16,
) -> i32 {
    unsafe {
        if !calendar.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        date_format(locale_named(name), flags, date, format, into, room)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTimeFormatEx(
    name: *const u16, flags: u32, time: *const Civil, format: *const u16,
    into: *mut u16, room: i32,
) -> i32 {
    unsafe { time_format(locale_named(name), flags, time, format, into, room) }
}

/// The same, for a locale numbered.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDateFormatW(
    lcid: u32, flags: u32, date: *const Civil, format: *const u16, into: *mut u16, room: i32,
) -> i32 {
    unsafe { date_format(locale_numbered(lcid), flags, date, format, into, room) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTimeFormatW(
    lcid: u32, flags: u32, time: *const Civil, format: *const u16, into: *mut u16, room: i32,
) -> i32 {
    unsafe { time_format(locale_numbered(lcid), flags, time, format, into, room) }
}
