//! Deliberate numeric conversions. Every lossy cast in the crate lives here.

/// Converts a weight or count to `f64`.
///
/// Values above 2^53 lose low bits (relative error below 1.2e-16), which is irrelevant for
/// pixel geometry.
#[expect(
    clippy::cast_precision_loss,
    reason = "weights above 2^53 lose low bits; the relative error is far below pixel precision"
)]
pub(crate) const fn weight_to_f64(weight: u64) -> f64 {
    weight as f64
}

/// Rounds an `f64` coordinate to the nearest `f32` (ties to even), saturating to infinity
/// for values beyond the `f32` range. Rounding to nearest is monotone, which keeps nested
/// rectangles nested after conversion.
#[expect(
    clippy::cast_possible_truncation,
    reason = "round-to-nearest f64 to f32 is the intended, documented rounding"
)]
pub(crate) const fn to_f32(value: f64) -> f32 {
    value as f32
}

/// Rounds a pixel value to the nearest whole pixel (ties away from zero).
///
/// Non-finite input maps to 0 and out-of-range input saturates at ±1e9, far beyond any
/// real screen.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is rounded and clamped to ±1e9 first, so the cast cannot overflow"
)]
pub(crate) fn round_px(value: f32) -> i32 {
    const LIMIT: f32 = 1.0e9;
    if value.is_finite() {
        value.round().clamp(-LIMIT, LIMIT) as i32
    } else {
        0
    }
}

/// Converts a whole-pixel value back to `f32`. Exact for the `±2^24` range of real screens;
/// larger values round to the nearest `f32`.
pub(crate) fn px_to_f32(value: i32) -> f32 {
    to_f32(f64::from(value))
}
