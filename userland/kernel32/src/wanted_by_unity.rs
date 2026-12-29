//! What a Unity player asks kernel32 for that was not here.
//!
//! Read off the import tables of Monsters & Memories' `UnityPlayer.dll`
//! and the `DSTORAGE.dll` beside it, plus the names it looks up with
//! `GetProcAddress` at start (`FlsGetValue2`, `GetTempPath2W`,
//! `RtlGetVersion` and friends). The first call to any one of these was
//! a trap that ended the game.
//!
//! The ones Unity's startup depends on do the real thing, to Microsoft's
//! documentation: time conversion both ways and into a zone, version
//! comparison against the Windows this system answers as (10.0.19045,
//! the same `GetVersionExA` has always given), the locale by name,
//! lock-free lists laid out the way Windows lays them out, one-time
//! initialisation, processor topology, file copy and replace, and stack
//! back-traces. The ones it only probes answer with the documented
//! refusal - a power status of "unknown", a console it is already
//! attached to, a snapshot handle that cannot be valid because no
//! snapshot can be made - never a success for something that did not
//! happen. The waitable timers and named-object opens are in sync.rs
//! with the other things a program waits on.

use super::*;

const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_HANDLE_EOF: u32 = 38;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_IO_INCOMPLETE: u32 = 996;
const ERROR_OLD_WIN_VERSION: u32 = 1150;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_UNABLE_TO_REMOVE_REPLACED: u32 = 1175;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT: u32 = 1176;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: u32 = 1177;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// How long a NUL-terminated wide string is, bounded so a missing
/// terminator cannot run off forever.
pub(super) unsafe fn wlen(s: *const u16, most: usize) -> usize {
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

/// A wide answer copied out the way the "how much room" functions do:
/// characters written without the NUL, or the room needed with it when
/// there is not enough.
pub(super) unsafe fn give_wide(text: &[u16], into: *mut u16, room: u32) -> u32 {
    let n = text.len() as u32;
    if into.is_null() || room <= n {
        return n + 1;
    }
    unsafe {
        for (i, &c) in text.iter().enumerate() {
            into.add(i).write_unaligned(c);
        }
        into.add(n as usize).write_unaligned(0);
    }
    n
}

fn ascii_wide<const N: usize>(text: &[u8; N]) -> [u16; N] {
    let mut out = [0u16; N];
    for (i, &b) in text.iter().enumerate() {
        out[i] = b as u16;
    }
    out
}

// ---- time ---------------------------------------------------------------

const TICKS_PER_DAY: u64 = 864_000_000_000;

/// SYSTEMTIME, which is `wanted_by_putty::Civil` under its Windows name.
use wanted_by_putty::Civil;

fn leap(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap(year) { 29 } else { 28 },
        _ => 0,
    }
}

/// Days from 1601-01-01 to a date, by the era arithmetic `civil_of`
/// runs the other way: exact for every proleptic Gregorian date.
fn days_since_1601(year: u32, month: u32, day: u32) -> u64 {
    let y = if month <= 2 { year as i64 - 1 } else { year as i64 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_1970 = era * 146_097 + doe as i64 - 719_468;
    (days_since_1970 + 134_774) as u64
}

/// A SYSTEMTIME as a FILETIME, or None if any field is out of range -
/// the day of the week is ignored, as Windows ignores it.
pub(super) fn filetime_of(t: &Civil) -> Option<u64> {
    let (y, mo, d) = (t.year as u32, t.month as u32, t.day as u32);
    if !(1601..=30827).contains(&y) || !(1..=12).contains(&mo) || d == 0
        || d > days_in_month(y, mo) || t.hour > 23 || t.minute > 59 || t.second > 59
        || t.millis > 999
    {
        return None;
    }
    let days = days_since_1601(y, mo, d);
    let seconds = t.hour as u64 * 3600 + t.minute as u64 * 60 + t.second as u64;
    Some(days * TICKS_PER_DAY + seconds * 10_000_000 + t.millis as u64 * 10_000)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemTimeToFileTime(time: *const Civil, out: *mut u64) -> i32 {
    unsafe {
        if time.is_null() || out.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        match filetime_of(&time.read_unaligned()) {
            Some(ft) => {
                out.write_unaligned(ft);
                1
            }
            None => {
                set_error(ERROR_INVALID_PARAMETER);
                0
            }
        }
    }
}

/// Universal time, as fields. The same clock `GetSystemTimeAsFileTime`
/// reads, so the two never disagree.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemTime(into: *mut Civil) {
    if into.is_null() {
        return;
    }
    let mut now = 0u64;
    GetSystemTimeAsFileTime(&mut now);
    unsafe { into.write_unaligned(wanted_by_putty::civil_of(now)) };
}

/// TIME_ZONE_INFORMATION's offsets: the bias, then each half's name,
/// transition date and extra bias.
const TZ_BIAS: usize = 0;
const TZ_STANDARD_DATE: usize = 68;
const TZ_STANDARD_BIAS: usize = 84;
const TZ_DAYLIGHT_DATE: usize = 152;
const TZ_DAYLIGHT_BIAS: usize = 168;

unsafe fn tz_i32(tz: *const u8, at: usize) -> i32 {
    unsafe { (tz.add(at) as *const i32).read_unaligned() }
}

unsafe fn tz_date(tz: *const u8, at: usize) -> Civil {
    unsafe { (tz.add(at) as *const Civil).read_unaligned() }
}

/// When a zone's transition happens in a given year, as a FILETIME in
/// the clock the rule is written in. A rule with no year is the
/// "day-in-month" form: the `day`th `weekday` of the month (5 meaning
/// the last), at the given hour; one with a year is that date exactly.
fn transition(rule: &Civil, year: u32) -> Option<u64> {
    let month = rule.month as u32;
    if !(1..=12).contains(&month) {
        return None;
    }
    let day = if rule.year != 0 {
        rule.day as u32
    } else {
        let first = days_since_1601(year, month, 1);
        // 1601-01-01 was a Monday; Sunday is 0.
        let first_weekday = ((first + 1) % 7) as u32;
        let mut d = 1 + (rule.weekday as u32 + 7 - first_weekday) % 7;
        d += 7 * (rule.day as u32).saturating_sub(1);
        while d > days_in_month(year, month) {
            d -= 7;
        }
        d
    };
    let t = Civil {
        year: year as u16,
        month: month as u16,
        weekday: 0,
        day: day as u16,
        hour: rule.hour,
        minute: rule.minute,
        second: rule.second,
        millis: rule.millis,
    };
    filetime_of(&t)
}

/// Universal time to a zone's local time, daylight saving included when
/// the zone has it. With no zone given, the system's - which is UTC
/// here, as `GetTimeZoneInformation` says, so the time comes back as it
/// went in.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SystemTimeToTzSpecificLocalTime(
    zone: *const u8, universal: *const Civil, local: *mut Civil,
) -> i32 {
    unsafe {
        if universal.is_null() || local.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let Some(utc) = filetime_of(&universal.read_unaligned()) else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let mut system = [0u8; 172];
        let tz = if zone.is_null() {
            wanted_by_putty::GetTimeZoneInformation(system.as_mut_ptr());
            system.as_ptr()
        } else {
            zone
        };
        let mut bias = tz_i32(tz, TZ_BIAS) as i64;
        let standard = tz_date(tz, TZ_STANDARD_DATE);
        let daylight = tz_date(tz, TZ_DAYLIGHT_DATE);
        if standard.month != 0 && daylight.month != 0 {
            let year = universal.read_unaligned().year as u32;
            let minute = 600_000_000i64;
            let dst_bias = tz_i32(tz, TZ_DAYLIGHT_BIAS) as i64;
            let std_bias = tz_i32(tz, TZ_STANDARD_BIAS) as i64;
            // Daylight time starts at a moment written in standard local
            // time and ends at one written in daylight local time; both
            // turned into universal time to compare with the one given.
            let starts = transition(&daylight, year).map(|t| t as i64 + (bias + std_bias) * minute);
            let ends = transition(&standard, year).map(|t| t as i64 + (bias + dst_bias) * minute);
            let in_daylight = match (starts, ends) {
                (Some(s), Some(e)) => {
                    let t = utc as i64;
                    if s < e { t >= s && t < e } else { !(t >= e && t < s) }
                }
                _ => false,
            };
            bias += if in_daylight { dst_bias } else { std_bias };
        } else {
            bias += tz_i32(tz, TZ_STANDARD_BIAS) as i64;
        }
        let local_ft = utc as i64 - bias * 600_000_000;
        if local_ft < 0 {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        local.write_unaligned(wanted_by_putty::civil_of(local_ft as u64));
        1
    }
}

/// The other way: a zone's local time to universal. A local time in the
/// hour that daylight time skips or repeats is taken as standard time in
/// the first case and daylight time in the second, which is where the
/// comparisons below leave it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn TzSpecificLocalTimeToSystemTime(
    zone: *const u8, local: *const Civil, universal: *mut Civil,
) -> i32 {
    unsafe {
        let given = if local.is_null() || universal.is_null() { None } else { filetime_of(&local.read_unaligned()) };
        let Some(at) = given else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let mut system = [0u8; 172];
        let tz = if zone.is_null() {
            wanted_by_putty::GetTimeZoneInformation(system.as_mut_ptr());
            system.as_ptr()
        } else {
            zone
        };
        let standard = tz_date(tz, TZ_STANDARD_DATE);
        let daylight = tz_date(tz, TZ_DAYLIGHT_DATE);
        let (dst_bias, std_bias) = (tz_i32(tz, TZ_DAYLIGHT_BIAS) as i64, tz_i32(tz, TZ_STANDARD_BIAS) as i64);
        let mut in_daylight = false;
        if standard.month != 0 && daylight.month != 0 {
            // Each change is written in the clock it changes from: daylight
            // time begins at a standard time, and the first moment of it
            // the clock shows is later by the difference.
            let year = local.read_unaligned().year as u32;
            let jump = (std_bias - dst_bias) * 600_000_000;
            if let (Some(s), Some(e)) = (transition(&daylight, year), transition(&standard, year)) {
                let (s, e, t) = (s as i64 + jump, e as i64, at as i64);
                in_daylight = if s < e { t >= s && t < e } else { !(t >= e && t < s) };
            }
        }
        let bias = tz_i32(tz, TZ_BIAS) as i64 + if in_daylight { dst_bias } else { std_bias };
        universal.write_unaligned(wanted_by_putty::civil_of((at as i64 + bias * 600_000_000) as u64));
        1
    }
}

// ---- versions -------------------------------------------------------------
//
// One Windows, answered the same way everywhere: 10.0, build 19045, an
// NT workstation with no service pack. `GetVersionExA` has said so since
// busybox; these say the same, so a program that asks two ways gets one
// answer.

const OS_MAJOR: u32 = 10;
const OS_MINOR: u32 = 0;
const OS_BUILD: u32 = 19045;
const VER_PLATFORM_WIN32_NT: u32 = 2;
const VER_NT_WORKSTATION: u8 = 1;
/// VER_SUITE_SINGLEUSERTS, which every desktop Windows reports.
const OS_SUITE: u16 = 0x0100;

/// Fills an OSVERSIONINFO(EX)W whose size field says which it is.
unsafe fn fill_version_w(info: *mut u8) -> bool {
    unsafe {
        let size = (info as *const u32).read_unaligned();
        if size != 276 && size != 284 {
            return false;
        }
        (info.add(4) as *mut u32).write_unaligned(OS_MAJOR);
        (info.add(8) as *mut u32).write_unaligned(OS_MINOR);
        (info.add(12) as *mut u32).write_unaligned(OS_BUILD);
        (info.add(16) as *mut u32).write_unaligned(VER_PLATFORM_WIN32_NT);
        (info.add(20) as *mut u16).write_unaligned(0);
        if size == 284 {
            (info.add(276) as *mut u16).write_unaligned(0);
            (info.add(278) as *mut u16).write_unaligned(0);
            (info.add(280) as *mut u16).write_unaligned(OS_SUITE);
            info.add(282).write(VER_NT_WORKSTATION);
            info.add(283).write(0);
        }
        true
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetVersionExW(info: *mut u8) -> i32 {
    if info.is_null() || !unsafe { fill_version_w(info) } {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    1
}

/// ntdll's version call, which a program reaches with `GetProcAddress`
/// precisely because it is not shimmed by compatibility modes. The same
/// answer: there is no compatibility mode here to bypass.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlGetVersion(info: *mut u8) -> i32 {
    if info.is_null() || !unsafe { fill_version_w(info) } {
        return 0xC000_000Du32 as i32; // STATUS_INVALID_PARAMETER
    }
    0
}

/// The device family a Windows 10 program can ask for: the desktop
/// family (3), at version 10.0.19045.0 packed as four 16-bit fields,
/// with the form unknown (0) - which is what a desktop that does not
/// know whether it is a laptop says.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlGetDeviceFamilyInfoEnum(
    version: *mut u64, family: *mut u32, form: *mut u32,
) {
    unsafe {
        if !version.is_null() {
            version.write_unaligned(((OS_MAJOR as u64) << 48) | ((OS_MINOR as u64) << 32)
                | ((OS_BUILD as u64) << 16));
        }
        if !family.is_null() {
            family.write_unaligned(3);
        }
        if !form.is_null() {
            form.write_unaligned(0);
        }
    }
}

const VER_MINORVERSION: u32 = 0x01;
const VER_MAJORVERSION: u32 = 0x02;
const VER_BUILDNUMBER: u32 = 0x04;
const VER_PLATFORMID: u32 = 0x08;
const VER_SERVICEPACKMINOR: u32 = 0x10;
const VER_SERVICEPACKMAJOR: u32 = 0x20;
const VER_SUITENAME: u32 = 0x40;
const VER_PRODUCT_TYPE: u32 = 0x80;

const VER_EQUAL: u8 = 1;
const VER_GREATER: u8 = 2;
const VER_GREATER_EQUAL: u8 = 3;
const VER_LESS: u8 = 4;
const VER_LESS_EQUAL: u8 = 5;
const VER_AND: u8 = 6;
const VER_OR: u8 = 7;

/// Each type bit owns three bits of the mask, in bit order: the minor
/// version the lowest three, the product type bits 21 to 23.
fn condition(mask: u64, type_bit: u32) -> u8 {
    ((mask >> (3 * type_bit.trailing_zeros())) & 7) as u8
}

#[unsafe(no_mangle)]
pub extern "win64" fn VerSetConditionMask(mask: u64, type_mask: u32, cond: u8) -> u64 {
    if cond == 0 {
        return mask;
    }
    let mut out = mask;
    for bit in 0..8 {
        if type_mask & (1 << bit) != 0 {
            out &= !(7u64 << (3 * bit));
            out |= ((cond & 7) as u64) << (3 * bit);
        }
    }
    out
}

fn compare(system: u32, wanted: u32, cond: u8) -> bool {
    match cond {
        VER_EQUAL => system == wanted,
        VER_GREATER => system > wanted,
        VER_GREATER_EQUAL => system >= wanted,
        VER_LESS => system < wanted,
        VER_LESS_EQUAL => system <= wanted,
        _ => false,
    }
}

/// None for a malformed request, otherwise whether this system matches.
///
/// Major version, minor version and the two service-pack numbers are
/// one version number read left to right, as Windows compares them:
/// asking for "10.0 or later" of a 10.0 system is true, and so is "6.3
/// or later", though 0 is less than 3 - the minor number only matters
/// when the majors are equal. The build, the platform, the suite and the
/// product type are compared on their own.
unsafe fn verify_version(info: *const u8, type_mask: u32, mask: u64) -> Option<bool> {
    if type_mask == 0 || info.is_null() {
        return None;
    }
    for bit in 0..8 {
        if type_mask & (1 << bit) != 0 && condition(mask, 1 << bit) == 0 {
            return None;
        }
    }
    let field32 = |at: usize| unsafe { (info.add(at) as *const u32).read_unaligned() };
    let field16 = |at: usize| unsafe { (info.add(at) as *const u16).read_unaligned() as u32 };

    // The version, left to right.
    let parts = [
        (VER_MAJORVERSION, field32(4), OS_MAJOR),
        (VER_MINORVERSION, field32(8), OS_MINOR),
        (VER_SERVICEPACKMAJOR, field16(276), 0),
        (VER_SERVICEPACKMINOR, field16(278), 0),
    ];
    let present: [bool; 4] = core::array::from_fn(|i| type_mask & parts[i].0 != 0);
    let last = (0..4).rev().find(|&i| present[i]);
    if let Some(last) = last {
        let mut verdict = None;
        for i in 0..4 {
            if !present[i] {
                continue;
            }
            let (bit, wanted, system) = parts[i];
            let cond = condition(mask, bit);
            if cond == VER_EQUAL {
                if system != wanted {
                    verdict = Some(false);
                    break;
                }
                continue;
            }
            if !matches!(cond, VER_GREATER | VER_GREATER_EQUAL | VER_LESS | VER_LESS_EQUAL) {
                return None;
            }
            if system != wanted {
                verdict = Some(compare(system, wanted, cond));
                break;
            }
            if i == last {
                verdict = Some(matches!(cond, VER_GREATER_EQUAL | VER_LESS_EQUAL));
            }
        }
        if verdict == Some(false) {
            return Some(false);
        }
    }

    if type_mask & VER_BUILDNUMBER != 0
        && !compare(OS_BUILD, field32(12), condition(mask, VER_BUILDNUMBER))
    {
        return Some(false);
    }
    if type_mask & VER_PLATFORMID != 0
        && !compare(VER_PLATFORM_WIN32_NT, field32(16), condition(mask, VER_PLATFORMID))
    {
        return Some(false);
    }
    if type_mask & VER_PRODUCT_TYPE != 0 {
        let wanted = unsafe { info.add(282).read() } as u32;
        if !compare(VER_NT_WORKSTATION as u32, wanted, condition(mask, VER_PRODUCT_TYPE)) {
            return Some(false);
        }
    }
    if type_mask & VER_SUITENAME != 0 {
        let wanted = field16(280);
        let ours = OS_SUITE as u32;
        let ok = match condition(mask, VER_SUITENAME) {
            VER_AND => ours & wanted == wanted,
            VER_OR => wanted == 0 || ours & wanted != 0,
            _ => return None,
        };
        if !ok {
            return Some(false);
        }
    }
    Some(true)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VerifyVersionInfoW(info: *const u8, type_mask: u32, mask: u64) -> i32 {
    match unsafe { verify_version(info, type_mask, mask) } {
        Some(true) => 1,
        Some(false) => {
            set_error(ERROR_OLD_WIN_VERSION);
            0
        }
        None => {
            set_error(ERROR_BAD_ARGUMENTS);
            0
        }
    }
}

/// The ntdll spelling: STATUS_SUCCESS, STATUS_REVISION_MISMATCH when it
/// does not match, STATUS_INVALID_PARAMETER when the request is wrong.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlVerifyVersionInfo(info: *const u8, type_mask: u32, mask: u64) -> i32 {
    match unsafe { verify_version(info, type_mask, mask) } {
        Some(true) => 0,
        Some(false) => 0xC000_0059u32 as i32,
        None => 0xC000_000Du32 as i32,
    }
}

// ---- the locale, by name --------------------------------------------------
//
// One locale, en-US, which is what `GetUserDefaultLCID` has always said,
// and the invariant one, which a program asks for by the empty name when
// it wants culture-independent formatting.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Locale {
    UnitedStates,
    Invariant,
}

/// Which locale a name means: null and the two "default" spellings are
/// the user's (en-US), the empty string the invariant one. Anything else
/// is a locale this system has no data for. Case does not matter, and
/// neither does an underscore for the hyphen - Windows takes "en_US"
/// for "en-US" (checked on Windows 11, where `IsValidLocaleName` and
/// `LocaleNameToLCID` both accept it).
pub(super) unsafe fn locale_named(name: *const u16) -> Option<Locale> {
    if name.is_null() {
        return Some(Locale::UnitedStates);
    }
    let n = unsafe { wlen(name, 85) };
    if n == 0 {
        return Some(Locale::Invariant);
    }
    let mut lower = [0u8; 85];
    for i in 0..n {
        let c = unsafe { name.add(i).read_unaligned() };
        if c > 0x7F {
            return None;
        }
        lower[i] = match c as u8 {
            b'_' => b'-',
            b => b.to_ascii_lowercase(),
        };
    }
    match &lower[..n] {
        b"en-us" | b"!x-sys-default-locale" => Some(Locale::UnitedStates),
        _ => None,
    }
}

/// Where the invariant locale says something different from en-US.
fn invariant_text(lctype: u32) -> Option<&'static str> {
    Some(match lctype & 0xFFFF {
        0x0001 => "007f",                // LOCALE_ILANGUAGE
        0x0002 => "Invariant Language (Invariant Country)",
        0x0003 => "IVL",
        0x0004 => "Invariant Language",
        0x0005 => "IV",
        0x0006 => "Invariant Country",
        0x0007 => "IVC",
        0x0014 => "\u{a4}",              // LOCALE_SCURRENCY
        0x0015 => "XDR",
        0x001F => "MM/dd/yyyy",          // LOCALE_SSHORTDATE
        0x0020 => "dddd, dd MMMM yyyy",  // LOCALE_SLONGDATE
        0x0059 => "iv",
        0x005A => "IV",
        0x005C => "",                    // LOCALE_SNAME
        0x1001 => "Invariant Language",
        0x1002 => "Invariant Country",
        0x1003 => "HH:mm:ss",            // LOCALE_STIMEFORMAT
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLocaleInfoEx(name: *const u16, lctype: u32, into: *mut u16, room: i32) -> i32 {
    unsafe {
        let Some(locale) = locale_named(name) else {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
        if let (Locale::Invariant, Some(text)) = (&locale, invariant_text(lctype)) {
            if lctype & LOCALE_RETURN_NUMBER != 0 {
                if into.is_null() || room == 0 {
                    return 2;
                }
                if room < 2 {
                    set_error(ERROR_INSUFFICIENT_BUFFER);
                    return 0;
                }
                let v = text.bytes().filter(|b| b.is_ascii_hexdigit())
                    .fold(0u32, |n, b| n * 16 + (b as char).to_digit(16).unwrap_or(0));
                (into as *mut u32).write_unaligned(v);
                return 2;
            }
            let mut wide = [0u16; 48];
            let mut n = 0;
            for c in text.chars() {
                wide[n] = c as u16;
                n += 1;
            }
            if into.is_null() || room == 0 {
                return n as i32 + 1;
            }
            if room as usize <= n {
                set_error(ERROR_INSUFFICIENT_BUFFER);
                return 0;
            }
            give_wide(&wide[..n], into, room as u32);
            return n as i32 + 1;
        }
        wanted_by_putty::GetLocaleInfoW(0x0409, lctype, into, room)
    }
}

/// "en-US", the user's locale.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetUserDefaultLocaleName(into: *mut u16, room: i32) -> i32 {
    let name = ascii_wide(b"en-US");
    if into.is_null() || room < name.len() as i32 + 1 {
        set_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe { give_wide(&name, into, room as u32) };
    name.len() as i32 + 1
}

/// `CompareStringW` with the locale named rather than numbered. The
/// linguistic case flag folds case the same way the ordinary one does,
/// because the one locale here sorts by code point.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CompareStringEx(
    name: *const u16, flags: u32, a: *const u16, a_len: i32, b: *const u16, b_len: i32,
    _version: *mut c_void, _reserved: *mut c_void, _param: isize,
) -> i32 {
    unsafe {
        if locale_named(name).is_none() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        const LINGUISTIC_IGNORECASE: u32 = 0x10;
        let fold = if flags & LINGUISTIC_IGNORECASE != 0 { flags | 1 } else { flags };
        convert::CompareStringW(0x0409, fold, a, a_len, b, b_len)
    }
}

// ---- lock-free lists --------------------------------------------------------
//
// SLIST_HEADER on x64 is sixteen bytes, as Windows lays it out and as a
// program may read directly: the low word is a 16-bit depth and a 48-bit
// sequence number, the high word the first entry's address shifted right
// four (entries are sixteen-byte aligned, so nothing is lost) in its top
// sixty bits. Every change is one `cmpxchg16b` of the whole header, and
// the sequence number moves on every change, so an entry popped and
// pushed back between another thread's read and its exchange still makes
// that exchange fail - the ABA problem the sequence number is there for.

/// Compares the 16 bytes at `at` with `old` and, if they match, writes
/// `new`. Returns what was there.
#[inline(always)]
unsafe fn cas16(at: *mut u64, old: (u64, u64), new: (u64, u64)) -> (u64, u64, bool) {
    let lo: u64;
    let hi: u64;
    let ok: u8;
    unsafe {
        core::arch::asm!(
            // rbx is the compiler's, so the new low word goes in through
            // another register and is swapped in and back around the
            // instruction.
            "xchg {new_lo}, rbx",
            "lock cmpxchg16b [{at}]",
            "sete {ok}",
            "mov rbx, {new_lo}",
            at = in(reg) at,
            new_lo = inout(reg) new.0 => _,
            ok = out(reg_byte) ok,
            in("rcx") new.1,
            inout("rax") old.0 => lo,
            inout("rdx") old.1 => hi,
        );
    }
    (lo, hi, ok != 0)
}

unsafe fn read16(at: *const u64) -> (u64, u64) {
    unsafe {
        let lo = core::ptr::read_volatile(at);
        let hi = core::ptr::read_volatile(at.add(1));
        (lo, hi)
    }
}

fn first_of(hi: u64) -> *mut u64 {
    ((hi >> 4) << 4) as *mut u64
}

fn header(depth: u64, sequence: u64, first: *mut u64) -> (u64, u64) {
    ((depth & 0xFFFF) | ((sequence & 0xFFFF_FFFF_FFFF) << 16), first as u64 & !0xF)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InterlockedPushEntrySList(head: *mut u64, entry: *mut u64) -> *mut u64 {
    unsafe {
        let mut cur = read16(head);
        loop {
            let first = first_of(cur.1);
            entry.write_volatile(first as u64);
            let depth = cur.0 & 0xFFFF;
            let seq = cur.0 >> 16;
            let new = header(depth + 1, seq + 1, entry);
            let (lo, hi, ok) = cas16(head, cur, new);
            if ok {
                return first;
            }
            cur = (lo, hi);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InterlockedPopEntrySList(head: *mut u64) -> *mut u64 {
    unsafe {
        let mut cur = read16(head);
        loop {
            let first = first_of(cur.1);
            if first.is_null() {
                return core::ptr::null_mut();
            }
            // Read before the exchange; if another thread popped and
            // freed it meanwhile, the sequence number has moved and the
            // exchange below fails, so the stale value is never used.
            let next = first.read_volatile() as *mut u64;
            let depth = cur.0 & 0xFFFF;
            let seq = cur.0 >> 16;
            let new = header(depth.saturating_sub(1), seq + 1, next);
            let (lo, hi, ok) = cas16(head, cur, new);
            if ok {
                return first;
            }
            cur = (lo, hi);
        }
    }
}

/// Takes the whole list at once, leaving it empty, and hands back its
/// first entry - the rest still linked behind it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InterlockedFlushSList(head: *mut u64) -> *mut u64 {
    unsafe {
        let mut cur = read16(head);
        loop {
            let first = first_of(cur.1);
            if first.is_null() {
                return core::ptr::null_mut();
            }
            let seq = cur.0 >> 16;
            let new = header(0, seq + 1, core::ptr::null_mut());
            let (lo, hi, ok) = cas16(head, cur, new);
            if ok {
                return first;
            }
            cur = (lo, hi);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryDepthSList(head: *const u64) -> u16 {
    unsafe { (core::ptr::read_volatile(head) & 0xFFFF) as u16 }
}

// ---- one-time initialisation ------------------------------------------------
//
// INIT_ONCE is one pointer. Its two low bits say where it is - 0 not
// begun, 1 begun by a synchronous caller, 3 begun by asynchronous ones,
// 2 done - and once done the rest of it is the context the initialiser
// left, which is why a context must have its two low bits clear
// (INIT_ONCE_CTX_RESERVED_BITS). A synchronous caller that finds it begun
// sleeps on the word until the one who began it finishes or gives up.

const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_ASYNC: u32 = 2;
const INIT_ONCE_INIT_FAILED: u32 = 4;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitOnceBeginInitialize(
    once: *mut usize, flags: u32, pending: *mut i32, context: *mut *mut c_void,
) -> i32 {
    if once.is_null() || !matches!(flags, 0 | INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let word = unsafe { &*(once as *const AtomicUsize) };
    let asynchronous = flags & INIT_ONCE_ASYNC != 0;
    loop {
        let v = word.load(Ordering::Acquire);
        match v & 3 {
            2 => unsafe {
                if !pending.is_null() {
                    *pending = 0;
                }
                if !context.is_null() {
                    *context = (v & !3) as *mut c_void;
                }
                return 1;
            },
            _ if flags & INIT_ONCE_CHECK_ONLY != 0 => {
                // Not done, and asked only to look.
                set_error(ERROR_GEN_FAILURE);
                return 0;
            }
            0 => {
                let mine = if asynchronous { 3 } else { 1 };
                if word.compare_exchange(0, mine, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    if !pending.is_null() {
                        unsafe { *pending = 1 };
                    }
                    return 1;
                }
            }
            1 => {
                if asynchronous {
                    set_error(ERROR_INVALID_PARAMETER);
                    return 0;
                }
                let mut seen = v;
                WaitOnAddress(once as *mut c_void, &mut seen as *mut usize as *mut c_void, 8, u32::MAX);
            }
            _ => {
                // Begun asynchronously: another asynchronous caller may
                // race it, a synchronous one may not join.
                if !asynchronous {
                    set_error(ERROR_INVALID_PARAMETER);
                    return 0;
                }
                if !pending.is_null() {
                    unsafe { *pending = 1 };
                }
                return 1;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitOnceComplete(once: *mut usize, flags: u32, context: *mut c_void) -> i32 {
    if once.is_null()
        || !matches!(flags, 0 | INIT_ONCE_ASYNC | INIT_ONCE_INIT_FAILED)
        || (context as usize) & 3 != 0
        || (flags & INIT_ONCE_INIT_FAILED != 0 && !context.is_null())
    {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let word = unsafe { &*(once as *const AtomicUsize) };
    let v = word.load(Ordering::Acquire);
    if flags & INIT_ONCE_ASYNC != 0 {
        if v & 3 == 2 {
            // Another asynchronous initialiser finished first; its
            // context stands and this one should be thrown away.
            set_error(ERROR_ALREADY_EXISTS);
            return 0;
        }
        if v & 3 != 3 {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        return match word.compare_exchange(v, context as usize | 2, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                WakeByAddressAll(once as *mut c_void);
                1
            }
            Err(_) => {
                set_error(ERROR_ALREADY_EXISTS);
                0
            }
        };
    }
    if v & 3 != 1 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let done = if flags & INIT_ONCE_INIT_FAILED != 0 { 0 } else { context as usize | 2 };
    word.store(done, Ordering::Release);
    WakeByAddressAll(once as *mut c_void);
    1
}

/// Runs the callback once, however many threads ask, and hands every
/// caller the context it left. A callback that fails leaves the once
/// not begun, so the next caller tries again.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitOnceExecuteOnce(
    once: *mut usize, callback: usize, parameter: *mut c_void, context: *mut *mut c_void,
) -> i32 {
    if callback == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut pending = 0i32;
    let mut ctx: *mut c_void = core::ptr::null_mut();
    if unsafe { InitOnceBeginInitialize(once, 0, &mut pending, &mut ctx) } == 0 {
        return 0;
    }
    if pending != 0 {
        let f: extern "win64" fn(*mut usize, *mut c_void, *mut *mut c_void) -> i32 =
            unsafe { core::mem::transmute(callback) };
        let mut made: *mut c_void = core::ptr::null_mut();
        if f(once, parameter, &mut made) == 0 {
            unsafe { InitOnceComplete(once, INIT_ONCE_INIT_FAILED, core::ptr::null_mut()) };
            return 0;
        }
        unsafe { InitOnceComplete(once, 0, made) };
        ctx = made;
    }
    if !context.is_null() {
        unsafe { *context = ctx };
    }
    1
}

// ---- fiber storage and paths, the newer spellings ---------------------------

/// `FlsGetValue` without touching the thread's last error, which is the
/// whole difference: Windows 11 added it so a hot path need not save and
/// restore it.
#[unsafe(no_mangle)]
pub extern "win64" fn FlsGetValue2(slot: u32) -> *mut c_void {
    let kept = GetLastError();
    let v = loader::FlsGetValue(slot);
    set_error(kept);
    v
}

/// `GetTempPathW` as a process that is not SYSTEM sees it, which every
/// process here is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTempPath2W(room: u32, into: *mut u16) -> u32 {
    unsafe { wanted_by_dxvk::GetTempPathW(room, into) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32 {
    let mut narrow = [0u8; 260];
    let n = unsafe { wanted_by_putty::GetWindowsDirectoryA(narrow.as_mut_ptr(), narrow.len() as u32) };
    if n == 0 || n as usize >= narrow.len() {
        return 0;
    }
    let mut wide = [0u16; 260];
    for i in 0..n as usize {
        wide[i] = narrow[i] as u16;
    }
    unsafe { give_wide(&wide[..n as usize], into, room) }
}

/// The wide form of the shared Windows directory: the Windows directory,
/// on a machine that is not a terminal server.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemWindowsDirectoryW(into: *mut u16, room: u32) -> u32 {
    unsafe { GetWindowsDirectoryW(into, room) }
}

/// `%NAME%` replaced by the variable's value, a name that is not set
/// left as it was written, as Windows leaves it. Returns the characters
/// the whole result needs, terminator included, whether or not they
/// fitted.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, room: u32) -> u32 {
    unsafe {
        if src.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let n = wlen(src, 32767);
        let mut out = 0usize;
        let put = |c: u16, out: &mut usize| {
            if !dst.is_null() && (*out as u32) < room {
                dst.add(*out).write_unaligned(c);
            }
            *out += 1;
        };
        let mut i = 0;
        while i < n {
            let c = src.add(i).read_unaligned();
            if c == b'%' as u16 {
                if let Some(end) = (i + 1..n).find(|&j| src.add(j).read_unaligned() == b'%' as u16) {
                    let mut name = [0u16; 256];
                    let len = end - i - 1;
                    if len > 0 && len < name.len() {
                        for k in 0..len {
                            name[k] = src.add(i + 1 + k).read_unaligned();
                        }
                        let mut value = [0u16; 1024];
                        let got = GetEnvironmentVariableW(name.as_ptr(), value.as_mut_ptr(), value.len() as u32);
                        if got > 0 && (got as usize) < value.len() {
                            for &v in &value[..got as usize] {
                                put(v, &mut out);
                            }
                            i = end + 1;
                            continue;
                        }
                    }
                    // Not set (or empty): kept, percent signs and all.
                    for k in i..end {
                        put(src.add(k).read_unaligned(), &mut out);
                    }
                    i = end;
                    continue;
                }
            }
            put(c, &mut out);
            i += 1;
        }
        put(0, &mut out);
        if !dst.is_null() && out as u32 > room {
            // Too small: nothing usable was written, and the count says
            // how much room it takes.
            if room > 0 {
                dst.write_unaligned(0);
            }
        }
        set_error(ERROR_SUCCESS);
        out as u32
    }
}

// ---- the machine ------------------------------------------------------------

// GetComputerNameW is in machine.rs, with the rest of the machine's names.

/// DRIVE_FIXED for a drive that is there, DRIVE_NO_ROOT_DIR (1) for a
/// letter that is not or a name that is not a drive's root.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDriveTypeW(root: *const u16) -> u32 {
    if root.is_null() {
        return GetDriveTypeA(core::ptr::null());
    }
    let n = unsafe { wlen(root, 8) };
    let at = |i: usize| unsafe { root.add(i).read_unaligned() };
    let is_root = (n == 2 || (n == 3 && (at(2) == b'\\' as u16 || at(2) == b'/' as u16)))
        && at(1) == b':' as u16 && at(0) < 0x80 && (at(0) as u8).is_ascii_alphabetic();
    if !is_root {
        return 1;
    }
    let letter = (at(0) as u8).to_ascii_uppercase() - b'A';
    if GetLogicalDrives() & (1 << letter) == 0 {
        return 1;
    }
    GetDriveTypeA(core::ptr::null())
}

/// SYSTEM_POWER_STATUS with every field "unknown" - 255 for the three
/// bytes, -1 for the two times - which is the documented answer for a
/// system that cannot tell: nothing here reads the battery yet.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemPowerStatus(status: *mut u8) -> i32 {
    if status.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        status.write(255);
        status.add(1).write(255);
        status.add(2).write(255);
        status.add(3).write(0);
        (status.add(4) as *mut u32).write_unaligned(u32::MAX);
        (status.add(8) as *mut u32).write_unaligned(u32::MAX);
    }
    1
}

/// The processors, as GetSystemInfo counts them, described the long way:
/// a core per processor, one package, one NUMA node, one group, and the
/// caches the processor itself reports through CPUID.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLogicalProcessorInformationEx(
    relationship: u32, buffer: *mut u8, length: *mut u32,
) -> i32 {
    const CORE: u32 = 0;
    const NUMA: u32 = 1;
    const CACHE: u32 = 2;
    const PACKAGE: u32 = 3;
    const GROUP: u32 = 4;
    const ALL: u32 = 0xFFFF;
    if length.is_null() || !matches!(relationship, CORE | NUMA | CACHE | PACKAGE | GROUP | ALL) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let n = mem::processor_count().clamp(1, 64) as u32;
    let all_mask: u64 = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
    let caches = cache_levels();
    let want = |r: u32| relationship == ALL || relationship == r;

    // Sizes first, so a short buffer is answered without writing.
    let mut need = 0u32;
    if want(CORE) { need += 48 * n; }
    if want(NUMA) { need += 48; }
    if want(CACHE) {
        for c in caches.iter().flatten() {
            need += 56 * c.groups(n);
        }
    }
    if want(PACKAGE) { need += 48; }
    if want(GROUP) { need += 80; }
    unsafe {
        if buffer.is_null() || *length < need {
            *length = need;
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        core::ptr::write_bytes(buffer, 0, need as usize);
        let mut at = buffer;
        let mut record = |kind: u32, size: u32| -> *mut u8 {
            (at as *mut u32).write_unaligned(kind);
            (at.add(4) as *mut u32).write_unaligned(size);
            let body = at.add(8);
            at = at.add(size as usize);
            body
        };
        // GROUP_AFFINITY: a mask and the group it is in (always 0).
        let affinity = |p: *mut u8, mask: u64| (p as *mut u64).write_unaligned(mask);
        if want(CORE) {
            for i in 0..n {
                let body = record(CORE, 48);
                // Flags 0: no simultaneous multithreading is reported,
                // because each processor here is scheduled as itself.
                (body.add(22) as *mut u16).write_unaligned(1); // GroupCount
                affinity(body.add(24), 1u64 << i);
            }
        }
        if want(NUMA) {
            let body = record(NUMA, 48);
            (body.add(22) as *mut u16).write_unaligned(1);
            affinity(body.add(24), all_mask);
        }
        if want(CACHE) {
            for c in caches.iter().flatten() {
                let per = c.sharing.clamp(1, n);
                let mut first = 0;
                while first < n {
                    let body = record(CACHE, 56);
                    body.write(c.level);
                    body.add(1).write(c.ways);
                    (body.add(2) as *mut u16).write_unaligned(c.line);
                    (body.add(4) as *mut u32).write_unaligned(c.size);
                    (body.add(8) as *mut u32).write_unaligned(c.kind);
                    (body.add(30) as *mut u16).write_unaligned(1);
                    let count = per.min(n - first);
                    let mask = if count >= 64 { u64::MAX } else { ((1u64 << count) - 1) << first };
                    affinity(body.add(32), mask);
                    first += per;
                }
            }
        }
        if want(PACKAGE) {
            let body = record(PACKAGE, 48);
            (body.add(22) as *mut u16).write_unaligned(1);
            affinity(body.add(24), all_mask);
        }
        if want(GROUP) {
            let body = record(GROUP, 80);
            (body as *mut u16).write_unaligned(1);
            (body.add(2) as *mut u16).write_unaligned(1);
            let info = body.add(24);
            info.write(n as u8);
            info.add(1).write(n as u8);
            (info.add(40) as *mut u64).write_unaligned(all_mask);
        }
        *length = need;
    }
    1
}

#[derive(Clone, Copy)]
struct Cache {
    level: u8,
    ways: u8,
    line: u16,
    size: u32,
    /// PROCESSOR_CACHE_TYPE: 0 unified, 1 instruction, 2 data.
    kind: u32,
    /// How many logical processors share one.
    sharing: u32,
}

impl Cache {
    /// How many records describe it for `n` processors: one per group
    /// of processors that share one.
    fn groups(&self, n: u32) -> u32 {
        n.div_ceil(self.sharing.clamp(1, n))
    }
}

/// The caches CPUID describes: leaf 4 on Intel, leaf 0x8000001D on AMD
/// (when it has topology extensions). The same four registers either
/// way. Nothing at all where the processor does not say, rather than
/// sizes made up.
fn cache_levels() -> [Option<Cache>; 8] {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let mut out = [None; 8];
    let vendor = __cpuid(0);
    let leaf = if vendor.ebx == 0x756E_6547 && vendor.ecx == 0x6C65_746E && vendor.edx == 0x4965_6E69 {
        if vendor.eax < 4 {
            return out;
        }
        4
    } else if vendor.ebx == 0x6874_7541 {
        let ext = __cpuid(0x8000_0000).eax;
        if ext < 0x8000_001D || __cpuid(0x8000_0001).ecx & (1 << 22) == 0 {
            return out;
        }
        0x8000_001D
    } else {
        return out;
    };
    for (i, slot) in out.iter_mut().enumerate() {
        let r = __cpuid_count(leaf, i as u32);
        let kind = r.eax & 0x1F;
        if kind == 0 {
            break;
        }
        let line = (r.ebx & 0xFFF) + 1;
        let partitions = ((r.ebx >> 12) & 0x3FF) + 1;
        let ways = ((r.ebx >> 22) & 0x3FF) + 1;
        let sets = r.ecx + 1;
        let fully = r.eax & (1 << 9) != 0;
        *slot = Some(Cache {
            level: ((r.eax >> 5) & 7) as u8,
            ways: if fully { 0xFF } else { ways.min(0xFE) as u8 },
            line: line as u16,
            size: ways * partitions * line * sets,
            kind: match kind { 1 => 2, 2 => 1, _ => 0 },
            sharing: ((r.eax >> 14) & 0xFFF) + 1,
        });
    }
    out
}

/// The process's threads all run on the one core `GetProcessAffinityMask`
/// reports, so a mask that includes it is already satisfied and the
/// previous mask is that core; one that excludes it cannot be honoured.
#[unsafe(no_mangle)]
pub extern "win64" fn SetThreadAffinityMask(_thread: Handle, mask: usize) -> usize {
    let mut process = 0usize;
    let mut system = 0usize;
    GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system);
    if mask & process == 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    process
}

/// A thread by id. Ids here are the kernel's thread number plus one (see
/// `CreateThread`), so the handle is made from the id directly, the same
/// way `OpenProcess` makes one.
#[unsafe(no_mangle)]
pub extern "win64" fn OpenThread(_access: u32, _inherit: i32, id: u32) -> Handle {
    // An id no thread has is refused, as is one whose thread has ended
    // with nothing holding it. It gave a handle to any number.
    let gone = |which: u64| unsafe { call(SYS_JOINED, which, 0, 0) } != 0 && !crate::handles::thread_is_held(which);
    if id == 0 || gone(id as u64 - 1) {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    thread_handle(id as u64 - 1)
}

/// A snapshot of threads cannot be made here - `CreateToolhelp32Snapshot`
/// refuses - so no handle these are given can be one.
#[unsafe(no_mangle)]
pub extern "win64" fn Thread32First(_snapshot: Handle, _entry: *mut c_void) -> i32 {
    set_error(ERROR_INVALID_HANDLE);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn Thread32Next(_snapshot: Handle, _entry: *mut c_void) -> i32 {
    set_error(ERROR_INVALID_HANDLE);
    0
}

/// Every program here writes to the system console from its first
/// instruction, so it is already attached to one - which is
/// ERROR_ACCESS_DENIED, the documented answer for a process that already
/// has a console.
#[unsafe(no_mangle)]
pub extern "win64" fn AttachConsole(_process: u32) -> i32 {
    set_error(ERROR_ACCESS_DENIED);
    0
}

/// A breakpoint, as the instruction: whatever handles EXCEPTION_BREAKPOINT
/// - a vectored handler, or nothing, which ends the program - gets it.
#[unsafe(no_mangle)]
pub extern "win64" fn DebugBreak() {
    unsafe { core::arch::asm!("int3") };
}

/// The inverse of `EncodePointer`, which here is the pointer itself.
#[unsafe(no_mangle)]
pub extern "win64" fn DecodePointer(p: *mut c_void) -> *mut c_void {
    p
}

static ERROR_MODE: AtomicU32 = AtomicU32::new(0);

/// The mode is kept and handed back, as asked. Nothing here shows the
/// dialogs it suppresses, so there is nothing else for it to change.
#[unsafe(no_mangle)]
pub extern "win64" fn SetErrorMode(mode: u32) -> u32 {
    ERROR_MODE.swap(mode, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetErrorMode() -> u32 {
    ERROR_MODE.load(Ordering::Relaxed)
}

/// The narrow record: the same fields as the wide one, and no strings
/// in either, so the same bytes.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStartupInfoA(info: *mut u8) {
    unsafe { wanted_by_putty::GetStartupInfoW(info) }
}

/// Libraries are not unloaded here (`FreeLibrary` keeps them), so this
/// is the thread's end.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FreeLibraryAndExitThread(module: Handle, code: u32) -> ! {
    wanted_by_putty::FreeLibrary(module);
    unsafe { ExitThread(code) }
}

// ---- starting a program, the wide spelling -----------------------------------
//
// PROC_THREAD_ATTRIBUTE_LIST is opaque to the program: it asks how big
// one must be, allocates that, and fills it through these calls. Here it
// is a count of slots, a count used, and the slots - each the attribute,
// its value and its size.

const ATTRIBUTE_SLOT: usize = 24;

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeProcThreadAttributeList(
    list: *mut u8, count: u32, flags: u32, size: *mut usize,
) -> i32 {
    if size.is_null() || flags != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let need = 8 + ATTRIBUTE_SLOT * count as usize;
    unsafe {
        if list.is_null() || *size < need {
            *size = need;
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        (list as *mut u32).write_unaligned(count);
        (list.add(4) as *mut u32).write_unaligned(0);
        *size = need;
    }
    1
}

/// Records an attribute. `CreateProcessW` reads none of them yet - it
/// honours what `CreateProcessA` honours, which says so - so a parent
/// handle or a handle list given here does not change what the child
/// gets.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UpdateProcThreadAttribute(
    list: *mut u8, flags: u32, attribute: usize, value: *mut c_void, size: usize,
    previous: *mut c_void, returned: *mut usize,
) -> i32 {
    if list.is_null() || flags != 0 || !previous.is_null() || !returned.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let max = (list as *const u32).read_unaligned();
        let used = (list.add(4) as *const u32).read_unaligned();
        if used >= max {
            set_error(ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
        let slot = list.add(8 + ATTRIBUTE_SLOT * used as usize);
        (slot as *mut usize).write_unaligned(attribute);
        (slot.add(8) as *mut usize).write_unaligned(value as usize);
        (slot.add(16) as *mut usize).write_unaligned(size);
        (list.add(4) as *mut u32).write_unaligned(used + 1);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn DeleteProcThreadAttributeList(_list: *mut u8) {}

/// A wide string as the ANSI code page, NUL-terminated, into a buffer.
unsafe fn narrow(wide: *const u16, into: &mut [u8]) -> Option<usize> {
    let n = unsafe { wlen(wide, 32767) };
    let wrote = WideCharToMultiByte(0, 0, wide, n as i32, into.as_mut_ptr(), into.len() as i32 - 1,
                                    core::ptr::null(), core::ptr::null_mut());
    if wrote < 0 || (wrote == 0 && n != 0) {
        return None;
    }
    into[wrote as usize] = 0;
    Some(wrote as usize)
}

/// `CreateProcessA` with the strings narrowed. With no application name
/// the program is the first word of the command line - quoted, or up to
/// the first space - as Windows takes it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateProcessW(
    application: *const u16, command_line: *const u16, process_attributes: *mut c_void,
    thread_attributes: *mut c_void, inherit: i32, flags: u32, environment: *mut c_void,
    directory: *const u16, startup: *mut c_void, info: *mut ProcessInformation,
) -> i32 {
    static mut APP: [u8; 1024] = [0; 1024];
    static mut LINE: [u8; 4096] = [0; 4096];
    unsafe {
        let app = &mut *core::ptr::addr_of_mut!(APP);
        let line = &mut *core::ptr::addr_of_mut!(LINE);
        let have_line = !command_line.is_null() && narrow(command_line, line).is_some();
        let have_app = if !application.is_null() {
            narrow(application, app).is_some()
        } else if have_line {
            // The first word of the line.
            let (start, stop) = if line[0] == b'"' {
                (1, line[1..].iter().position(|&c| c == b'"' || c == 0).map_or(1, |p| p + 1))
            } else {
                (0, line.iter().position(|&c| c == b' ' || c == b'\t' || c == 0).unwrap_or(0))
            };
            let n = (stop - start).min(app.len() - 1);
            app[..n].copy_from_slice(&line[start..start + n]);
            app[n] = 0;
            n > 0
        } else {
            false
        };
        if !have_app {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        set_error(0);
        let ok = CreateProcessA(
            app.as_ptr(),
            if have_line { line.as_ptr() } else { core::ptr::null() },
            process_attributes, thread_attributes, inherit, flags, environment,
            core::ptr::null(), startup, info,
        );
        let _ = directory;
        if ok == 0 && GetLastError() == 0 {
            set_error(ERROR_FILE_NOT_FOUND);
        }
        ok
    }
}

// ---- files --------------------------------------------------------------------

const INVALID_HANDLE: Handle = usize::MAX as Handle;

/// The bytes of one file into a new one, through `files::copy_file`
/// (where `CopyFileExW` and `CopyFile2` go too). The attributes and times
/// are not carried across: there is no call here to set them.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32 {
    unsafe { files::CopyFileExW(from, to, None, core::ptr::null_mut(), core::ptr::null(),
                                if fail_if_exists != 0 { 1 } else { 0 }) }
}

/// One file put in another's place, the old one kept under a third name
/// if asked. Done as renames, so it is not atomic the way NTFS makes it:
/// a failure between the two leaves the files as the error code says -
/// ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 meaning the replaced file is under
/// the backup name and the replacement under its own.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReplaceFileW(
    replaced: *const u16, replacement: *const u16, backup: *const u16, _flags: u32,
    _exclude: *mut c_void, _reserved: *mut c_void,
) -> i32 {
    const MOVEFILE_REPLACE_EXISTING: u32 = 1;
    if replaced.is_null() || replacement.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if GetFileAttributesW(replaced) == u32::MAX || GetFileAttributesW(replacement) == u32::MAX {
        set_error(ERROR_FILE_NOT_FOUND);
        return 0;
    }
    let backed_up = !backup.is_null();
    let cleared = if backed_up {
        MoveFileExW(replaced, backup, MOVEFILE_REPLACE_EXISTING)
    } else {
        DeleteFileW(replaced)
    };
    if cleared == 0 {
        set_error(ERROR_UNABLE_TO_REMOVE_REPLACED);
        return 0;
    }
    if MoveFileExW(replacement, replaced, 0) == 0 {
        set_error(if backed_up { ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 } else { ERROR_UNABLE_TO_MOVE_REPLACEMENT });
        return 0;
    }
    1
}

/// Setting a file's attributes to what they already are succeeds -
/// nothing needed changing. Read-only, hidden and system are the ones
/// that mean something; archive, normal, temporary and not-indexed are
/// hints with no effect on what a program can do with the file. Asking
/// for one of the three to change cannot be done: nothing underneath
/// sets attributes yet.
pub(super) fn set_attributes(current: u32, wanted: u32) -> i32 {
    if current == u32::MAX {
        return 0;
    }
    const MEANINGFUL: u32 = 0x1 | 0x2 | 0x4;
    if current & MEANINGFUL == wanted & MEANINGFUL {
        return 1;
    }
    set_error(ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32 {
    set_attributes(GetFileAttributesW(name), attributes)
}

// ---- overlapped I/O ---------------------------------------------------------------
//
// Every read and write of a file completes before the call returns:
// `ReadFile` fills in the OVERLAPPED's status and count and signals its
// event on the way out, and there is nothing to cancel. A pipe's can be
// left pending (pipes.rs), and a socket's (ws2_32).

/// Ends what is pending on a socket, which ws2_32 keeps: all of it, or
/// one call's, or one thread's. Whether there was any.
fn cancel_socket(socket: Handle, overlapped: *mut usize, thread: u32) -> bool {
    type Cancel = unsafe extern "win64" fn(usize, *mut usize, u32) -> u32;
    if !handles::is_socket(socket) {
        return false;
    }
    unsafe {
        // No library, no socket calls.
        let library = GetModuleHandleA(b"ws2_32.dll\0".as_ptr());
        let found = if library.is_null() {
            core::ptr::null_mut()
        } else {
            GetProcAddress(library, b"muninn_ws2_cancel\0".as_ptr())
        };
        !found.is_null() && core::mem::transmute::<*mut c_void, Cancel>(found)(socket as usize, overlapped, thread) != 0
    }
}

/// TRUE, having ended what this thread had going on the handle.
#[unsafe(no_mangle)]
pub extern "win64" fn CancelIo(file: Handle) -> i32 {
    if file.is_null() || file == INVALID_HANDLE {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    pipes::cancel(file, None, Some(GetCurrentThreadId()));
    cancel_socket(file, core::ptr::null_mut(), GetCurrentThreadId());
    1
}

/// One call on the handle, or every one if it does not say. ERROR_NOT_FOUND
/// is the documented answer when there is none.
#[unsafe(no_mangle)]
pub extern "win64" fn CancelIoEx(file: Handle, overlapped: *mut usize) -> i32 {
    if file.is_null() || file == INVALID_HANDLE {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if pipes::cancel(file, (!overlapped.is_null()).then_some(overlapped), None)
        || cancel_socket(file, overlapped, 0)
    {
        return 1;
    }
    set_error(ERROR_NOT_FOUND);
    0
}

pub(super) const STATUS_PENDING: usize = 0x103;
pub(super) const STATUS_END_OF_FILE: usize = 0xC000_0011;
const STATUS_CANCELLED: usize = 0xC000_0120;

/// What an OVERLAPPED says about the operation it was given to: its
/// status and the bytes moved, waiting for it to finish if told to.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetOverlappedResult(
    _file: Handle, overlapped: *mut usize, transferred: *mut u32, wait: i32,
) -> i32 {
    unsafe {
        if overlapped.is_null() || transferred.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        if wait != 0 {
            pipes::wait_for(overlapped);
        }
        let status = overlapped.read_volatile() & 0xFFFF_FFFF;
        *transferred = overlapped.add(1).read_volatile() as u32;
        match status {
            0 => 1,
            STATUS_PENDING => {
                set_error(ERROR_IO_INCOMPLETE);
                0
            }
            STATUS_END_OF_FILE => {
                set_error(ERROR_HANDLE_EOF);
                0
            }
            STATUS_CANCELLED => {
                set_error(995); // ERROR_OPERATION_ABORTED
                0
            }
            s => {
                set_error(RtlNtStatusToDosError(s as u32 as i32));
                0
            }
        }
    }
}

/// Fills in an OVERLAPPED for an operation that has finished, and sets
/// its event if it has one.
pub(super) unsafe fn complete(overlapped: *mut usize, status: usize, count: u64) {
    unsafe {
        overlapped.write_volatile(status);
        overlapped.add(1).write_volatile(count as usize);
        let event = overlapped.add(3).read_volatile() as Handle;
        if !event.is_null() {
            SetEvent(event);
        }
    }
}

/// The offset an OVERLAPPED asks for.
pub(super) unsafe fn offset_of(overlapped: *const usize) -> u64 {
    unsafe {
        let words = overlapped.add(2) as *const u32;
        words.read_unaligned() as u64 | ((words.add(1).read_unaligned() as u64) << 32)
    }
}

// ---- stack back-traces ----------------------------------------------------------
//
// The caller's registers, as they were at the call, made into a CONTEXT
// by a few instructions at the entry point - before anything of this
// function's own has moved them - and then unwound frame by frame by the
// kernel, through each image's own unwind tables, the same walk an
// exception takes. Frame 0 is the caller's return address.

core::arch::global_asm!(
    ".globl RtlCaptureStackBackTrace",
    "RtlCaptureStackBackTrace:",
    "push rbp",
    "mov rbp, rsp",
    // A CONTEXT (0x4d0 bytes) at rsp+0x40, above the shadow space and
    // the fifth argument; rsp stays sixteen-byte aligned.
    "sub rsp, 0x520",
    "lea rax, [rsp + 0x40]",
    "mov [rax + 0x90], rbx",
    "mov r10, [rbp]",
    "mov [rax + 0xa0], r10",
    "mov [rax + 0xa8], rsi",
    "mov [rax + 0xb0], rdi",
    "mov [rax + 0xd8], r12",
    "mov [rax + 0xe0], r13",
    "mov [rax + 0xe8], r14",
    "mov [rax + 0xf0], r15",
    "mov r10, [rbp + 8]",
    "mov [rax + 0xf8], r10",
    "lea r10, [rbp + 16]",
    "mov [rax + 0x98], r10",
    "mov [rsp + 0x20], r9",
    "mov r9, r8",
    "mov r8, rdx",
    "mov rdx, rcx",
    "mov rcx, rax",
    "call {walk}",
    "leave",
    "ret",
    walk = sym back_trace,
);

const CONTEXT_RSP: usize = 0x98;
const CONTEXT_RIP: usize = 0xF8;

/// Records up to `count` return addresses after skipping `skip`, from a
/// context that starts at the caller's. Stops at the first frame that
/// cannot be unwound - one in no image, or the bottom of the thread - or
/// one whose stack pointer does not move up. The hash is the sum of the
/// addresses, which is what Windows documents it as being for: telling
/// equal traces apart quickly.
unsafe extern "win64" fn back_trace(
    context: *mut u8, skip: u32, count: u32, frames: *mut usize, hash: *mut u32,
) -> u16 {
    const SYS_UNWIND: u64 = 36;
    let mut got = 0u32;
    let mut skip = skip;
    let mut sum = 0u32;
    let limit = 64u32;
    unsafe {
        let mut walked = 0;
        while got < count && walked < limit + skip {
            let rip = (context.add(CONTEXT_RIP) as *const u64).read_unaligned();
            let rsp = (context.add(CONTEXT_RSP) as *const u64).read_unaligned();
            if rip < 0x1_0000 {
                break;
            }
            if skip > 0 {
                skip -= 1;
            } else if !frames.is_null() {
                frames.add(got as usize).write_unaligned(rip as usize);
                sum = sum.wrapping_add(rip as u32);
                got += 1;
            }
            walked += 1;
            // What the kernel writes back (`Unwound`: seven words, the
            // last of them read as an input and zero here).
            let mut out = [0u64; 7];
            if call(SYS_UNWIND, context as u64, out.as_mut_ptr() as u64, 0) == REFUSED {
                // This library's own frames - a callback it made, the
                // dispatcher - have no table, and are crossed the way
                // `RtlVirtualUnwind` crosses them.
                if !super::in_this_library(rip) || !super::step_through_shim(context) {
                    break;
                }
                if (context.add(CONTEXT_RIP) as *const u64).read_unaligned() == 0 {
                    break;
                }
            }
            if (context.add(CONTEXT_RSP) as *const u64).read_unaligned() <= rsp {
                break;
            }
        }
        if !hash.is_null() {
            *hash = sum;
        }
    }
    got as u16
}
