//! Timestamp conversion.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Converts a Unix timestamp (`seconds` since the epoch, which may be
/// negative, plus `nanos` in `0..1_000_000_000`) to a [`SystemTime`].
///
/// Returns `None` if `nanos` is out of range or the result is not
/// representable.
#[must_use]
pub fn system_time(seconds: i64, nanos: u32) -> Option<SystemTime> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(seconds.unsigned_abs(), nanos))
    } else {
        // Negative seconds with positive nanos: (-s) seconds minus nanos.
        UNIX_EPOCH
            .checked_sub(Duration::new(seconds.unsigned_abs(), 0))?
            .checked_add(Duration::new(0, nanos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_positive_zero_and_negative() {
        assert_eq!(system_time(0, 0), Some(UNIX_EPOCH));
        assert_eq!(
            system_time(10, 500),
            Some(UNIX_EPOCH + Duration::new(10, 500))
        );
        assert_eq!(
            system_time(-1, 500_000_000),
            Some(UNIX_EPOCH - Duration::from_millis(500))
        );
    }

    #[test]
    fn rejects_bad_nanos() {
        assert_eq!(system_time(1, 1_000_000_000), None);
    }
}
