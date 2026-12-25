//! Windows' time-zone rule, applied to a moment: whether daylight time is
//! in effect, and so how far local time is from UTC.
//!
//! The laptop's battery-backed clock keeps *local* time, as Windows sets
//! it unless `RealTimeIsUniversal` says otherwise, and the clock was read
//! as UTC - five hours out in North Carolina in winter, which moved every
//! certificate's validity window by the same amount (2026-12-24). The rule
//! that undoes it is Windows' own, from its TimeZoneInformation key:
//!
//! - `Bias`: minutes to add to local time to get UTC (300 for US Eastern).
//! - `StandardBias`, `DaylightBias`: added to it in each part of the year
//!   (0 and -60 for US Eastern).
//! - `StandardStart`, `DaylightStart`: SYSTEMTIMEs read as rules. Month
//!   0 means the zone has no daylight time. With a year of 0, `wDay` is
//!   the week of the month (1-4, or 5 for the last) and `wDayOfWeek` the
//!   day (0 Sunday); the hour and minute are local time - daylight start
//!   in standard time, standard start in daylight time.
//!
//! Pure arithmetic with no dependencies, so the host builds and tests this
//! very file (tools/hivecheck).

/// A SYSTEMTIME as the registry stores it, read as a transition rule.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rule {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

impl Rule {
    /// From the 16 bytes of a REG_BINARY SYSTEMTIME.
    pub fn from_bytes(b: &[u8]) -> Option<Rule> {
        if b.len() < 16 {
            return None;
        }
        let w = |i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
        Some(Rule { year: w(0), month: w(1), day_of_week: w(2), day: w(3), hour: w(4), minute: w(5) })
    }
}

/// The parts of TimeZoneInformation the rule needs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Zone {
    pub bias: i32,
    pub standard_bias: i32,
    pub daylight_bias: i32,
    pub standard: Rule,
    pub daylight: Rule,
    /// `DynamicDaylightTimeDisabled`: the user turned daylight time off.
    pub daylight_disabled: bool,
}

/// Days from 1970-01-01 to a date (proleptic Gregorian).
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn days_in_month(year: i64, month: i64) -> i64 {
    days(if month == 12 { year + 1 } else { year }, if month == 12 { 1 } else { month + 1 }, 1) - days(year, month, 1)
}

/// The civil year of a count of seconds since 1970.
fn year_of(seconds: i64) -> i64 {
    let z = seconds.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + if month <= 2 { 1 } else { 0 }
}

/// When a rule falls in `year`, as local seconds since 1970 in the clock
/// the rule is written in. None for a rule with no month.
fn transition(rule: &Rule, year: i64) -> Option<i64> {
    if rule.month == 0 || rule.month > 12 {
        return None;
    }
    let month = rule.month as i64;
    let day = if rule.year != 0 {
        // An absolute date, for that year only.
        if rule.year as i64 != year {
            return None;
        }
        rule.day as i64
    } else {
        // The n-th (or last) given weekday of the month.
        let first = days(year, month, 1);
        let weekday_of_first = (first + 4).rem_euclid(7); // 1970-01-01 was a Thursday (4)
        let mut d = 1 + (rule.day_of_week as i64 - weekday_of_first).rem_euclid(7);
        d += 7 * (rule.day.clamp(1, 5) as i64 - 1);
        let last = days_in_month(year, month);
        while d > last {
            d -= 7;
        }
        d
    };
    Some(days(year, month, day) * 86400 + rule.hour as i64 * 3600 + rule.minute as i64 * 60)
}

/// Minutes to add to `local` (seconds since 1970, read off a clock that
/// keeps local time) to get UTC.
pub fn bias_at_local(zone: &Zone, local: i64) -> i32 {
    let standard = zone.bias + zone.standard_bias;
    if zone.daylight_disabled {
        return standard;
    }
    let year = year_of(local);
    let (Some(ds), Some(ss)) = (transition(&zone.daylight, year), transition(&zone.standard, year)) else {
        return standard;
    };
    // Daylight start is written in standard time, standard start in
    // daylight time; `local` is in whichever is in effect, so compare it
    // with each as written. In the hour that repeats when daylight time
    // ends, the earlier reading - daylight - is taken.
    let daylight = if ds < ss { local >= ds && local < ss } else { local >= ds || local < ss };
    if daylight { zone.bias + zone.daylight_bias } else { standard }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// US Eastern, as Windows 11 stores it: Bias 300, StandardBias 0,
    /// DaylightBias -60, standard time from the first Sunday of November at
    /// 02:00, daylight time from the second Sunday of March at 02:00.
    fn eastern() -> Zone {
        Zone {
            bias: 300,
            standard_bias: 0,
            daylight_bias: -60,
            standard: Rule { year: 0, month: 11, day_of_week: 0, day: 1, hour: 2, minute: 0 },
            daylight: Rule { year: 0, month: 3, day_of_week: 0, day: 2, hour: 2, minute: 0 },
            daylight_disabled: false,
        }
    }

    fn at(y: i64, m: i64, d: i64, h: i64, min: i64) -> i64 {
        days(y, m, d) * 86400 + h * 3600 + min * 60
    }

    #[test]
    fn eastern_winter_and_summer() {
        let z = eastern();
        assert_eq!(bias_at_local(&z, at(2026, 12, 24, 22, 44)), 300); // EST
        assert_eq!(bias_at_local(&z, at(2026, 7, 4, 12, 0)), 240); // EDT
    }

    #[test]
    fn eastern_transitions_in_2026() {
        let z = eastern();
        // 2026: daylight from Sunday March 8 02:00, standard from Sunday November 1 02:00.
        assert_eq!(bias_at_local(&z, at(2026, 3, 8, 1, 59)), 300);
        assert_eq!(bias_at_local(&z, at(2026, 3, 8, 3, 0)), 240);
        assert_eq!(bias_at_local(&z, at(2026, 11, 1, 1, 30)), 240); // the repeated hour: daylight first
        assert_eq!(bias_at_local(&z, at(2026, 11, 1, 2, 0)), 300);
    }

    #[test]
    fn a_last_week_rule_and_a_southern_zone() {
        // Australian Eastern (Sydney): Bias -600, daylight from the first
        // Sunday of October at 02:00, standard from the first Sunday of April
        // at 03:00 - daylight time spans the new year.
        let z = Zone {
            bias: -600,
            standard_bias: 0,
            daylight_bias: -60,
            standard: Rule { year: 0, month: 4, day_of_week: 0, day: 1, hour: 3, minute: 0 },
            daylight: Rule { year: 0, month: 10, day_of_week: 0, day: 1, hour: 2, minute: 0 },
            daylight_disabled: false,
        };
        assert_eq!(bias_at_local(&z, at(2026, 1, 15, 12, 0)), -660);
        assert_eq!(bias_at_local(&z, at(2026, 6, 15, 12, 0)), -600);
        // "Last Sunday of October" (week 5), as Europe uses: 2026-10-25.
        let r = Rule { year: 0, month: 10, day_of_week: 0, day: 5, hour: 3, minute: 0 };
        assert_eq!(transition(&r, 2026), Some(at(2026, 10, 25, 3, 0)));
    }

    #[test]
    fn no_daylight_and_disabled() {
        let mut z = eastern();
        z.daylight.month = 0;
        assert_eq!(bias_at_local(&z, at(2026, 7, 4, 12, 0)), 300);
        let mut z = eastern();
        z.daylight_disabled = true;
        assert_eq!(bias_at_local(&z, at(2026, 7, 4, 12, 0)), 300);
    }

    #[test]
    fn rule_from_registry_bytes() {
        // StandardStart for US Eastern: 0000 0b00 0000 0100 0200 0000 0000 0000
        let b = [0, 0, 11, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(Rule::from_bytes(&b), Some(Rule { year: 0, month: 11, day_of_week: 0, day: 1, hour: 2, minute: 0 }));
    }
}
