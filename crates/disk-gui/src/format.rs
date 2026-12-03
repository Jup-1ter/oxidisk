//! Display formatting for the status bar and the details panel.
//!
//! Sizes use binary units, durations stay in seconds or milliseconds, and
//! timestamps are rendered in UTC without a date library.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_app::AgeEstimate;
use disk_app::text;

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/// A byte count in binary units, one decimal place above `B`.
#[must_use]
pub fn bytes(count: u64) -> String {
    let mut unit = 0;
    let mut divisor = 1_u64;
    while count / divisor >= 1024 && unit + 1 < UNITS.len() {
        divisor = divisor.saturating_mul(1024);
        unit += 1;
    }
    if unit == 0 {
        return format!("{count} B");
    }
    let whole = count / divisor;
    let tenths = (count % divisor) * 10 / divisor;
    format!("{whole}.{tenths} {}", UNITS[unit])
}

/// A non-negative mean in binary units, rounded to the nearest byte
/// (STAT-003).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the caller only passes a finite non-negative mean in the u64 range"
)]
pub fn mean_bytes(value: f64) -> String {
    bytes(value.round() as u64)
}

/// A signed byte change with an explicit `+`/`-`; zero has no sign.
#[must_use]
pub fn signed_bytes(change: i64) -> String {
    match change {
        0 => bytes(0),
        change if change > 0 => format!("+{}", bytes(change.unsigned_abs())),
        change => format!("-{}", bytes(change.unsigned_abs())),
    }
}

/// A signed unaccounted-space difference with an explicit `+`/`-`; zero has
/// no sign (FS-002). A magnitude beyond `u64::MAX` saturates for display.
#[must_use]
pub fn signed_difference(difference: i128) -> String {
    let magnitude = u64::try_from(difference.unsigned_abs()).unwrap_or(u64::MAX);
    match difference {
        0 => bytes(0),
        difference if difference > 0 => format!("+{}", bytes(magnitude)),
        _ => format!("-{}", bytes(magnitude)),
    }
}

/// A percentage with one decimal place; used by the statistics tables
/// (STAT-002).
#[must_use]
pub fn percentage(value: f64) -> String {
    format!("{value:.1}%")
}

/// A duration as seconds with one decimal, or milliseconds below a second.
#[must_use]
pub fn duration(elapsed: Duration) -> String {
    if elapsed < Duration::from_secs(1) {
        format!("{} ms", elapsed.as_millis())
    } else {
        format!("{:.1} s", elapsed.as_secs_f64())
    }
}

/// An age in whole seconds as days or years, with one decimal place
/// (STAT-004).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a display-only age does not need integer precision beyond f64"
)]
pub fn age(seconds: u64) -> String {
    const DAY: u64 = 86_400;
    const YEAR: u64 = 31_536_000;
    if seconds < DAY {
        duration(Duration::from_secs(seconds))
    } else if seconds < YEAR {
        format!("{:.1} days", seconds as f64 / DAY as f64)
    } else {
        format!("{:.1} years", seconds as f64 / YEAR as f64)
    }
}

/// An approximate age, with `≥` marking the unbounded last bucket instead of a
/// number (STAT-004, METR-033).
#[must_use]
pub fn age_estimate(estimate: AgeEstimate) -> String {
    match estimate {
        AgeEstimate::Seconds(seconds) => age(seconds),
        AgeEstimate::AtLeast(seconds) => format!("≥ {}", age(seconds)),
    }
}

/// A timestamp as `YYYY-MM-DD HH:MM:SS UTC`.
#[must_use]
pub fn utc(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH).map_or_else(
        |_| text::en(text::Msg::BeforeEpoch).to_owned(),
        |since| {
            let secs = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
            let days = secs.div_euclid(86_400);
            let rest = secs.rem_euclid(86_400);
            let (year, month, day) = civil_from_days(days);
            format!(
                "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
                rest / 3600,
                rest % 3600 / 60,
                rest % 60
            )
        },
    )
}

/// Converts days since the Unix epoch to a civil date.
///
/// The day-count to date conversion of Howard Hinnant's `chrono`-compatible
/// algorithms; valid for the whole `i64` range.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: INFO-001
    #[test]
    fn bytes_use_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(1024 * 1024 * 1024), "1.0 GiB");
    }

    // covers: METR-020
    #[test]
    fn signed_bytes_keep_the_sign() {
        assert_eq!(signed_bytes(0), "0 B");
        assert_eq!(signed_bytes(1536), "+1.5 KiB");
        assert_eq!(signed_bytes(-1536), "-1.5 KiB");
        assert_eq!(signed_bytes(i64::MAX), "+8191.9 PiB");
        assert_eq!(signed_bytes(i64::MIN), "-8192.0 PiB");
    }

    // covers: FS-002
    #[test]
    fn signed_differences_keep_the_sign_and_never_saturate_silently() {
        assert_eq!(signed_difference(0), "0 B");
        assert_eq!(signed_difference(1536), "+1.5 KiB");
        assert_eq!(signed_difference(-1536), "-1.5 KiB");
        assert_eq!(
            signed_difference(i128::from(u64::MAX)),
            format!("+{}", bytes(u64::MAX))
        );
        assert_eq!(
            signed_difference(i128::MIN),
            format!("-{}", bytes(u64::MAX)),
            "a magnitude beyond u64 saturates explicitly at the display edge"
        );
    }

    // covers: INFO-001
    #[test]
    fn durations_pick_a_unit() {
        assert_eq!(duration(Duration::from_millis(250)), "250 ms");
        assert_eq!(duration(Duration::from_millis(2500)), "2.5 s");
    }

    // covers: STAT-004
    #[test]
    fn ages_use_days_and_years_and_mark_lower_bounds() {
        assert_eq!(age(59), "59.0 s");
        assert_eq!(age(86_400), "1.0 days");
        assert_eq!(age(31_536_000), "1.0 years");
        assert_eq!(age_estimate(AgeEstimate::Seconds(2 * 86_400)), "2.0 days");
        assert_eq!(
            age_estimate(AgeEstimate::AtLeast(157_766_400)),
            "≥ 5.0 years"
        );
    }

    // covers: INFO-001
    #[test]
    fn timestamps_are_utc_dates() {
        assert_eq!(utc(UNIX_EPOCH), "1970-01-01 00:00:00 UTC");
        let start_of_2024 = UNIX_EPOCH + Duration::from_hours(473_352);
        assert_eq!(
            utc(start_of_2024 - Duration::from_secs(1)),
            "2023-12-31 23:59:59 UTC"
        );
        assert_eq!(utc(start_of_2024), "2024-01-01 00:00:00 UTC");
    }
}
