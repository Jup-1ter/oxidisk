//! Window-size rules of the shell, as pure functions.
//!
//! Nothing here touches egui: the shell asks which arrangement a window width
//! calls for and which tree columns fit a pane, so every breakpoint is a plain
//! number that a test can check.

#![expect(
    clippy::redundant_pub_crate,
    reason = "private module: `pub(crate)` documents the surface the window uses"
)]

use disk_app::Column;

/// Width below which the panes stack vertically (map above, tree below).
pub(crate) const COMPACT_BELOW: f32 = 760.0;

/// Width from which the details pane gets a column of its own.
pub(crate) const WIDE_FROM: f32 = 1180.0;

/// Narrowest the treemap column may become.
pub(crate) const MIN_MAP_WIDTH: f32 = 260.0;

/// Shortest the treemap may become when the panes are stacked.
pub(crate) const MIN_MAP_HEIGHT: f32 = 140.0;

/// How the main area is divided, chosen from the window width alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrangement {
    /// Tree, treemap and details side by side.
    Wide,
    /// Tree and details share a left column behind tabs; the treemap fills
    /// the rest.
    Medium,
    /// The treemap above and the tabbed tree and details pane below.
    Compact,
}

impl Arrangement {
    /// The arrangement of a window `width` points wide.
    pub(crate) fn of(width: f32) -> Self {
        if width < COMPACT_BELOW {
            Self::Compact
        } else if width < WIDE_FROM {
            Self::Medium
        } else {
            Self::Wide
        }
    }

    /// Whether the search field sits in the command bar.
    pub(crate) const fn inline_search(self) -> bool {
        !matches!(self, Self::Compact)
    }
}

/// Width of the tree pane a window of `width` points starts with.
pub(crate) fn tree_default_width(width: f32) -> f32 {
    (width * 0.32).clamp(300.0, 520.0)
}

/// Height of the bottom pane of a compact window of `height` points.
pub(crate) fn bottom_default_height(height: f32) -> f32 {
    (height * 0.42).clamp(150.0, 520.0)
}

/// Narrowest the name column may become.
pub(crate) const NAME_MIN: f32 = 150.0;

/// Gap between table columns.
pub(crate) const COLUMN_GAP: f32 = 8.0;

/// Width a data column needs for its widest ordinary value and its header.
pub(crate) const fn column_width(column: Column) -> f32 {
    match column {
        Column::Name => NAME_MIN,
        Column::Type => 64.0,
        Column::Allocated | Column::Apparent => 78.0,
        Column::Percentage => 54.0,
        Column::Files | Column::Directories => 62.0,
        Column::Modified => 84.0,
    }
}

/// Position of a column in the order columns are given up, first kept first.
const fn keep_rank(column: Column) -> u8 {
    match column {
        Column::Name => 0,
        Column::Allocated => 1,
        Column::Percentage => 2,
        Column::Files => 3,
        Column::Modified => 4,
        Column::Apparent => 5,
        Column::Directories => 6,
        Column::Type => 7,
    }
}

/// The columns of `wanted` that fit in `available` points, in `wanted` order.
///
/// A narrow pane drops the least important columns instead of squeezing the
/// name or cutting numbers short. The name is always kept.
pub(crate) fn fitting_columns(wanted: &[Column], available: f32) -> Vec<Column> {
    let mut kept: Vec<Column> = wanted.to_vec();
    let needed = |columns: &[Column]| -> f32 {
        let data: Vec<f32> = columns
            .iter()
            .filter(|column| **column != Column::Name)
            .map(|column| column_width(*column))
            .collect();
        NAME_MIN + data.iter().map(|width| width + COLUMN_GAP).sum::<f32>()
    };
    loop {
        if needed(&kept) <= available {
            break;
        }
        let Some((index, _)) = kept
            .iter()
            .enumerate()
            .filter(|(_, column)| **column != Column::Name)
            .max_by_key(|(_, column)| keep_rank(**column))
        else {
            break;
        };
        kept.remove(index);
    }
    kept
}

/// Index of the first breadcrumb that is shown when `widths` (one per
/// crumb) must fit in `available` points.
///
/// The last crumb is always shown. Earlier ones are added right to left while
/// they fit, leaving room for the "…" entry that stands for the hidden ones.
pub(crate) fn first_visible_crumb(
    widths: &[f32],
    available: f32,
    separator: f32,
    ellipsis: f32,
) -> usize {
    let Some(last) = widths.len().checked_sub(1) else {
        return 0;
    };
    let total: f32 = widths.iter().map(|width| width + separator).sum::<f32>() - separator;
    if total <= available {
        return 0;
    }
    let mut first = last;
    let mut used = widths[last];
    while first > 0 {
        let candidate = widths[first - 1];
        let reserve = if first - 1 > 0 {
            ellipsis + separator
        } else {
            0.0
        };
        if used + separator + candidate + reserve > available {
            break;
        }
        used += separator + candidate;
        first -= 1;
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: UX-001
    #[test]
    fn arrangement_follows_the_width() {
        assert_eq!(Arrangement::of(480.0), Arrangement::Compact);
        assert_eq!(Arrangement::of(COMPACT_BELOW - 0.1), Arrangement::Compact);
        assert_eq!(Arrangement::of(COMPACT_BELOW), Arrangement::Medium);
        assert_eq!(Arrangement::of(WIDE_FROM - 0.1), Arrangement::Medium);
        assert_eq!(Arrangement::of(WIDE_FROM), Arrangement::Wide);
        assert_eq!(Arrangement::of(3840.0), Arrangement::Wide);
    }

    #[test]
    fn only_compact_windows_move_the_search_out_of_the_bar() {
        assert!(Arrangement::Wide.inline_search());
        assert!(Arrangement::Medium.inline_search());
        assert!(!Arrangement::Compact.inline_search());
    }

    #[test]
    fn narrow_panes_drop_the_least_important_columns_first() {
        let all = Column::ALL.to_vec();
        let wide = fitting_columns(&all, 2000.0);
        assert_eq!(wide, all);

        let narrow = fitting_columns(&all, NAME_MIN + 180.0);
        assert!(narrow.contains(&Column::Name));
        assert!(narrow.contains(&Column::Allocated));
        assert!(!narrow.contains(&Column::Type));
        assert!(!narrow.contains(&Column::Directories));

        let tiny = fitting_columns(&all, 10.0);
        assert_eq!(tiny, vec![Column::Name]);
    }

    #[test]
    fn breadcrumbs_keep_the_last_and_hide_from_the_left() {
        let widths = [40.0, 50.0, 60.0, 70.0];
        assert_eq!(first_visible_crumb(&widths, 400.0, 10.0, 20.0), 0);
        // 70 + 10 + 60 + (20 + 10) = 170 fits, adding 50 more does not.
        assert_eq!(first_visible_crumb(&widths, 180.0, 10.0, 20.0), 2);
        assert_eq!(first_visible_crumb(&widths, 10.0, 10.0, 20.0), 3);
        assert_eq!(first_visible_crumb(&[], 10.0, 10.0, 20.0), 0);
    }

    #[test]
    fn user_order_is_kept() {
        let wanted = vec![Column::Modified, Column::Name, Column::Allocated];
        assert_eq!(fitting_columns(&wanted, 2000.0), wanted);
    }
}
