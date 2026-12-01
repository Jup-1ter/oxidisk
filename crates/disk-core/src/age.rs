//! Age model (ADR-0007): fixed buckets, the additive per-directory
//! histogram and its derived values.
//!
//! Ages are whole seconds between the snapshot's reference time (scan start)
//! and an entry's mtime. Only non-directory unique inodes enter a histogram,
//! the same set as `inodes` (METR-032, ADR-0007 §4); an entry of unknown
//! allocated size still counts as a file but adds 0 bytes.

use std::time::SystemTime;

/// Number of age buckets, the last one being "≥ 5 years".
pub const BUCKET_COUNT: usize = 9;

/// Exclusive upper bounds of the first eight buckets, in seconds.
pub const BUCKET_BOUNDS: [u64; BUCKET_COUNT - 1] = [
    86_400,      // < 1 day
    604_800,     // < 1 week
    2_592_000,   // < 1 month (30 d)
    7_862_400,   // < 3 months (91 d)
    15_724_800,  // < 6 months (182 d)
    31_536_000,  // < 1 year (365 d)
    63_072_000,  // < 2 years (730 d)
    157_766_400, // < 5 years (1826 d)
];

/// Labels of the nine buckets, index-aligned with [`AgeHist::alloc`].
pub const BUCKET_LABELS: [&str; BUCKET_COUNT] = [
    "< 1 day",
    "< 1 week",
    "< 1 month",
    "< 3 months",
    "< 6 months",
    "< 1 year",
    "< 2 years",
    "< 5 years",
    "≥ 5 years",
];

/// Bucket of an age in seconds.
///
/// Negative ages (mtime after the reference time) fall into the first bucket;
/// they are also counted in [`AgeHist::future_files`].
#[must_use]
pub fn bucket_of(age_secs: i64) -> usize {
    if age_secs <= 0 {
        return 0;
    }
    let age = u64::try_from(age_secs).unwrap_or(u64::MAX);
    BUCKET_BOUNDS
        .iter()
        .position(|&bound| age < bound)
        .unwrap_or(BUCKET_COUNT - 1)
}

/// Additive age histogram of a directory subtree (ADR-0007 §5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgeHist {
    /// Allocated bytes per bucket, index-aligned with [`BUCKET_LABELS`].
    pub alloc: [u64; BUCKET_COUNT],
    /// Counted names (unique inodes) per bucket.
    pub files: [u32; BUCKET_COUNT],
    /// Allocated bytes of entries whose age is unknown.
    pub unknown_alloc: u64,
    /// Entries whose age is unknown.
    pub unknown_files: u32,
    /// Entries with an mtime after the reference time (also in bucket 0).
    pub future_files: u32,
    /// Σ allocated × max(age, 0) over entries with a known age, in
    /// bytes·seconds; the basis of the size-weighted mean.
    pub age_weighted: u128,
}

impl AgeHist {
    /// An empty histogram.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            alloc: [0; BUCKET_COUNT],
            files: [0; BUCKET_COUNT],
            unknown_alloc: 0,
            unknown_files: 0,
            future_files: 0,
            age_weighted: 0,
        }
    }

    /// Adds one entry that carries bytes: its allocated size (unknown = 0)
    /// and its mtime.
    pub fn add_entry(
        &mut self,
        allocated: Option<u64>,
        mtime: Option<SystemTime>,
        reference_time: SystemTime,
    ) {
        let allocated = allocated.unwrap_or(0);
        let Some(mtime) = mtime else {
            self.unknown_alloc = self.unknown_alloc.saturating_add(allocated);
            self.unknown_files = self.unknown_files.saturating_add(1);
            return;
        };
        let age = age_seconds(reference_time, mtime);
        let bucket = bucket_of(age);
        if let Some(slot) = self.alloc.get_mut(bucket) {
            *slot = slot.saturating_add(allocated);
        }
        if let Some(slot) = self.files.get_mut(bucket) {
            *slot = slot.saturating_add(1);
        }
        if age < 0 {
            self.future_files = self.future_files.saturating_add(1);
        } else {
            let weighted = u128::from(allocated).saturating_mul(u128::try_from(age).unwrap_or(0));
            self.age_weighted = self.age_weighted.saturating_add(weighted);
        }
    }

    /// Adds every counter of `other` to this histogram.
    pub fn merge(&mut self, other: &Self) {
        for (slot, add) in self.alloc.iter_mut().zip(other.alloc) {
            *slot = slot.saturating_add(add);
        }
        for (slot, add) in self.files.iter_mut().zip(other.files) {
            *slot = slot.saturating_add(add);
        }
        self.unknown_alloc = self.unknown_alloc.saturating_add(other.unknown_alloc);
        self.unknown_files = self.unknown_files.saturating_add(other.unknown_files);
        self.future_files = self.future_files.saturating_add(other.future_files);
        self.age_weighted = self.age_weighted.saturating_add(other.age_weighted);
    }

    /// Known allocated bytes: the weight of [`Self::mean`] and [`Self::median`].
    #[must_use]
    pub fn known_alloc(&self) -> u64 {
        self.alloc
            .iter()
            .fold(0_u64, |sum, &bytes| sum.saturating_add(bytes))
    }

    /// Size-weighted mean age in whole seconds; `None` without known bytes
    /// (METR-033).
    #[must_use]
    pub fn mean(&self) -> Option<u64> {
        let known = self.known_alloc();
        if known == 0 {
            return None;
        }
        let mean = self.age_weighted / u128::from(known);
        Some(u64::try_from(mean).unwrap_or(u64::MAX))
    }

    /// Approximate median age: the bucket where the cumulative allocated
    /// bytes reach half, interpolated linearly (METR-033).
    ///
    /// The last bucket reports a lower bound instead of a number, because it
    /// is unbounded.
    #[must_use]
    pub fn median(&self) -> Option<AgeEstimate> {
        let total: u128 = self.alloc.iter().map(|&bytes| u128::from(bytes)).sum();
        if total == 0 {
            return None;
        }
        let target = total / 2;
        let mut cumulative = 0_u128;
        for (index, &bytes) in self.alloc.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            cumulative += u128::from(bytes);
            if cumulative < target {
                continue;
            }
            let upper = BUCKET_BOUNDS
                .get(index)
                .copied()
                .unwrap_or(BUCKET_BOUNDS[BUCKET_COUNT - 2]);
            if index >= BUCKET_COUNT - 1 {
                return Some(AgeEstimate::AtLeast(upper));
            }
            let lower = index.checked_sub(1).map_or(0, |i| BUCKET_BOUNDS[i]);
            let before = cumulative - u128::from(bytes);
            let fraction = target.saturating_sub(before);
            let width = u128::from(upper - lower);
            let offset = fraction.saturating_mul(width) / u128::from(bytes);
            let age = u128::from(lower)
                .saturating_add(offset)
                .min(u128::from(upper));
            return Some(AgeEstimate::Seconds(u64::try_from(age).unwrap_or(upper)));
        }
        // `total > 0` means the loop returned above.
        Some(AgeEstimate::AtLeast(BUCKET_BOUNDS[BUCKET_COUNT - 2]))
    }

    /// Allocated bytes in entries at least as old as `BUCKET_BOUNDS[index]`
    /// (METR-033); exact, because T lies on a bucket boundary.
    #[must_use]
    pub fn older_than(&self, bound_index: usize) -> u64 {
        self.alloc
            .iter()
            .skip(bound_index.saturating_add(1))
            .fold(0_u64, |sum, &bytes| sum.saturating_add(bytes))
    }
}

/// Derived median age (ADR-0007 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeEstimate {
    /// Approximate age in seconds, interpolated inside one bucket.
    Seconds(u64),
    /// The age is at least this many seconds (the unbounded last bucket).
    AtLeast(u64),
}

/// Whole seconds from `mtime` to `reference_time`; negative when the mtime is
/// in the future (ADR-0007 §2).
#[must_use]
pub fn age_seconds(reference_time: SystemTime, mtime: SystemTime) -> i64 {
    match reference_time.duration_since(mtime) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    const REFERENCE: SystemTime = UNIX_EPOCH;

    fn hist_of(entries: &[(u64, i64)]) -> AgeHist {
        let mut hist = AgeHist::default();
        for &(allocated, age) in entries {
            let mtime = REFERENCE
                .checked_sub(Duration::from_secs(age.unsigned_abs()))
                .unwrap_or(UNIX_EPOCH);
            let mtime = if age < 0 {
                REFERENCE + Duration::from_secs(age.unsigned_abs())
            } else {
                mtime
            };
            hist.add_entry(Some(allocated), Some(mtime), REFERENCE);
        }
        hist
    }

    #[test]
    fn bucket_bounds_are_upper_exclusive() {
        assert_eq!(bucket_of(-1), 0, "future");
        assert_eq!(bucket_of(0), 0);
        assert_eq!(bucket_of(86_399), 0);
        assert_eq!(bucket_of(86_400), 1);
        assert_eq!(bucket_of(604_799), 1);
        assert_eq!(bucket_of(604_800), 2);
        assert_eq!(bucket_of(157_766_399), 7);
        assert_eq!(bucket_of(157_766_400), 8);
        assert_eq!(bucket_of(i64::MAX), 8);
    }

    #[test]
    fn unknown_and_future_mtimes_are_kept_apart() {
        let mut hist = AgeHist::default();
        hist.add_entry(Some(100), None, REFERENCE);
        assert_eq!((hist.unknown_files, hist.unknown_alloc), (1, 100));
        assert_eq!(hist.known_alloc(), 0);

        let future = REFERENCE + Duration::from_secs(3600);
        hist.add_entry(Some(50), Some(future), REFERENCE);
        assert_eq!(hist.alloc[0], 50);
        assert_eq!(hist.files[0], 1);
        assert_eq!(hist.future_files, 1);
        assert_eq!(hist.age_weighted, 0, "future entries add no weight");
    }

    #[test]
    fn mean_is_size_weighted() {
        let hist = hist_of(&[(100, 10), (300, 20)]);
        assert_eq!(hist.mean(), Some(17));
        assert_eq!(hist.known_alloc(), 400);
    }

    #[test]
    fn median_interpolates_inside_the_reached_bucket() {
        // One entry in the "< 1 week" bucket: the median sits at its middle.
        let hist = hist_of(&[(100, 3 * 86_400)]);
        let mid = 86_400 + (604_800 - 86_400) / 2;
        assert_eq!(hist.median(), Some(AgeEstimate::Seconds(mid)));

        // Two files: exactly half the bytes are in the first bucket.
        let hist = hist_of(&[(100, 1_000), (100, 200_000)]);
        assert_eq!(hist.median(), Some(AgeEstimate::Seconds(86_400)));

        // Bytes reaching half in a later bucket use that bucket's bounds and
        // the fraction of bytes needed inside it.
        let hist = hist_of(&[(30, 1_000), (70, 10_000_000)]);
        let mid = 7_862_400 + (15_724_800 - 7_862_400) * 20 / 70;
        assert_eq!(hist.median(), Some(AgeEstimate::Seconds(mid)));

        assert_eq!(hist_of(&[]).median(), None);
    }

    #[test]
    fn median_in_the_last_bucket_is_a_lower_bound() {
        let hist = hist_of(&[(100, 400_000_000)]);
        assert_eq!(hist.median(), Some(AgeEstimate::AtLeast(157_766_400)));
    }

    #[test]
    fn older_than_sums_buckets_at_or_above_the_bound() {
        let hist = hist_of(&[
            (1, 10),          // bucket 0
            (2, 86_401),      // bucket 1
            (4, 604_801),     // bucket 2
            (8, 400_000_000), // bucket 8
        ]);
        assert_eq!(hist.older_than(0), 2 + 4 + 8);
        assert_eq!(hist.older_than(1), 4 + 8);
        assert_eq!(hist.older_than(7), 8);
        assert_eq!(hist.older_than(8), 0);
    }

    #[test]
    fn merge_is_fieldwise_addition() {
        let a = hist_of(&[(100, 10), (50, 200_000)]);
        let b = hist_of(&[(7, 400_000_000)]);
        let mut merged = a.clone();
        merged.merge(&b);
        for index in 0..BUCKET_COUNT {
            assert_eq!(merged.alloc[index], a.alloc[index] + b.alloc[index]);
            assert_eq!(merged.files[index], a.files[index] + b.files[index]);
        }
        assert_eq!(merged.age_weighted, a.age_weighted + b.age_weighted);
        assert_eq!(merged.unknown_files, 0);
        assert_eq!(merged.future_files, 0);
    }
}
