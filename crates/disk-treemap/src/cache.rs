//! Memoization of layouts (architecture §6).

use std::sync::Arc;

use crate::geom::{Lod, Rect};
use crate::layout::{Layout, WeightTree, layout};

/// Default number of layouts kept by [`LayoutCache::default`].
const DEFAULT_CAPACITY: usize = 4;

struct Key<Id, M> {
    root: Id,
    bounds: [i32; 4],
    metric: M,
    lod: Lod,
}

impl<Id: PartialEq, M: PartialEq> Key<Id, M> {
    fn matches(&self, other: &Self) -> bool {
        self.root == other.root
            && self.bounds == other.bounds
            && self.metric == other.metric
            && self.lod == other.lod
    }
}

type Entry<Id, M> = (Key<Id, M>, Arc<Layout<Id>>);

/// A small least-recently-used cache of [`Layout`]s keyed by
/// `(root, bounds rounded to whole pixels, metric tag, lod)`.
///
/// * **Bounds are rounded** (origin and size, to the nearest pixel) and the layout is computed
///   for the rounded rectangle, so equal keys always mean equal layouts.
/// * **The metric tag is opaque.** The caller supplies any `Eq` value identifying the weight
///   function (for example an area-metric enum, combined with a snapshot generation).
/// * **Not inputs:** selection, hover and mark overlays are drawn on top of a layout and never
///   invalidate it. The cache cannot see changes inside the tree; when the underlying data
///   changes, call [`LayoutCache::clear`] or change the tag.
/// * Entries are shared as [`Arc`], so a renderer can keep using a layout while the cache
///   moves on, for example during a resize.
pub struct LayoutCache<Id, M> {
    capacity: usize,
    /// Least recently used first.
    entries: Vec<Entry<Id, M>>,
}

impl<Id, M> LayoutCache<Id, M> {
    /// Creates a cache holding at most `capacity` layouts (at least one).
    #[must_use]
    pub const fn new(capacity: usize) -> Self {
        Self {
            capacity: if capacity == 0 { 1 } else { capacity },
            entries: Vec::new(),
        }
    }

    /// Number of cached layouts.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds no layouts.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops every cached layout. Call when the tree's contents change.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<Id, M> Default for LayoutCache<Id, M> {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl<Id, M> LayoutCache<Id, M>
where
    Id: Copy + Eq + std::hash::Hash,
    M: Eq,
{
    /// Returns the layout for the key, computing and storing it on a miss.
    ///
    /// `bounds` is rounded to whole pixels before lookup and layout; see [`LayoutCache`].
    pub fn get_or_layout<T>(
        &mut self,
        tree: &T,
        root: Id,
        bounds: Rect,
        metric: M,
        lod: &Lod,
    ) -> Arc<Layout<Id>>
    where
        T: WeightTree<Id = Id>,
    {
        let pixels = bounds.pixel_key();
        let key = Key {
            root,
            bounds: pixels,
            metric,
            lod: *lod,
        };
        if let Some(pos) = self.entries.iter().position(|(k, _)| k.matches(&key)) {
            let entry = self.entries.remove(pos);
            let layout = Arc::clone(&entry.1);
            self.entries.push(entry);
            return layout;
        }
        let computed = Arc::new(layout(tree, root, Rect::from_pixel_key(pixels), lod));
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push((key, Arc::clone(&computed)));
        computed
    }
}
