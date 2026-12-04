//! Pure space distribution for the shell (M12 review, spec §1–3).
//!
//! Every widget that can grow or shrink describes itself with a [`Demand`]:
//! a minimum, a desired size and a cap. [`distribute`] turns the demands and
//! the space available along one axis into concrete sizes. The solver is
//! stateless, monotone and continuous, so a resize never oscillates and the
//! same input always produces the same output.
//!
//! The module is independent of egui on purpose: it is tested with plain
//! numbers, and the GUI only converts its results into widget sizes.

#![expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with `unreachable_pub`: the module is crate-internal"
)]

/// A widget's size demand along one axis.
///
/// The constructor enforces `0 ≤ min ≤ desired ≤ cap`; `desired` is never
/// zero, so an element with no preferred size still grows in the cap phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Demand {
    /// Smallest size the widget accepts.
    pub(crate) min: f32,
    /// Size the widget wants when there is enough room.
    pub(crate) desired: f32,
    /// Largest size the widget accepts; may be infinite.
    pub(crate) cap: f32,
}

/// Smallest desired size, so `desired = 0` still scales in the cap phase.
const MIN_DESIRED: f32 = 1.0e-3;

impl Demand {
    /// A demand with the invariants clamped and checked.
    ///
    /// Violating inputs are clamped instead of panicking in release builds;
    /// the debug assertion catches a caller that got the order wrong.
    #[must_use]
    pub(crate) fn new(min: f32, desired: f32, cap: f32) -> Self {
        let min = min.max(0.0);
        let desired = desired.max(min).max(MIN_DESIRED);
        let cap = cap.max(desired);
        debug_assert!(
            min.is_finite() && desired.is_finite(),
            "a finite demand is required"
        );
        Self { min, desired, cap }
    }
}

/// Sizes of `items` along one axis for `total` available points.
///
/// The result follows the spec's four phases: every minimum when the space does
/// not even fit them, a linear interpolation between minimum and desire when it
/// fits the desires, a common scale above the desires while respecting the
/// caps, and the caps themselves when the total exceeds them. The returned
/// sizes sum to `clamp(total, Σmin, Σcap)` up to floating-point error.
#[must_use]
pub(crate) fn distribute(items: &[Demand], total: f32) -> Vec<f32> {
    if items.is_empty() {
        return Vec::new();
    }
    // A non-finite total cannot produce a finite layout; treat it as the
    // largest representable total instead of leaking `inf` into every widget.
    let total = if total.is_finite() {
        total.max(0.0)
    } else {
        f32::MAX
    };
    let sum_min: f32 = items.iter().map(|item| item.min).sum();
    if total <= sum_min {
        return items.iter().map(|item| item.min).collect();
    }
    let sum_desired: f32 = items.iter().map(|item| item.desired).sum();
    if total <= sum_desired {
        let span = sum_desired - sum_min;
        let t = if span > 0.0 {
            (total - sum_min) / span
        } else {
            1.0
        };
        return items
            .iter()
            .map(|item| (item.desired - item.min).mul_add(t, item.min))
            .collect();
    }
    let sum_cap: f32 = items.iter().map(|item| item.cap).sum();
    if total >= sum_cap {
        return items.iter().map(|item| item.cap).collect();
    }
    let scale = solve_scale(items, total);
    items
        .iter()
        .map(|item| (item.desired * scale).min(item.cap))
        .collect()
}

/// Sum of the capped sizes at `scale`.
fn sum_at(items: &[Demand], scale: f32) -> f32 {
    items
        .iter()
        .map(|item| (item.desired * scale).min(item.cap))
        .sum()
}

/// The common scale above the desires whose capped sum reaches `target`.
///
/// The capped sum is monotone in the scale, so a bisection is enough; the
/// initial bracket doubles until it contains the target.
fn solve_scale(items: &[Demand], target: f32) -> f32 {
    let mut high = 2.0_f32;
    for _ in 0..128 {
        if sum_at(items, high) >= target {
            break;
        }
        high *= 2.0;
        if !high.is_finite() {
            return high;
        }
    }
    let mut low = 1.0_f32;
    for _ in 0..60 {
        let middle = low + (high - low) / 2.0;
        if sum_at(items, middle) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    high
}

/// Aggregates the demands of a row (width) or stack (height) (spec §3).
///
/// The sizes add up along the main axis, and `gap` is counted between the
/// children.
#[must_use]
pub(crate) fn main_axis(items: &[Demand], gap: f32) -> Demand {
    let count = items.len();
    let gaps = gap * u16::try_from(count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    Demand::new(
        items.iter().map(|item| item.min).sum::<f32>() + gaps,
        items.iter().map(|item| item.desired).sum::<f32>() + gaps,
        items.iter().map(|item| item.cap).sum::<f32>() + gaps,
    )
}

/// Aggregates the demands of a container along its cross axis (spec §3).
///
/// The container must fit the widest child; each child keeps its own cross
/// size. That is the independent policy, which the dock panes use: every pane
/// is its own resizable column, so no common stretch size is imposed.
#[must_use]
pub(crate) fn cross_axis(items: &[Demand]) -> Demand {
    let min = items.iter().map(|item| item.min).fold(0.0, f32::max);
    let desired = items.iter().map(|item| item.desired).fold(0.0, f32::max);
    let cap = items.iter().map(|item| item.cap).fold(0.0, f32::max);
    Demand::new(min, desired, cap)
}

/// Rounds sizes to whole points with the largest-remainder method (spec §2).
///
/// The rounded sizes keep the rounded total, so no gap appears between columns.
#[must_use]
pub(crate) fn round_to_pixels(sizes: &[f32]) -> Vec<f32> {
    let floors: Vec<f32> = sizes.iter().map(|size| size.max(0.0).floor()).collect();
    let target = sizes.iter().map(|size| size.max(0.0)).sum::<f32>().round();
    let mut remainder = target - floors.iter().sum::<f32>();
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&left, &right| {
        let left_fraction = sizes[left] - floors[left];
        let right_fraction = sizes[right] - floors[right];
        right_fraction
            .total_cmp(&left_fraction)
            .then(left.cmp(&right))
    });
    let mut rounded = floors;
    for index in order {
        if remainder < 1.0 {
            break;
        }
        rounded[index] += 1.0;
        remainder -= 1.0;
    }
    rounded
}

#[cfg(test)]
mod tests {
    use super::{Demand, cross_axis, distribute, main_axis, round_to_pixels};

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.01
    }

    fn sum(sizes: &[f32]) -> f32 {
        sizes.iter().sum()
    }

    #[test]
    fn empty_and_single_item() {
        assert_eq!(distribute(&[], 100.0).len(), 0);
        let one = [Demand::new(10.0, 20.0, f32::INFINITY)];
        assert!(close(distribute(&one, 5.0)[0], 10.0));
        assert!(close(distribute(&one, 15.0)[0], 15.0));
        assert!(close(distribute(&one, 50.0)[0], 50.0));
    }

    #[test]
    fn below_the_minima_every_item_keeps_its_minimum() {
        let items = [Demand::new(10.0, 30.0, 40.0), Demand::new(20.0, 50.0, 60.0)];
        assert_eq!(distribute(&items, 10.0), vec![10.0, 20.0]);
    }

    #[test]
    fn between_minima_and_desires_is_linear_and_exact() {
        let items = [Demand::new(10.0, 30.0, 40.0), Demand::new(20.0, 50.0, 60.0)];
        let sizes = distribute(&items, 55.0);
        assert!(close(sum(&sizes), 55.0));
        assert!(sizes[0] >= 10.0 && sizes[0] <= 30.0);
        assert!(sizes[1] >= 20.0 && sizes[1] <= 50.0);
        // Halfway through the span: each item gets half of its own span.
        assert!(close(sizes[0], 20.0));
        assert!(close(sizes[1], 35.0));
    }

    #[test]
    fn above_the_desires_respects_caps_and_fills_the_total() {
        let items = [
            Demand::new(10.0, 20.0, 30.0),
            Demand::new(10.0, 20.0, f32::INFINITY),
        ];
        let sizes = distribute(&items, 100.0);
        assert!(close(sizes[0], 30.0));
        assert!(close(sizes[1], 70.0));
        assert!(close(sum(&sizes), 100.0));
    }

    #[test]
    fn total_above_the_caps_leaves_the_slack() {
        let items = [Demand::new(10.0, 20.0, 30.0), Demand::new(10.0, 20.0, 30.0)];
        assert_eq!(distribute(&items, 200.0), vec![30.0, 30.0]);
    }

    #[test]
    fn growth_is_monotone_and_the_sum_is_clamped() {
        let items = [
            Demand::new(0.0, 10.0, f32::INFINITY),
            Demand::new(5.0, 40.0, 50.0),
            Demand::new(20.0, 20.0, 20.0),
        ];
        let mut previous = vec![0.0_f32; items.len()];
        for step in 0..=400 {
            let total = f32::from(u16::try_from(step).unwrap_or(u16::MAX));
            let sizes = distribute(&items, total);
            for (index, size) in sizes.iter().enumerate() {
                assert!(*size >= previous[index] - 0.001);
                assert!(*size >= items[index].min - 0.001);
                assert!(*size <= items[index].cap + 0.001);
            }
            previous = sizes.clone();
            let sum_min: f32 = items.iter().map(|item| item.min).sum();
            let sum_cap: f32 = items.iter().map(|item| item.cap).sum();
            let expected = total.clamp(sum_min, sum_cap);
            assert!(
                close(sum(&sizes), expected),
                "total {total}: {} vs {expected}",
                sum(&sizes)
            );
        }
    }

    #[test]
    fn zero_desire_still_grows_in_the_cap_phase() {
        let items = [Demand::new(0.0, 0.0, f32::INFINITY)];
        let sizes = distribute(&items, 50.0);
        assert!(close(sizes[0], 50.0));
    }

    #[test]
    fn main_axis_sums_and_counts_the_gaps() {
        let items = [Demand::new(10.0, 20.0, 30.0), Demand::new(5.0, 15.0, 25.0)];
        let total = main_axis(&items, 4.0);
        assert!(close(total.min, 19.0));
        assert!(close(total.desired, 39.0));
        assert!(close(total.cap, 59.0));
    }

    #[test]
    fn cross_axis_takes_the_widest_child() {
        let items = [Demand::new(10.0, 30.0, 60.0), Demand::new(20.0, 50.0, 80.0)];
        let total = cross_axis(&items);
        assert!(close(total.min, 20.0));
        assert!(close(total.desired, 50.0));
        assert!(close(total.cap, 80.0));
    }

    #[test]
    fn rounding_keeps_the_rounded_total() {
        let rounded = round_to_pixels(&[10.4, 20.4, 30.2]);
        assert_eq!(rounded, vec![11.0, 20.0, 30.0]);
        assert!(close(sum(&rounded), 61.0));
        let rounded = round_to_pixels(&[1.5, 1.5]);
        assert!(close(sum(&rounded), 3.0));
        assert!(rounded.iter().all(|size| (*size - 1.5).abs() < 0.6));
    }
}
