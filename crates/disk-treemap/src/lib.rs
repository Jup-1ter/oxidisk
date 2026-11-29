//! Pure treemap layout and hit testing (architecture §6).
//!
//! Depends on `std` only; knows nothing about the snapshot model. The caller describes its
//! hierarchy through [`WeightTree`], calls [`layout`] with pixel bounds and a [`Lod`], and
//! receives a [`Layout`]: a flat list of [`Cell`]s (parents before children) that supports
//! hit testing, node-to-rectangle lookup and ancestor lookup. [`LayoutCache`] memoizes layouts
//! per `(root, bounds, metric, lod)`; selection and hover are not inputs and never invalidate it.
//!
//! # Design notes
//!
//! * **Coordinates are `f32` pixels.** That is what GUI toolkits and GPUs consume, and layout
//!   needs far less precision than `f32` offers at screen sizes (about 0.001 px at 8192 px).
//!   All arithmetic runs in `f64` and is rounded once per edge, so rectangles that share an edge
//!   in exact arithmetic share the identical `f32` edge, and rounding (being monotone) never
//!   moves a child outside its parent.
//! * **Rectangles are fractional.** Areas are proportional to weight up to `f32` rounding; the
//!   renderer decides how to snap edges to device pixels.
//! * **Weights are `u64`** (bytes, counts). Unknown values must be filtered out by the caller
//!   before they reach the engine; a weight of zero means "not shown".
//!
//! Requirements covered: MAP-004, MAP-005, PERF-004.

mod cache;
mod geom;
mod layout;
// Crate-internal items of a private module must be `pub(crate)` for rustc's `unreachable_pub`,
// which clippy's `redundant_pub_crate` contradicts.
#[expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with rustc `unreachable_pub` for crate-internal items"
)]
mod num;
#[expect(
    clippy::redundant_pub_crate,
    reason = "conflicts with rustc `unreachable_pub` for crate-internal items"
)]
mod squarify;

pub use cache::LayoutCache;
pub use geom::{Lod, Point, Rect};
pub use layout::{Cell, CellKind, Layout, WeightTree, layout};
