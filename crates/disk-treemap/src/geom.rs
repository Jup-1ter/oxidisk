//! Geometry primitives and level-of-detail settings.

use crate::num::{px_to_f32, round_px};

/// A point in layout space, in pixels. `x` grows rightwards and `y` downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

impl Point {
    /// Creates a point.
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned rectangle stored as its two corners, in pixels.
///
/// Storing corners (not origin plus size) makes shared edges bit-identical between neighbours,
/// so a hit test never falls into a gap or an overlap caused by `x + w` rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Top-left corner (smallest coordinates).
    pub min: Point,
    /// Bottom-right corner (largest coordinates), exclusive for hit testing.
    pub max: Point,
}

impl Rect {
    /// Creates a rectangle from its origin and size.
    ///
    /// The corner `max` is computed as `x + w` in `f32`; layout results use exactly
    /// representable shared edges instead (see [`Rect`]).
    #[must_use]
    pub const fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            min: Point::new(x, y),
            max: Point::new(x + w, y + h),
        }
    }

    /// Width in pixels (`max.x - min.x`).
    #[must_use]
    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    /// Height in pixels (`max.y - min.y`).
    #[must_use]
    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    /// Area in square pixels, computed in `f64`. Zero for inverted rectangles.
    #[must_use]
    pub fn area(&self) -> f64 {
        let w = f64::from(self.max.x) - f64::from(self.min.x);
        let h = f64::from(self.max.y) - f64::from(self.min.y);
        w.max(0.0) * h.max(0.0)
    }

    /// Whether the point lies inside. The test is half-open (`min` inclusive, `max`
    /// exclusive) so a point on an edge shared by two siblings belongs to exactly one.
    #[must_use]
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
    }

    /// Whether `other` lies fully inside `self` (edges may touch).
    #[must_use]
    pub fn contains_rect(&self, other: &Self) -> bool {
        other.min.x >= self.min.x
            && other.min.y >= self.min.y
            && other.max.x <= self.max.x
            && other.max.y <= self.max.y
    }

    /// Whether all coordinates are finite and the size is strictly positive.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.min.x.is_finite()
            && self.min.y.is_finite()
            && self.max.x.is_finite()
            && self.max.y.is_finite()
            && self.max.x > self.min.x
            && self.max.y > self.min.y
    }

    /// Whole-pixel key `[x, y, w, h]` with each value rounded to the nearest pixel.
    pub(crate) fn pixel_key(&self) -> [i32; 4] {
        let x = round_px(self.min.x);
        let y = round_px(self.min.y);
        let w = round_px(self.width());
        let h = round_px(self.height());
        [x, y, w, h]
    }

    /// Inverse of [`Rect::pixel_key`].
    pub(crate) fn from_pixel_key([x, y, w, h]: [i32; 4]) -> Self {
        Self {
            min: Point::new(px_to_f32(x), px_to_f32(y)),
            max: Point::new(
                px_to_f32(x.saturating_add(w)),
                px_to_f32(y.saturating_add(h)),
            ),
        }
    }
}

/// Level-of-detail settings (MAP-005). They bound the work to the number of *visible* cells.
///
/// Geometry of a branch cell: the children share the cell rectangle shrunk by `padding_px` on
/// every side, with an additional `header_px` strip reserved along the top (for a label).
///
/// ```
/// use disk_treemap::Lod;
/// let lod = Lod::default();
/// assert_eq!(lod.max_depth, 16);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lod {
    /// Deepest level that is expanded into children. The root has depth 0, so
    /// `max_depth = 0` yields the root cell only. Default: 16.
    pub max_depth: u16,
    /// Minimum edge length in pixels of a drawn cell. A node is not expanded when the area
    /// available for its children has a side shorter than this, and siblings whose ideal area
    /// is below `min_cell_px²` are merged into one [`CellKind::Other`](crate::CellKind::Other)
    /// cell. `0` disables merging. Default: 4.0.
    pub min_cell_px: f32,
    /// Gap between a branch's border and its children, on all four sides. Default: 2.0.
    pub padding_px: f32,
    /// Extra strip along the top of a branch reserved for its label. Default: 14.0.
    pub header_px: f32,
}

impl Default for Lod {
    fn default() -> Self {
        Self {
            max_depth: 16,
            min_cell_px: 4.0,
            padding_px: 2.0,
            header_px: 14.0,
        }
    }
}
