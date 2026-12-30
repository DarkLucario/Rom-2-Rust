// Derived from JRickey/gba-recomp (crates/gba-core/src/hostclock.rs), MIT OR Apache-2.0, Copyright (c) 2026 JRickey.
//! Host wall-clock access for the cartridge RTC (zero external deps, zero unsafe).
//!
//! Works identically across Rust 2021 and 2024 on Windows, Linux, macOS, and Android.
//! Civil <-> linear-seconds helpers use Howard Hinnant's public-domain day-count
//! algorithms for delta arithmetic when a game sets the clock.

/// Broken-down civil time (UTC). `dow` is 0=Sunday..6=Saturday.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub dow: u8,
    pub hour: u8,
    pub min: u8,
    pub sec: u8,
}

const FALLBACK: Civil = Civil { year: 2000, month: 1, day: 1, dow: 6, hour: 0, min: 0, sec: 0 };

/// Current wall-clock time via `std::time::SystemTime` (UTC; games can override via RTC writes).
pub fn now_local() -> Civil {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => from_linear(d.as_secs() as i64),
        Err(_) => FALLBACK,
    }
}

/// Convert a proleptic-Gregorian calendar date to days since 1970-01-01.
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Inverse of `days_from_civil`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u8, d as u8)
}

pub fn to_linear(c: &Civil) -> i64 {
    let days = days_from_civil(c.year, c.month.clamp(1, 12) as u32, c.day.clamp(1, 31) as u32);
    days * 86_400 + c.hour as i64 * 3_600 + c.min as i64 * 60 + c.sec as i64
}

pub fn from_linear(secs: i64) -> Civil {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let dow = (days + 4).rem_euclid(7) as u8;
    let hour = (rem / 3_600) as u8;
    let min = ((rem % 3_600) / 60) as u8;
    let sec = (rem % 60) as u8;
    Civil { year, month, day, dow, hour, min, sec }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips_around_epoch_and_leap_day() {
        for c in [
            Civil { year: 1970, month: 1, day: 1, dow: 4, hour: 0, min: 0, sec: 0 },
            Civil { year: 2000, month: 2, day: 29, dow: 2, hour: 23, min: 59, sec: 59 },
            Civil { year: 2026, month: 12, day: 28, dow: 1, hour: 15, min: 30, sec: 45 },
        ] {
            assert_eq!(from_linear(to_linear(&c)), c);
        }
        assert!(now_local().year >= 2000);
    }
}
