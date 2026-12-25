//! The one calendar function the kernel's DER reader (asn1.rs) asks its
//! crate for. The kernel's own clock.rs reads the real-time clock's
//! ports, which a program cannot, so the date arithmetic alone is here.

/// Days from 1970-01-01 to a date in the proleptic Gregorian calendar,
/// negative before it. Howard Hinnant's algorithm (public domain), the
/// same arithmetic as the kernel's.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
