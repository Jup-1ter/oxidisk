//! Display formatting for the status bar and the details panel.
//!
//! Sizes use binary units, durations stay in seconds or milliseconds, and
//! timestamps are rendered in UTC without a date library.

use std::ops::RangeInclusive;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_app::AgeEstimate;
use disk_app::text;

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/// Largest byte value the filter editors accept, as a point value.
///
/// This is 2^64, the smallest point value above `u64::MAX`; converting back
/// saturates at `u64::MAX`.
#[expect(
    clippy::lossy_float_literal,
    reason = "2^64 is exactly representable; the lint compares the text with u64::MAX"
)]
pub const MAX_SIZE: f64 = 18_446_744_073_709_551_616.0;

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

/// Splits `text` into a non-negative number and its unit suffix.
///
/// A comma is accepted as the decimal separator, so both `1.5M` and `1,5 МБ`
/// parse. The unit is returned verbatim and matched case-insensitively by the
/// caller.
fn split_quantity(text: &str) -> Option<(f64, &str)> {
    let text = text.trim();
    let mut end = 0;
    for (index, character) in text.char_indices() {
        if character.is_ascii_digit() || character == '.' || character == ',' {
            end = index + character.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let number = text[..end].replace(',', ".");
    let value = number.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some((value, text[end..].trim()))
}

/// Multiplier of a size unit spelling; binary powers, matching [`bytes`].
///
/// Accepts the short, long and binary spellings in Latin and Cyrillic
/// (`M`, `MB`, `MiB`, `М`, `МБ`), case-insensitively (FIND-002, T12.4).
fn size_multiplier(unit: &str) -> Option<f64> {
    let power = match unit.to_lowercase().as_str() {
        "" | "b" | "б" => 0,
        "k" | "kb" | "kib" | "к" | "кб" | "киб" => 1,
        "m" | "mb" | "mib" | "м" | "мб" | "миб" => 2,
        "g" | "gb" | "gib" | "г" | "гб" | "гиб" => 3,
        "t" | "tb" | "tib" | "т" | "тб" | "тиб" => 4,
        "p" | "pb" | "pib" | "п" | "пб" | "пиб" => 5,
        _ => return None,
    };
    Some(1024.0_f64.powi(power))
}

/// Parses a byte count with an optional unit (FIND-002, T12.4).
///
/// `1.5M`, `1,5 МБ` and `1536` all mean 1572864 bytes. A bare number is a byte
/// count; an unknown unit is rejected so a typo cannot silently widen the
/// filter.
#[must_use]
pub fn parse_size(text: &str) -> Option<f64> {
    let (value, unit) = split_quantity(text)?;
    Some(value * size_multiplier(unit)?)
}

/// Formats a byte count for a [`egui::DragValue`] (FIND-002, T12.4).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the editor only holds finite non-negative values within MAX_SIZE"
)]
pub fn size_edit(value: f64, _decimals: RangeInclusive<usize>) -> String {
    let value = value.clamp(0.0, MAX_SIZE);
    bytes(value.round() as u64)
}

/// A size bound as the editor's point value; `None` is zero.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "filter bounds are displayed, not compared, as points"
)]
pub fn size_f64(bound: Option<u64>) -> f64 {
    bound.map_or(0.0, |value| value as f64)
}

/// The size bound behind an editor value; zero and below mean unset.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the editor clamps to the non-negative u64 range before conversion"
)]
pub fn size_bound(value: f64) -> Option<u64> {
    let rounded = value.clamp(0.0, MAX_SIZE).round();
    (rounded >= 1.0).then_some(rounded as u64)
}

/// Multiplier of a time unit spelling, in days (FIND-002, T12.4).
fn days_multiplier(unit: &str) -> Option<f64> {
    let multiplier = match unit.to_lowercase().as_str() {
        "" | "d" | "day" | "days" | "д" | "дн" | "день" | "дня" | "дней" => 1.0,
        "w" | "week" | "weeks" | "н" | "нед" | "неделя" | "недели" | "недель" => {
            7.0
        }
        "mo" | "mon" | "month" | "months" | "мес" | "месяц" | "месяца" | "месяцев" => {
            30.0
        }
        "y" | "yr" | "year" | "years" | "г" | "год" | "года" | "лет" => 365.0,
        _ => return None,
    };
    Some(multiplier)
}

/// Parses an age in days with an optional unit (FIND-002, T12.4).
///
/// `2w`, `3 месяца` and `14` all mean fourteen days. A bare number is days;
/// an unknown unit is rejected.
#[must_use]
pub fn parse_days(text: &str) -> Option<f64> {
    let (value, unit) = split_quantity(text)?;
    Some(value * days_multiplier(unit)?)
}

/// Formats an age in days for a [`egui::DragValue`] (FIND-002, T12.4).
///
/// Exact weeks, months and years are shown in their unit; everything else
/// stays in days.
#[must_use]
pub fn days_edit(value: f64, _decimals: RangeInclusive<usize>) -> String {
    let days = value.max(0.0).round();
    let (amount, unit) = if days >= 365.0 && (days % 365.0).abs() < 0.5 {
        (days / 365.0, "y")
    } else if days >= 30.0 && (days % 30.0).abs() < 0.5 {
        (days / 30.0, "mo")
    } else if days >= 7.0 && (days % 7.0).abs() < 0.5 {
        (days / 7.0, "w")
    } else {
        (days, "d")
    };
    format!("{amount:.0} {unit}")
}

/// A day count as the editor's point value.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "filter bounds are displayed, not compared, as points"
)]
pub const fn days_f64(days: u64) -> f64 {
    days as f64
}

/// The day bound behind an editor value; zero and below mean unset.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the editor clamps to the non-negative u64 range before conversion"
)]
pub fn days_bound(value: f64) -> Option<u64> {
    let rounded = value.clamp(0.0, MAX_SIZE).round();
    (rounded >= 1.0).then_some(rounded as u64)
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

    // covers: FIND-002
    #[test]
    fn size_parser_accepts_the_documented_unit_spellings() {
        let mega = 1024.0 * 1024.0;
        for text in [
            "1M", "1m", "1MB", "1mb", "1MiB", "1mib", "1 МБ", "1 мб", "1М", "1м",
        ] {
            assert_eq!(parse_size(text), Some(mega), "{text}");
        }
        assert_eq!(parse_size("1,5M"), Some(1.5 * mega));
        assert_eq!(parse_size("1.5 M"), Some(1.5 * mega));
        assert_eq!(parse_size("512"), Some(512.0));
        assert_eq!(parse_size("512 B"), Some(512.0));
        assert_eq!(parse_size("2K"), Some(2048.0));
        assert_eq!(parse_size("1G"), Some(1024.0 * mega));
        assert_eq!(parse_size("1T"), Some(1024.0 * 1024.0 * mega));
        assert_eq!(parse_size("1 Б"), Some(1.0));
        assert_eq!(parse_size("1КБ"), Some(1024.0));
        assert_eq!(parse_size("1ГБ"), Some(1024.0 * 1024.0 * 1024.0));
        assert_eq!(parse_size("1ТБ"), Some(1024.0 * 1024.0 * 1024.0 * 1024.0));
    }

    // covers: FIND-002
    #[test]
    fn size_parser_rejects_unknown_units_and_negative_values() {
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("M"), None);
        assert_eq!(parse_size("-1M"), None);
        assert_eq!(parse_size("1 parsec"), None);
        assert_eq!(parse_size("1.2.3M"), None);
        assert_eq!(parse_size("inf"), None);
    }

    // covers: FIND-002
    #[test]
    fn size_editor_round_trips_and_shows_binary_units() {
        assert_eq!(size_edit(1_572_864.0, 0..=2), "1.5 MiB");
        assert_eq!(size_edit(0.0, 0..=2), "0 B");
        assert_eq!(size_bound(1.5 * 1024.0 * 1024.0), Some(1_572_864));
        assert_eq!(size_bound(0.0), None);
        assert_eq!(size_f64(Some(1024)), 1024.0);
        assert_eq!(size_f64(None), 0.0);
        assert_eq!(size_bound(MAX_SIZE), Some(u64::MAX));
    }

    // covers: FIND-002
    #[test]
    fn days_parser_accepts_the_documented_unit_spellings() {
        for text in [
            "1d",
            "1D",
            "1 day",
            "1 days",
            "1д",
            "1 день",
            "1 дня",
            "1 дней",
        ] {
            assert_eq!(parse_days(text), Some(1.0), "{text}");
        }
        assert_eq!(parse_days("2w"), Some(14.0));
        assert_eq!(parse_days("2 недели"), Some(14.0));
        assert_eq!(parse_days("3mo"), Some(90.0));
        assert_eq!(parse_days("3 месяца"), Some(90.0));
        assert_eq!(parse_days("1y"), Some(365.0));
        assert_eq!(parse_days("1 год"), Some(365.0));
        assert_eq!(parse_days("1,5w"), Some(10.5));
        assert_eq!(parse_days("5"), Some(5.0));
        assert_eq!(parse_days("5 parsecs"), None);
    }

    // covers: FIND-002
    #[test]
    fn days_editor_round_trips() {
        assert_eq!(days_edit(14.0, 0..=0), "2 w");
        assert_eq!(days_edit(90.0, 0..=0), "3 mo");
        assert_eq!(days_edit(365.0, 0..=0), "1 y");
        assert_eq!(days_edit(5.0, 0..=0), "5 d");
        assert_eq!(days_edit(400.0, 0..=0), "400 d");
        assert_eq!(days_bound(14.0), Some(14));
        assert_eq!(days_bound(0.0), None);
        assert_eq!(days_f64(14), 14.0);
    }
}
