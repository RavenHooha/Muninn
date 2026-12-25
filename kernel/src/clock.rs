//! Wall-clock time, from the battery-backed clock on the motherboard.
//!
//! `time.rs` counts cycles, which answers "how long did that take" and
//! cannot answer "what is the date". A certificate says it is valid
//! between two dates and nothing else in the kernel knew what day it
//! was, so an expired certificate and a current one looked identical.
//! That is what this is for.
//!
//! The clock is read once at boot and then carried forward on the
//! timestamp counter, because reading it costs two port accesses per
//! field and the fields can change underneath a read. The hardware is
//! the one from 1984: an index register at 0x70, a data register at
//! 0x71, and values that may be packed as decimal digits in hex - 0x59
//! meaning fifty-nine - because that was cheaper in 1984 than a binary
//! counter. Which of the two it is, and whether the hour is 12 or 24
//! hour, is in a status register, so nothing here is assumed.
//!
//! What it does not do: time zones. The clock may be set to local time
//! or to UTC and nothing on the machine says which. Windows sets it to
//! local; most other systems set it to UTC. A certificate's validity is
//! measured in years, so being out by the width of a time zone cannot
//! change the answer, and pretending to know better would be a guess
//! dressed up as a fact.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::instructions::port::Port;

/// Seconds since 1970, as the clock read at boot.
static AT_BOOT: AtomicU64 = AtomicU64::new(0);
/// The same reading before a zone was applied, and whether one has been.
static AT_BOOT_RAW: AtomicU64 = AtomicU64::new(0);
static SHIFTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The cycle count when that reading was taken.
static CYCLES_AT_BOOT: AtomicU64 = AtomicU64::new(0);

/// One field out of the clock.
fn cmos(register: u8) -> u8 {
    let mut index: Port<u8> = Port::new(0x70);
    let mut data: Port<u8> = Port::new(0x71);
    unsafe {
        // The high bit of the index masks the non-maskable interrupt.
        // Leaving it set would mask it for good, so it is written clear.
        index.write(register & 0x7F);
        data.read()
    }
}

fn updating() -> bool {
    cmos(0x0A) & 0x80 != 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Reading {
    second: u8,
    minute: u8,
    hour: u8,
    day: u8,
    month: u8,
    year: u16,
}

fn once() -> Reading {
    Reading {
        second: cmos(0x00),
        minute: cmos(0x02),
        hour: cmos(0x04),
        day: cmos(0x07),
        month: cmos(0x08),
        year: cmos(0x09) as u16,
    }
}

fn from_decimal_digits(packed: u8) -> u8 {
    (packed & 0x0F) + ((packed >> 4) & 0x0F) * 10
}

/// Days from 1970-01-01 to the given date.
///
/// Howard Hinnant's civil-from-days, run backwards. The trick is to
/// treat March as the first month, which puts the leap day at the end of
/// the year where it does not disturb the month lengths, so they fall
/// out of one multiplication instead of a table.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

/// The reverse, for printing: year, month, day from a day number.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719468;
    let era = if days >= 0 { days } else { days - 146096 } / 146097;
    let day_of_era = days - era * 146097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524
        - day_of_era / 146096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = shifted_month + if shifted_month < 10 { 3 } else { -9 };
    (year + if month <= 2 { 1 } else { 0 }, month, day)
}

/// Reads the clock. Returns seconds since 1970, or None if it never
/// settled or said something impossible.
fn read() -> Option<u64> {
    let format = cmos(0x0B);
    let binary = format & 0x04 != 0;
    let twenty_four_hour = format & 0x02 != 0;

    // The fields update one at a time, so a read that straddles an
    // update can see 1:59:59 become 1:00:00 - an hour out. Reading until
    // two reads agree, with the update flag clear both times, is the
    // documented way around it.
    let mut settled = None;
    for _ in 0..1000 {
        if updating() {
            crate::time::spin_ms(1);
            continue;
        }
        let first = once();
        if updating() {
            continue;
        }
        let second = once();
        if first == second {
            settled = Some(first);
            break;
        }
    }
    let raw = settled?;

    let decode = |value: u8| if binary { value } else { from_decimal_digits(value) };

    // The hour needs care: in 12-hour format the high bit means PM, and
    // it has to come off before the digits are unpacked.
    let hour_raw = raw.hour;
    let afternoon = !twenty_four_hour && (hour_raw & 0x80 != 0);
    let mut hour = decode(hour_raw & 0x7F) as i64;
    if !twenty_four_hour {
        // Twelve is midnight or noon, which is hour zero or twelve.
        if hour == 12 {
            hour = 0;
        }
        if afternoon {
            hour += 12;
        }
    }

    let minute = decode(raw.minute) as i64;
    let second = decode(raw.second) as i64;
    let day = decode(raw.day) as i64;
    let month = decode(raw.month) as i64;
    let two_digit_year = decode(raw.year as u8) as i64;

    // The century register exists on most machines and is not
    // guaranteed; where it is absent it reads as zero or as rubbish.
    // Anything outside a plausible range is not believed, and a
    // two-digit year is resolved the way everything else does - 70 and
    // up is the twentieth century, below that the twenty-first. This
    // machine will be wrong about this in 2070 and so will everything
    // else written since 1999.
    let century_register = cmos(0x32);
    let century = if binary {
        century_register as i64
    } else {
        from_decimal_digits(century_register) as i64
    };
    let year = if (19..=21).contains(&century) {
        century * 100 + two_digit_year
    } else if two_digit_year >= 70 {
        1900 + two_digit_year
    } else {
        2000 + two_digit_year
    };

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
        || !(1980..=2200).contains(&year)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some((days * 86400 + hour * 3600 + minute * 60 + second) as u64)
}

/// Reads the clock once and remembers it against the cycle counter.
pub fn start() {
    if let Some(now) = read() {
        CYCLES_AT_BOOT.store(crate::time::cycles(), Ordering::SeqCst);
        AT_BOOT.store(now, Ordering::SeqCst);
        AT_BOOT_RAW.store(now, Ordering::SeqCst);
    }
}

/// What `SYS_WALLCLOCK` hands a program: 0, the clock at boot (seconds
/// since 1970, 0 for none); 1, the cycle counter when it was read.
pub fn at_boot(which: u64) -> u64 {
    match which {
        0 => AT_BOOT.load(Ordering::SeqCst),
        1 => CYCLES_AT_BOOT.load(Ordering::SeqCst),
        _ => 0,
    }
}

/// The clock as read at boot, before any zone was applied: what the
/// hardware holds, which on a machine Windows set up is local time.
pub fn at_boot_raw() -> Option<u64> {
    match AT_BOOT_RAW.load(Ordering::SeqCst) {
        0 => None,
        t => Some(t),
    }
}

/// Moves the boot reading by `seconds` - the zone's offset to UTC, once,
/// from `timezone::settle`. A second call changes nothing.
pub fn shift(seconds: i64) {
    let raw = AT_BOOT_RAW.load(Ordering::SeqCst);
    if raw == 0 || SHIFTED.swap(true, Ordering::SeqCst) {
        return;
    }
    AT_BOOT.store((raw as i64 + seconds).max(1) as u64, Ordering::SeqCst);
}

/// The civil year of a count of seconds since 1970.
pub fn year_of(seconds: i64) -> i64 {
    let days = seconds.div_euclid(86400);
    let mut year = 1970 + days / 366;
    while days_from_civil(year + 1, 1, 1) <= days {
        year += 1;
    }
    while days_from_civil(year, 1, 1) > days {
        year -= 1;
    }
    year
}

/// Seconds since 1970, or None if the clock could not be read at boot.
pub fn now() -> Option<u64> {
    let base = AT_BOOT.load(Ordering::SeqCst);
    if base == 0 {
        return None;
    }
    let since = crate::time::cycles().wrapping_sub(CYCLES_AT_BOOT.load(Ordering::SeqCst));
    let hz = crate::time::hz();
    if hz == 0 {
        return Some(base);
    }
    Some(base + since / hz)
}

/// The date as text, for printing. "unknown" if there is no clock.
pub fn stamp() -> alloc::string::String {
    let Some(now) = now() else {
        return alloc::string::String::from("unknown");
    };
    if SHIFTED.load(Ordering::SeqCst) {
        alloc::format!("{} UTC", text(now))
    } else {
        alloc::format!("{} (the hardware clock; its zone unknown)", text(now))
    }
}

/// A unix time as a date, to the second.
pub fn text(seconds: u64) -> alloc::string::String {
    let days = (seconds / 86400) as i64;
    let rest = seconds % 86400;
    let (year, month, day) = civil_from_days(days);
    alloc::format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year, month, day, rest / 3600, (rest / 60) % 60, rest % 60
    )
}

/// Checks the day arithmetic against dates whose answers are known.
pub fn arithmetic_agrees() -> bool {
    let cases: [(i64, i64, i64, i64); 6] = [
        (1970, 1, 1, 0),
        (1970, 1, 2, 1),
        (2000, 3, 1, 11017),
        (2001, 9, 9, 11574), // the day the second counter passed a billion
        (2024, 2, 29, 19782),
        (2026, 12, 16, 20803),
    ];
    for (year, month, day, expected) in cases {
        if days_from_civil(year, month, day) != expected {
            return false;
        }
        if civil_from_days(expected) != (year, month, day) {
            return false;
        }
    }
    // And that a second counter known to the world maps to the right
    // moment: 1_000_000_000 was 2001-09-09 01:46:40.
    text(1_000_000_000) == "2001-09-09 01:46:40"
}
