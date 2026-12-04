//! Treemap adapter and cell styling (MAP-001, MAP-002, MAP-008).
//!
//! The snapshot is exposed to [`disk_treemap`] through [`SnapshotTree`], one
//! weight function per area metric, so the layout engine stays independent of
//! the snapshot model. [`MapSettings`] holds the metric, the colour scheme and
//! the level of detail; the colour scheme never influences the layout
//! (MAP-002).

use std::cmp::Ordering;
use std::collections::HashMap;

use disk_core::age::{self, AgeEstimate, AgeHist, BUCKET_COUNT};
use disk_core::snapshot::{NodeFlags, NodeId, NodeKind, Snapshot};
use disk_core::stats::{self, MAX_EXTENSION, Stats};
use disk_treemap::{Cell, CellKind, Lod, WeightTree};
use serde::{Deserialize, Serialize};

use crate::Marks;

/// Area metric of the treemap (MAP-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Metric {
    /// Allocated bytes; the default.
    #[default]
    Allocated,
    /// Apparent bytes.
    Apparent,
    /// Number of non-directory entries in the subtree.
    Files,
    /// Allocated bytes in entries at least as old as a fixed age bound
    /// (MAP-003): exact and additive through the age histogram (METR-032).
    OlderThan,
}

/// Default index into [`disk_core::age::BUCKET_BOUNDS`] of the
/// [`Metric::OlderThan`] threshold: one year.
pub const DEFAULT_OLDER_THAN: usize = 5;

/// Largest index into [`disk_core::age::BUCKET_BOUNDS`] accepted as the
/// [`Metric::OlderThan`] threshold (five years).
pub const MAX_OLDER_THAN: usize = BUCKET_COUNT - 2;

impl Metric {
    /// Weight of `id` under this metric; zero when the node is unknown.
    ///
    /// [`Metric::OlderThan`] uses [`DEFAULT_OLDER_THAN`]; callers that offer
    /// the threshold use [`Self::weight_with`].
    #[must_use]
    pub fn weight(self, snapshot: &Snapshot, id: NodeId) -> u64 {
        self.weight_with(snapshot, id, DEFAULT_OLDER_THAN)
    }

    /// Weight of `id` under this metric with the [`Metric::OlderThan`]
    /// threshold at `older_than`, an index into [`disk_core::age::BUCKET_BOUNDS`]
    /// (MAP-003, METR-033).
    ///
    /// Directory weights come from their additive age histogram; a file
    /// contributes its own allocated bytes only when it is a counted unique
    /// inode older than the bound. Everything else is zero, so recent and
    /// unknown-age entries never become positive by accident.
    #[must_use]
    pub fn weight_with(self, snapshot: &Snapshot, id: NodeId, older_than: usize) -> u64 {
        snapshot.node(id).map_or(0, |node| match self {
            Self::Allocated => node.alloc_total(),
            Self::Apparent => node.apparent_total(),
            Self::Files => u64::from(node.files()),
            Self::OlderThan => {
                if node.kind() == NodeKind::Dir {
                    return snapshot
                        .dir_age(id)
                        .map_or(0, |histogram| histogram.older_than(older_than));
                }
                if node.inodes() != 1 {
                    return 0;
                }
                let Some(mtime) = node.mtime() else {
                    return 0;
                };
                let bucket = age::bucket_of(age::age_seconds(snapshot.reference_time(), mtime));
                if bucket > older_than {
                    snapshot.own_alloc(id).unwrap_or(0)
                } else {
                    0
                }
            }
        })
    }
}

/// Colour scheme of the treemap (MAP-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColourScheme {
    /// Colour by the type category of the name (MAP-008).
    #[default]
    Type,
    /// Colour by age bucket; directories use their median bucket (ADR-0007 §7).
    Age,
    /// Colour by the depth of the cell in the layout.
    Depth,
}

/// Treemap settings owned by the app state (ADR-0015).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapSettings {
    /// Area metric.
    pub metric: Metric,
    /// Colour scheme, independent of the metric (MAP-002).
    pub colour: ColourScheme,
    /// Level of detail (MAP-005).
    pub lod: Lod,
    /// Index into [`disk_core::age::BUCKET_BOUNDS`] of the
    /// [`Metric::OlderThan`] threshold (MAP-003).
    pub older_than: usize,
}

impl Default for MapSettings {
    fn default() -> Self {
        Self {
            metric: Metric::default(),
            colour: ColourScheme::default(),
            lod: Lod::default(),
            older_than: DEFAULT_OLDER_THAN,
        }
    }
}

/// The snapshot as a weighted hierarchy for [`disk_treemap`].
///
/// The adapter is cheap to construct: aggregates are read from the snapshot,
/// so every [`WeightTree::weight`] call is O(1).
#[derive(Debug, Clone, Copy)]
pub struct SnapshotTree<'a> {
    snapshot: &'a Snapshot,
    metric: Metric,
    older_than: usize,
}

impl<'a> SnapshotTree<'a> {
    /// Wraps `snapshot` with the weight function of `metric` and the default
    /// [`Metric::OlderThan`] threshold.
    #[must_use]
    pub const fn new(snapshot: &'a Snapshot, metric: Metric) -> Self {
        Self {
            snapshot,
            metric,
            older_than: DEFAULT_OLDER_THAN,
        }
    }

    /// Wraps `snapshot` with the weight function of `metric` and the
    /// [`Metric::OlderThan`] threshold at `older_than`, an index into
    /// [`disk_core::age::BUCKET_BOUNDS`] (MAP-003).
    #[must_use]
    pub const fn with_older_than(
        snapshot: &'a Snapshot,
        metric: Metric,
        older_than: usize,
    ) -> Self {
        Self {
            snapshot,
            metric,
            older_than,
        }
    }
}

impl WeightTree for SnapshotTree<'_> {
    type Id = NodeId;

    fn weight(&self, id: Self::Id) -> u64 {
        self.metric.weight_with(self.snapshot, id, self.older_than)
    }

    fn children(&self, id: Self::Id) -> impl Iterator<Item = Self::Id> {
        self.snapshot.children(id)
    }
}

/// An 8-bit-per-channel colour; the GUI maps it to its own type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Rgb {
    /// Creates a colour from its channels.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// An overlay drawn on top of a cell's fill (MAP-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Overlay {
    /// Nothing on top of the fill.
    None,
    /// The node is selected.
    Selection,
    /// The node is marked for deletion (CLEAN-002, CLEAN-010).
    Marked,
    /// The node's subtree was partly unreadable (SCAN-031).
    Incomplete,
}

/// How the GUI draws one cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CellStyle {
    /// Base colour.
    pub fill: Rgb,
    /// Overlay drawn on top.
    pub overlay: Overlay,
}

/// File type category derived from the extension (MAP-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    /// Compressed archives and packages.
    Archives,
    /// Raster and vector images.
    Images,
    /// Video containers.
    Video,
    /// Audio files.
    Audio,
    /// Text and office documents.
    Documents,
    /// Source code and configuration.
    Source,
    /// Executables and launchers.
    Executables,
    /// Shared and static libraries.
    Libraries,
    /// Caches, temporary and backup files.
    Cache,
    /// Anything else, including files without an extension.
    Other,
}

impl Category {
    /// All categories, in display order.
    pub const ALL: [Self; 10] = [
        Self::Archives,
        Self::Images,
        Self::Video,
        Self::Audio,
        Self::Documents,
        Self::Source,
        Self::Executables,
        Self::Libraries,
        Self::Cache,
        Self::Other,
    ];

    /// English label of the category.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Archives => "Archives",
            Self::Images => "Images",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Documents => "Documents",
            Self::Source => "Source",
            Self::Executables => "Executables",
            Self::Libraries => "Libraries",
            Self::Cache => "Cache",
            Self::Other => "Other",
        }
    }

    /// Position in [`Category::ALL`], used to index palettes.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Archives => 0,
            Self::Images => 1,
            Self::Video => 2,
            Self::Audio => 3,
            Self::Documents => 4,
            Self::Source => 5,
            Self::Executables => 6,
            Self::Libraries => 7,
            Self::Cache => 8,
            Self::Other => 9,
        }
    }
}

/// Built-in extension table (MAP-008), extendable from settings.
///
/// Extensions are ASCII, case-insensitive and stored without the leading dot.
/// Files without an extension and names that start with a dot map to
/// [`Category::Other`].
#[derive(Debug, Clone)]
pub struct CategoryTable {
    extensions: HashMap<Box<[u8]>, Category>,
}

impl Default for CategoryTable {
    fn default() -> Self {
        let mut table = Self {
            extensions: HashMap::new(),
        };
        for (category, extensions) in DEFAULTS {
            for extension in *extensions {
                let _ = table.set_extension(extension, *category);
            }
        }
        table
    }
}

impl CategoryTable {
    /// Creates the built-in table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Category of a file name, from its extension bytes.
    #[must_use]
    pub fn category_of(&self, name: &[u8]) -> Category {
        let Some(extension) = stats::extension_bytes(name) else {
            return Category::Other;
        };
        if extension.len() > MAX_EXTENSION {
            return Category::Other;
        }
        let mut lower = [0_u8; MAX_EXTENSION];
        for (slot, &byte) in lower.iter_mut().zip(extension) {
            *slot = byte.to_ascii_lowercase();
        }
        self.extensions
            .get(&lower[..extension.len()])
            .copied()
            .unwrap_or(Category::Other)
    }

    /// Overrides the category of an extension; `false` if it is not ASCII, is
    /// empty or is longer than 16 bytes.
    pub fn set_extension(&mut self, extension: &str, category: Category) -> bool {
        let extension = extension.trim_start_matches('.');
        if extension.is_empty() || !extension.is_ascii() || extension.len() > MAX_EXTENSION {
            return false;
        }
        let key = extension
            .to_ascii_lowercase()
            .into_bytes()
            .into_boxed_slice();
        self.extensions.insert(key, category);
        true
    }
}

/// One category's aggregate (STAT-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryEntry {
    /// Category the files were mapped to.
    pub category: Category,
    /// Aggregate of the files in the category.
    pub stats: Stats,
    /// Largest file in the category, used to navigate to a file. Ties are
    /// broken by path bytes ascending.
    pub file: NodeId,
}

/// Category statistics of one snapshot (STAT-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Categories {
    /// Every regular file, including files that map to [`Category::Other`].
    pub total: Stats,
    /// Non-empty categories in [`Category::ALL`] display order.
    pub entries: Vec<CategoryEntry>,
}

/// Returns the regular files of `snapshot` aggregated by `table`'s category
/// (STAT-002).
///
/// The pass visits every node once. Entries keep the order of
/// [`Category::ALL`] and omit empty categories, so every row has a
/// representative file.
#[must_use]
pub fn categories(snapshot: &Snapshot, table: &CategoryTable) -> Categories {
    let mut total = Stats::default();
    let mut groups: HashMap<Category, (Stats, NodeId)> = HashMap::new();
    for (id, node) in snapshot.nodes() {
        if node.kind() != NodeKind::File {
            continue;
        }
        let allocated = node.alloc_total();
        let apparent = node.apparent_total();
        total.add_file(allocated, apparent);
        let category = snapshot
            .name_bytes(id)
            .map_or(Category::Other, |name| table.category_of(name));
        let entry = groups
            .entry(category)
            .or_insert_with(|| (Stats::default(), id));
        entry.0.add_file(allocated, apparent);
        if prefers(snapshot, id, entry.1) {
            entry.1 = id;
        }
    }
    let entries = Category::ALL
        .iter()
        .filter_map(|&category| {
            groups.remove(&category).map(|(stats, file)| CategoryEntry {
                category,
                stats,
                file,
            })
        })
        .collect();
    Categories { total, entries }
}

/// Whether `candidate` should represent its group instead of `current`:
/// larger allocated bytes, then path bytes ascending (STAT-002).
fn prefers(snapshot: &Snapshot, candidate: NodeId, current: NodeId) -> bool {
    let Some(candidate_node) = snapshot.node(candidate) else {
        return false;
    };
    let Some(current_node) = snapshot.node(current) else {
        return true;
    };
    match candidate_node
        .alloc_total()
        .cmp(&current_node.alloc_total())
    {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (snapshot.node_path(candidate), snapshot.node_path(current)) {
            (Some(candidate), Some(current)) => candidate < current,
            (Some(_), None) => true,
            (None, Some(_) | None) => false,
        },
    }
}

/// Built-in extension lists per category.
const DEFAULTS: &[(Category, &[&str])] = &[
    (
        Category::Archives,
        &[
            "7z", "bz2", "cab", "gz", "iso", "lz4", "lzma", "rar", "tar", "tbz", "tgz", "txz",
            "xz", "zip", "zst",
        ],
    ),
    (
        Category::Images,
        &[
            "avif", "bmp", "cr2", "dng", "gif", "heic", "ico", "jpeg", "jpg", "nef", "png", "raw",
            "svg", "tif", "tiff", "webp",
        ],
    ),
    (
        Category::Video,
        &[
            "avi", "flv", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "ts", "webm", "wmv",
        ],
    ),
    (
        Category::Audio,
        &[
            "aac", "aiff", "alac", "flac", "m4a", "mp3", "ogg", "opus", "wav", "wma",
        ],
    ),
    (
        Category::Documents,
        &[
            "djvu", "doc", "docx", "epub", "md", "odp", "ods", "odt", "pdf", "ppt", "pptx", "rtf",
            "tex", "txt", "xls", "xlsx",
        ],
    ),
    (
        Category::Source,
        &[
            "bash", "c", "cc", "cmake", "cpp", "cs", "css", "fish", "go", "gradle", "h", "hpp",
            "html", "java", "js", "json", "jsx", "kt", "kts", "lua", "m", "mk", "mm", "nix", "php",
            "py", "rb", "rs", "scss", "sh", "sql", "swift", "toml", "ts", "tsx", "xml", "yaml",
            "yml", "zsh",
        ],
    ),
    (
        Category::Executables,
        &[
            "appimage", "bat", "bin", "cmd", "com", "exe", "msi", "run", "wasm",
        ],
    ),
    (
        Category::Libraries,
        &[
            "a", "dll", "dylib", "jar", "lib", "o", "obj", "rlib", "so", "whl",
        ],
    ),
    (
        Category::Cache,
        &[
            "bak",
            "cache",
            "crdownload",
            "lock",
            "log",
            "old",
            "part",
            "pid",
            "swp",
            "swo",
            "temp",
            "tmp",
        ],
    ),
];

/// Colours of the type categories in [`Category::ALL`] order, dark theme.
pub const CATEGORY_COLOURS: [Rgb; Category::ALL.len()] = [
    Rgb::new(0x8d, 0x6e, 0x63),
    Rgb::new(0x42, 0xa5, 0xf5),
    Rgb::new(0x7e, 0x57, 0xc2),
    Rgb::new(0x26, 0xa6, 0x9a),
    Rgb::new(0xff, 0xb3, 0x00),
    Rgb::new(0x66, 0xbb, 0x6a),
    Rgb::new(0xef, 0x53, 0x50),
    Rgb::new(0xab, 0x47, 0xbc),
    Rgb::new(0x9e, 0x9e, 0x9e),
    Rgb::new(0xbd, 0xbd, 0xbd),
];

/// Colour of a type category.
#[must_use]
pub const fn category_colour(category: Category) -> Rgb {
    CATEGORY_COLOURS[category.index()]
}

/// Colour of a directory cell in the Type scheme.
pub const DIRECTORY_COLOUR: Rgb = Rgb::new(0x60, 0x7d, 0x8b);

/// Colour of a synthetic cell that merges small siblings (MAP-005).
pub const OTHER_CELL_COLOUR: Rgb = Rgb::new(0x75, 0x75, 0x75);

/// Colour used when the age is unknown.
pub const AGE_UNKNOWN_COLOUR: Rgb = Rgb::new(0x9e, 0x9e, 0x9e);

/// Colours of the age buckets, newest first (ADR-0007 §7).
pub const AGE_COLOURS: [Rgb; BUCKET_COUNT] = [
    Rgb::new(0x2e, 0x7d, 0x32),
    Rgb::new(0x55, 0x8b, 0x2f),
    Rgb::new(0x9e, 0x9d, 0x24),
    Rgb::new(0xf9, 0xa8, 0x25),
    Rgb::new(0xef, 0x6c, 0x00),
    Rgb::new(0xe6, 0x4a, 0x19),
    Rgb::new(0xd8, 0x43, 0x15),
    Rgb::new(0xc6, 0x28, 0x28),
    Rgb::new(0x8e, 0x00, 0x00),
];

/// Colours of the Depth scheme, cycled by depth.
pub const DEPTH_COLOURS: [Rgb; 8] = [
    Rgb::new(0x1e, 0x88, 0xe5),
    Rgb::new(0x43, 0xa0, 0x47),
    Rgb::new(0xfd, 0xd8, 0x35),
    Rgb::new(0xfb, 0x8c, 0x00),
    Rgb::new(0xe5, 0x39, 0x35),
    Rgb::new(0x8e, 0x24, 0xaa),
    Rgb::new(0x00, 0xac, 0xc1),
    Rgb::new(0x6d, 0x4c, 0x41),
];

/// Treemap colours of one theme (T12.8).
///
/// The cell scheme never changes with the theme: only these colours do, so a
/// theme switch recolours the map without a new layout (MAP-002). The GUI
/// takes the palette from its theme tokens, and the dark palette is the
/// historical one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MapPalette {
    /// Directories in the Type scheme.
    pub directory: Rgb,
    /// Synthetic merged cells and unknown nodes.
    pub other: Rgb,
    /// Age scheme when the age is unknown.
    pub unknown_age: Rgb,
    /// Type scheme categories, in [`Category::ALL`] order.
    pub categories: [Rgb; Category::ALL.len()],
    /// Age scheme buckets, newest first.
    pub age: [Rgb; BUCKET_COUNT],
    /// Depth scheme, cycled by depth.
    pub depth: [Rgb; DEPTH_COLOURS.len()],
    /// Overlay tint of marked cells.
    pub marked: Rgb,
    /// Overlay tint of partly unreadable subtrees.
    pub incomplete: Rgb,
    /// Hover outline.
    pub hover: Rgb,
}

impl MapPalette {
    /// The dark family.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            directory: DIRECTORY_COLOUR,
            other: OTHER_CELL_COLOUR,
            unknown_age: AGE_UNKNOWN_COLOUR,
            categories: CATEGORY_COLOURS,
            age: AGE_COLOURS,
            depth: DEPTH_COLOURS,
            marked: Rgb::new(0xdc, 0x50, 0x50),
            incomplete: Rgb::new(0xff, 0xaa, 0x3c),
            hover: Rgb::new(0xf0, 0xf0, 0xf0),
        }
    }

    /// The light family: pale, high-contrast hues for dark label text.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            directory: Rgb::new(0x9f, 0xb8, 0xc4),
            other: Rgb::new(0x9e, 0x9e, 0x9e),
            unknown_age: Rgb::new(0xb0, 0xb0, 0xb0),
            categories: [
                Rgb::new(0xd7, 0xcc, 0xb8),
                Rgb::new(0x90, 0xca, 0xf9),
                Rgb::new(0xb3, 0x9d, 0xdb),
                Rgb::new(0x80, 0xcb, 0xc4),
                Rgb::new(0xff, 0xe0, 0x82),
                Rgb::new(0xa5, 0xd6, 0xa7),
                Rgb::new(0xef, 0x9a, 0x9a),
                Rgb::new(0xce, 0x93, 0xd8),
                Rgb::new(0xb0, 0xb0, 0xb0),
                Rgb::new(0xc8, 0xc8, 0xc8),
            ],
            age: [
                Rgb::new(0xa5, 0xd6, 0xa7),
                Rgb::new(0xc5, 0xe1, 0xa5),
                Rgb::new(0xe6, 0xee, 0x9c),
                Rgb::new(0xff, 0xcc, 0x80),
                Rgb::new(0xff, 0xab, 0x91),
                Rgb::new(0xff, 0x8a, 0x80),
                Rgb::new(0xe5, 0x73, 0x73),
                Rgb::new(0xef, 0x9a, 0x9a),
                Rgb::new(0xd6, 0x8a, 0x8a),
            ],
            depth: [
                Rgb::new(0x90, 0xca, 0xf9),
                Rgb::new(0xa5, 0xd6, 0xa7),
                Rgb::new(0xff, 0xe0, 0x82),
                Rgb::new(0xff, 0xcc, 0x80),
                Rgb::new(0xef, 0x9a, 0x9a),
                Rgb::new(0xce, 0x93, 0xd8),
                Rgb::new(0x80, 0xde, 0xea),
                Rgb::new(0xbc, 0xaa, 0xa4),
            ],
            marked: Rgb::new(0xc6, 0x28, 0x28),
            incomplete: Rgb::new(0xb2, 0x6a, 0x00),
            hover: Rgb::new(0x1c, 0x24, 0x30),
        }
    }

    /// Palette of a category in the Type scheme.
    #[must_use]
    pub const fn category(self, category: Category) -> Rgb {
        self.categories[category.index()]
    }

    /// Palette colour of an age bucket; unknown buckets get `unknown_age`.
    #[must_use]
    pub const fn age_colour(self, bucket: usize) -> Rgb {
        if bucket < self.age.len() {
            self.age[bucket]
        } else {
            self.unknown_age
        }
    }

    /// Palette colour of the Depth scheme, cycled by depth.
    #[must_use]
    pub fn depth_colour(self, depth: u16) -> Rgb {
        self.depth[usize::from(depth) % self.depth.len()]
    }
}

/// Colour of an age bucket; unknown buckets get [`AGE_UNKNOWN_COLOUR`].
#[must_use]
pub const fn age_colour(bucket: usize) -> Rgb {
    MapPalette::dark().age_colour(bucket)
}

/// Median bucket of a directory histogram, or `None` without known bytes.
#[must_use]
pub fn median_bucket(histogram: &AgeHist) -> Option<usize> {
    histogram.median().map(|estimate| match estimate {
        AgeEstimate::Seconds(seconds) => {
            i64::try_from(seconds).map_or(BUCKET_COUNT - 1, age::bucket_of)
        }
        AgeEstimate::AtLeast(_) => BUCKET_COUNT - 1,
    })
}

/// Fill of a node under the Type scheme with an explicit palette.
#[must_use]
pub fn type_fill(
    palette: MapPalette,
    table: &CategoryTable,
    snapshot: &Snapshot,
    id: NodeId,
) -> Rgb {
    match snapshot.node(id).map(|node| node.kind()) {
        Some(NodeKind::Dir) => palette.directory,
        Some(_) => snapshot.name_bytes(id).map_or_else(
            || palette.category(Category::Other),
            |name| palette.category(table.category_of(name)),
        ),
        None => palette.other,
    }
}

/// Fill of a node under the Type scheme.
#[must_use]
pub fn type_colour(table: &CategoryTable, snapshot: &Snapshot, id: NodeId) -> Rgb {
    type_fill(MapPalette::dark(), table, snapshot, id)
}

/// Fill of a node under the Age scheme with an explicit palette (ADR-0007 §7).
#[must_use]
pub fn age_fill_with(palette: MapPalette, snapshot: &Snapshot, id: NodeId) -> Rgb {
    let Some(node) = snapshot.node(id) else {
        return palette.other;
    };
    if node.kind() == NodeKind::Dir {
        return snapshot
            .dir_age(id)
            .and_then(median_bucket)
            .map_or(palette.unknown_age, |bucket| palette.age_colour(bucket));
    }
    node.mtime().map_or(palette.unknown_age, |mtime| {
        palette.age_colour(age::bucket_of(age::age_seconds(
            snapshot.reference_time(),
            mtime,
        )))
    })
}

/// Fill of a node under the Age scheme (ADR-0007 §7).
#[must_use]
pub fn age_fill(snapshot: &Snapshot, id: NodeId) -> Rgb {
    age_fill_with(MapPalette::dark(), snapshot, id)
}

/// Fill of a cell under the Depth scheme with an explicit palette.
#[must_use]
pub fn depth_fill(palette: MapPalette, depth: u16) -> Rgb {
    palette.depth_colour(depth)
}

/// Fill of a cell under the Depth scheme.
#[must_use]
pub fn depth_colour(depth: u16) -> Rgb {
    depth_fill(MapPalette::dark(), depth)
}

/// Fill of a cell under `scheme` with an explicit palette.
#[must_use]
pub fn fill_with(
    palette: MapPalette,
    scheme: ColourScheme,
    table: &CategoryTable,
    snapshot: &Snapshot,
    cell: &Cell<NodeId>,
) -> Rgb {
    if cell.kind == CellKind::Other || cell.node.is_none() {
        return palette.other;
    }
    let Some(id) = cell.node else {
        return palette.other;
    };
    match scheme {
        ColourScheme::Type => type_fill(palette, table, snapshot, id),
        ColourScheme::Age => age_fill_with(palette, snapshot, id),
        ColourScheme::Depth => depth_fill(palette, cell.depth),
    }
}

/// Fill of a cell under `scheme`.
#[must_use]
pub fn fill(
    scheme: ColourScheme,
    table: &CategoryTable,
    snapshot: &Snapshot,
    cell: &Cell<NodeId>,
) -> Rgb {
    fill_with(MapPalette::dark(), scheme, table, snapshot, cell)
}

/// Tone shifts applied on top of a scheme fill (MAP-002).
///
/// Every entry is distinct and the table length is coprime with the index
/// multiplier in [`tint`], so neighbouring node ids always get different
/// tones.
const TINT_TONES: [i8; 16] = [0, 6, -6, 12, -12, 3, -3, 9, -9, 15, -15, 2, -2, 5, -5, 8];

/// Largest absolute channel shift [`tint`] can apply.
pub const TINT_MAX_STEP: u8 = 15;

/// Deterministic per-node tone variation of `base` (MAP-002).
///
/// The shift is a small lightness offset, so the cell keeps the hue of its
/// scheme colour. It depends on the node id alone: the same snapshot always
/// produces the same tint, the area metric never influences it (MAP-002), and
/// adjacent ids never share a tone. This keeps neighbouring cells of the same
/// category, age bucket or depth visually distinct.
#[must_use]
pub const fn tint(base: Rgb, id: NodeId) -> Rgb {
    let tone = TINT_TONES[(id.index() * 5) % TINT_TONES.len()];
    Rgb::new(
        base.r.saturating_add_signed(tone),
        base.g.saturating_add_signed(tone),
        base.b.saturating_add_signed(tone),
    )
}

/// Overlay of a cell: selection wins over marked, marked over incomplete
/// (MAP-002, CLEAN-010).
#[must_use]
pub fn overlay(
    snapshot: &Snapshot,
    selected: &[NodeId],
    marked: &Marks,
    cell: &Cell<NodeId>,
) -> Overlay {
    let Some(id) = cell.node else {
        return Overlay::None;
    };
    if selected.contains(&id) {
        return Overlay::Selection;
    }
    if snapshot
        .node_path(id)
        .is_some_and(|path| marked.contains(&path))
    {
        return Overlay::Marked;
    }
    if snapshot
        .node(id)
        .is_some_and(|node| node.flags().contains(NodeFlags::INCOMPLETE))
    {
        return Overlay::Incomplete;
    }
    Overlay::None
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: MAP-002, CLEAN-010
    #[test]
    fn selection_wins_over_marked_and_incomplete() {
        let mut builder = disk_core::snapshot::SnapshotBuilder::new(
            std::path::PathBuf::from("/scan"),
            std::time::UNIX_EPOCH,
            disk_core::ports::Capabilities::default(),
        );
        let root = builder
            .push_node(
                std::ffi::OsStr::new("scan"),
                disk_core::snapshot::NodeSpec {
                    subtree_len: 2,
                    files: 1,
                    dirs: 1,
                    inodes: 1,
                    alloc_total: 10,
                    apparent_total: 10,
                    flags: NodeFlags::INCOMPLETE,
                    ..disk_core::snapshot::NodeSpec::dir()
                },
            )
            .expect("push root");
        let file = builder
            .push_node(
                std::ffi::OsStr::new("file"),
                disk_core::snapshot::NodeSpec {
                    parent: Some(root),
                    alloc_total: 10,
                    apparent_total: 10,
                    flags: NodeFlags::INCOMPLETE,
                    ..disk_core::snapshot::NodeSpec::file()
                },
            )
            .expect("push file");
        builder.set_file_ids(disk_core::snapshot::SideTable::from_rows(vec![
            (root, disk_core::ports::FileId::new(1, 1)),
            (file, disk_core::ports::FileId::new(1, 2)),
        ]));
        let snapshot = builder.build().expect("build snapshot");
        let cell = Cell {
            node: Some(file),
            rect: disk_treemap::Rect::from_xywh(0.0, 0.0, 1.0, 1.0),
            depth: 1,
            weight: 10,
            kind: CellKind::Leaf,
        };
        let marked: Marks = std::iter::once(disk_core::snapshot::NodePath::from_components([
            std::ffi::OsString::from("file"),
        ]))
        .collect();

        assert_eq!(
            overlay(&snapshot, &[], &Marks::new(), &cell),
            Overlay::Incomplete
        );
        assert_eq!(
            overlay(&snapshot, &[], &marked, &cell),
            Overlay::Marked,
            "a mark wins over incompleteness"
        );
        assert_eq!(
            overlay(&snapshot, &[file], &marked, &cell),
            Overlay::Selection,
            "selection wins over a mark"
        );
        assert_eq!(
            overlay(&snapshot, &[], &Marks::new(), &Cell { node: None, ..cell }),
            Overlay::None
        );
    }

    fn category_snapshot() -> Snapshot {
        let mut builder = disk_core::snapshot::SnapshotBuilder::new(
            std::path::PathBuf::from("/cats"),
            std::time::UNIX_EPOCH,
            disk_core::ports::Capabilities::default(),
        );
        let root = builder
            .push_node(
                std::ffi::OsStr::new("cats"),
                disk_core::snapshot::NodeSpec {
                    parent: None,
                    subtree_len: 6,
                    kind: NodeKind::Dir,
                    alloc_total: 166,
                    apparent_total: 166,
                    files: 5,
                    dirs: 1,
                    inodes: 5,
                    ..disk_core::snapshot::NodeSpec::dir()
                },
            )
            .expect("push root");
        let mut file_ids = vec![(root, disk_core::ports::FileId::new(1, 1))];
        for (index, (name, allocated)) in [
            ("photo.JPG", 100),
            ("photo2.jpg", 50),
            ("main.rs", 10),
            ("README", 5),
            ("x.foo", 1),
        ]
        .iter()
        .enumerate()
        {
            let id = builder
                .push_node(
                    std::ffi::OsStr::new(name),
                    disk_core::snapshot::NodeSpec {
                        parent: Some(root),
                        alloc_total: *allocated,
                        apparent_total: *allocated,
                        ..disk_core::snapshot::NodeSpec::file()
                    },
                )
                .expect("push file");
            file_ids.push((id, disk_core::ports::FileId::new(1, index as u64 + 2)));
        }
        builder.set_file_ids(disk_core::snapshot::SideTable::from_rows(file_ids));
        builder.build().expect("build snapshot")
    }

    // covers: STAT-002
    #[test]
    fn category_stats_aggregate_files_and_keep_display_order() {
        let snapshot = category_snapshot();
        let got = categories(&snapshot, &CategoryTable::new());

        assert_eq!(
            got.total,
            Stats {
                count: 5,
                allocated: 166,
                apparent: 166
            }
        );
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.category)
                .collect::<Vec<_>>(),
            [Category::Images, Category::Source, Category::Other]
        );
        assert_eq!(
            got.entries[0].stats,
            Stats {
                count: 2,
                allocated: 150,
                apparent: 150
            }
        );
        assert_eq!(
            snapshot.node_path(got.entries[0].file).unwrap(),
            disk_core::snapshot::NodePath::from_components([std::ffi::OsString::from("photo.JPG")])
        );
        assert_eq!(
            Stats::percentage(got.entries[0].stats.allocated, got.total.allocated),
            150.0 / 166.0 * 100.0
        );
        assert_eq!(got.entries[2].stats.count, 2, "README and x.foo are Other");
    }

    // covers: STAT-002, MAP-008
    #[test]
    fn category_stats_follow_table_overrides() {
        let snapshot = category_snapshot();
        let mut table = CategoryTable::new();
        assert!(table.set_extension("foo", Category::Cache));

        let got = categories(&snapshot, &table);
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.category)
                .collect::<Vec<_>>(),
            [
                Category::Images,
                Category::Source,
                Category::Cache,
                Category::Other
            ]
        );
        assert_eq!(got.entries[2].stats.allocated, 1);
        assert_eq!(got.entries[2].stats.count, 1);
        assert_eq!(got.entries[3].stats.count, 1, "README remains Other");
    }

    struct Random(u64);

    impl Random {
        const fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value << 13;
            value ^= value >> 7;
            value ^= value << 17;
            self.0 = value;
            value
        }

        fn below(&mut self, upper: u64) -> u64 {
            self.next() % upper
        }
    }

    /// Deterministic pseudo-random file mix with guaranteed extension cases,
    /// special names and category overrides (STAT-002, MAP-008).
    fn random_category_entries(rng: &mut Random) -> Vec<(String, u64, u64)> {
        // Guaranteed coverage: mixed-case extensions from several categories,
        // no extension, dotfiles, a trailing dot and an overlong extension.
        let mut names: Vec<(String, u64, u64)> = [
            ("alpha.RS", 64, 80),
            ("beta.rs", 64, 96),
            ("gamma.JPG", 100, 100),
            ("delta.jpg", 32, 48),
            ("epsilon.tar.gz", 7, 20),
            ("zeta.TAR.GZ", 7, 9),
            ("theta.mp4", 0, 5),
            ("iota.flac", 12, 12),
            ("kappa.txt", 2, 2),
            ("lambda.pdf", 10, 10),
            ("eta.toml", 5, 5),
            ("mu.zip", 50, 70),
            ("nu.exe", 3, 3),
            ("xi.so", 4, 4),
            ("omicron.cache", 6, 6),
            ("pi.foo", 11, 11),
            ("rho", 0, 0),
            ("sigma.v2", 25, 30),
            ("tau.", 9, 9),
            (".hidden", 13, 13),
            (".config.json", 14, 14),
            ("upsilon.verylongextension", 15, 15),
        ]
        .into_iter()
        .map(|(name, allocated, apparent)| (name.to_owned(), allocated, apparent))
        .collect();

        let suffixes = [
            "",
            ".RS",
            ".rs",
            ".JPG",
            ".jpg",
            ".tar.gz",
            ".mp4",
            ".flac",
            ".txt",
            ".pdf",
            ".zip",
            ".exe",
            ".so",
            ".cache",
            ".foo",
            ".verylongextension",
            ".",
        ];
        let extras = usize::try_from(rng.below(20)).unwrap();
        for number in 0..extras {
            let suffix = suffixes
                [usize::try_from(rng.below(u64::try_from(suffixes.len()).unwrap())).unwrap()];
            let allocated = rng.below(512);
            let apparent = allocated.saturating_add(rng.below(64));
            names.push((format!("r{number}{suffix}"), allocated, apparent));
        }

        for index in (1..names.len()).rev() {
            let other = usize::try_from(rng.below(u64::try_from(index).unwrap() + 1)).unwrap();
            names.swap(index, other);
        }
        names
    }

    /// Builds the preorder tree that stores one group of files per directory.
    fn build_category_snapshot(dirs: &[Vec<(String, u64, u64)>]) -> Snapshot {
        let totals = |entries: &[(String, u64, u64)]| {
            entries
                .iter()
                .fold((0_u64, 0_u64), |(allocated, apparent), (_, a, p)| {
                    (allocated.saturating_add(*a), apparent.saturating_add(*p))
                })
        };
        let (allocated, apparent) = dirs
            .iter()
            .map(|entries| totals(entries))
            .fold((0_u64, 0_u64), |(a, p), (x, y)| {
                (a.saturating_add(x), p.saturating_add(y))
            });
        let file_count = u32::try_from(dirs.iter().map(Vec::len).sum::<usize>()).unwrap();
        let dir_count = u32::try_from(dirs.len()).unwrap();

        let mut builder = disk_core::snapshot::SnapshotBuilder::new(
            std::path::PathBuf::from("/random"),
            std::time::UNIX_EPOCH,
            disk_core::ports::Capabilities::default(),
        );
        let mut file_ids = Vec::new();
        let mut next_inode = 1_u64;
        let mut remember = |id| {
            file_ids.push((id, disk_core::ports::FileId::new(1, next_inode)));
            next_inode = next_inode.saturating_add(1);
        };
        let root = builder
            .push_node(
                std::ffi::OsStr::new("random"),
                disk_core::snapshot::NodeSpec {
                    parent: None,
                    subtree_len: dir_count.saturating_add(file_count).saturating_add(1),
                    kind: NodeKind::Dir,
                    alloc_total: allocated,
                    apparent_total: apparent,
                    files: file_count,
                    dirs: dir_count.saturating_add(1),
                    inodes: file_count,
                    ..disk_core::snapshot::NodeSpec::dir()
                },
            )
            .expect("push root");
        remember(root);
        for (index, entries) in dirs.iter().enumerate() {
            let (dir_allocated, dir_apparent) = totals(entries);
            let dir_files = u32::try_from(entries.len()).unwrap();
            let dir = builder
                .push_node(
                    std::ffi::OsStr::new(&format!("d{index}")),
                    disk_core::snapshot::NodeSpec {
                        parent: Some(root),
                        subtree_len: dir_files.saturating_add(1),
                        kind: NodeKind::Dir,
                        alloc_total: dir_allocated,
                        apparent_total: dir_apparent,
                        files: dir_files,
                        dirs: 1,
                        inodes: dir_files,
                        ..disk_core::snapshot::NodeSpec::dir()
                    },
                )
                .expect("push directory");
            remember(dir);
            for (name, allocated, apparent) in entries {
                let file = builder
                    .push_node(
                        std::ffi::OsStr::new(name),
                        disk_core::snapshot::NodeSpec {
                            parent: Some(dir),
                            alloc_total: *allocated,
                            apparent_total: *apparent,
                            ..disk_core::snapshot::NodeSpec::file()
                        },
                    )
                    .expect("push file");
                remember(file);
            }
        }
        builder.set_file_ids(disk_core::snapshot::SideTable::from_rows(file_ids));
        builder.build().expect("build snapshot")
    }

    fn random_category_snapshot(seed: u64) -> Snapshot {
        let mut rng = Random::new(seed);
        let names = random_category_entries(&mut rng);
        let dir_count = usize::try_from(rng.below(4)).unwrap() + 1;
        let mut dirs: Vec<Vec<(String, u64, u64)>> = (0..dir_count).map(|_| Vec::new()).collect();
        for (index, entry) in names.into_iter().enumerate() {
            dirs[index % dir_count].push(entry);
        }
        build_category_snapshot(&dirs)
    }

    /// Independent category aggregation over the preorder node list.
    fn brute_categories(
        snapshot: &Snapshot,
        table: &CategoryTable,
    ) -> (Stats, Vec<(Category, Stats, NodeId)>) {
        let mut total = Stats::default();
        let mut groups: Vec<(Category, Stats, NodeId)> = Vec::new();
        for (id, node) in snapshot.nodes() {
            if node.kind() != NodeKind::File {
                continue;
            }
            let allocated = node.alloc_total();
            let apparent = node.apparent_total();
            total.add_file(allocated, apparent);
            let category = snapshot
                .name_bytes(id)
                .map_or(Category::Other, |name| table.category_of(name));
            let index = groups
                .iter()
                .position(|group| group.0 == category)
                .unwrap_or_else(|| {
                    groups.push((category, Stats::default(), id));
                    groups.len() - 1
                });
            let group = &mut groups[index];
            group.1.add_file(allocated, apparent);
            let current = group.2;
            let current_allocated = snapshot.node(current).expect("node").alloc_total();
            let replace = allocated > current_allocated
                || (allocated == current_allocated
                    && snapshot.node_path(id).expect("path")
                        < snapshot.node_path(current).expect("path"));
            if replace {
                group.2 = id;
            }
        }
        groups.sort_by_key(|group| {
            Category::ALL
                .iter()
                .position(|&category| category == group.0)
                .unwrap_or(Category::ALL.len())
        });
        (total, groups)
    }

    // covers: STAT-002, MAP-008
    #[test]
    fn category_stats_match_brute_force_on_random_trees() {
        let mut table = CategoryTable::new();
        assert!(table.set_extension("FOO", Category::Cache));
        assert!(table.set_extension("Rs", Category::Archives));

        for seed in 0..64_u64 {
            let snapshot = random_category_snapshot(seed);
            let (total, expected) = brute_categories(&snapshot, &table);
            let got = categories(&snapshot, &table);

            assert_eq!(got.total, total, "total for seed {seed}");
            assert_eq!(
                got.entries.len(),
                expected.len(),
                "entry count for seed {seed}"
            );
            let mut percentage_sum = 0.0_f64;
            for (entry, (category, stats, file)) in got.entries.iter().zip(&expected) {
                assert_eq!(entry.category, *category, "category for seed {seed}");
                assert_eq!(entry.stats, *stats, "stats for seed {seed}");
                assert_eq!(entry.file, *file, "representative for seed {seed}");
                let percentage = Stats::percentage(entry.stats.allocated, got.total.allocated);
                assert_eq!(
                    percentage,
                    Stats::percentage(stats.allocated, total.allocated),
                    "percentage for seed {seed}"
                );
                assert!((0.0..=100.0).contains(&percentage));
                percentage_sum += percentage;
            }
            if total.allocated > 0 {
                assert!(
                    (percentage_sum - 100.0).abs() < 1e-9,
                    "percentages sum to {percentage_sum} for seed {seed}"
                );
            }
        }
    }

    // covers: MAP-002
    #[test]
    fn tint_is_deterministic_and_varies_per_node() {
        let base = category_colour(Category::Images);
        let id = NodeId::from_index(7);

        assert_eq!(tint(base, id), tint(base, id), "same id, same colour");
        assert_eq!(
            tint(base, id),
            Rgb::new(0x4e, 0xb1, 0xff),
            "tone 12 for id 7"
        );

        for index in 0..64 {
            let left = tint(base, NodeId::from_index(index));
            let right = tint(base, NodeId::from_index(index + 1));
            assert_ne!(
                left,
                right,
                "adjacent ids {index} and {} collide",
                index + 1
            );
        }

        for index in 0..256 {
            let got = tint(base, NodeId::from_index(index));
            for (got, base) in [(got.r, base.r), (got.g, base.g), (got.b, base.b)] {
                assert!(
                    got.abs_diff(base) <= TINT_MAX_STEP,
                    "channel {got} strays from {base} for id {index}"
                );
            }
        }
    }

    // covers: MAP-002
    #[test]
    fn the_light_palette_differs_from_the_dark_one_in_every_scheme() {
        let dark = MapPalette::dark();
        let light = MapPalette::light();

        assert_ne!(dark.directory, light.directory);
        assert_ne!(dark.other, light.other);
        assert_ne!(dark.unknown_age, light.unknown_age);
        assert_ne!(dark.marked, light.marked);
        assert_ne!(dark.incomplete, light.incomplete);
        assert_ne!(dark.hover, light.hover);
        for category in Category::ALL {
            assert_ne!(
                dark.category(category),
                light.category(category),
                "{} keeps the dark colour",
                category.label()
            );
        }
        for bucket in 0..BUCKET_COUNT {
            assert_ne!(dark.age_colour(bucket), light.age_colour(bucket));
        }
        for depth in 0..8 {
            assert_ne!(dark.depth_colour(depth), light.depth_colour(depth));
        }
    }
}
