//! Synthetic file tree stored in a compact preorder arena.
//!
//! Node ids are preorder indices: the subtree of `id` is exactly the id range
//! `[id, id + subtree_len(id))`, the first child of a directory is `id + 1`
//! and the next sibling of `c` is `c + subtree_len(c)`. Children of every
//! directory are stored in descending size order.

use crate::rng::SplitMix64;
use std::cmp::Reverse;

/// Directories deeper than this are not generated (files may sit at this depth).
const MAX_GEN_DEPTH: u8 = 12;
/// Median log-size of a file in bytes (`ln(30 KB)`).
const SIZE_MU: f64 = 10.3;
/// Log-size standard deviation.
const SIZE_SIGMA: f64 = 2.0;
/// Hard cap on a single file size (about 4 GB).
const SIZE_MAX: f64 = 4.0e9;

/// Index of a node in a [`Tree`] (preorder position). The root is `NodeId(0)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(pub u32);

impl NodeId {
    /// The root node.
    pub const ROOT: NodeId = NodeId(0);

    /// The id as an array index.
    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Whether a node is a directory or a file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Kind {
    /// Directory (may have children).
    Dir,
    /// Regular file (leaf).
    File,
}

/// Coarse file category used for colouring.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Category {
    /// Archives and packages.
    Archive,
    /// Raster and vector images.
    Image,
    /// Video files.
    Video,
    /// Audio files.
    Audio,
    /// Documents.
    Document,
    /// Source code.
    Source,
    /// Executables.
    Executable,
    /// Shared and static libraries.
    Library,
    /// Caches and temporary data.
    Cache,
    /// Everything else (also used for directories).
    Other,
}

impl Category {
    /// All categories in declaration order.
    pub const ALL: [Category; 10] = [
        Category::Archive,
        Category::Image,
        Category::Video,
        Category::Audio,
        Category::Document,
        Category::Source,
        Category::Executable,
        Category::Library,
        Category::Cache,
        Category::Other,
    ];

    /// Human-readable label.
    pub fn label(self) -> &'static str {
        match self {
            Category::Archive => "Archive",
            Category::Image => "Image",
            Category::Video => "Video",
            Category::Audio => "Audio",
            Category::Document => "Document",
            Category::Source => "Source",
            Category::Executable => "Executable",
            Category::Library => "Library",
            Category::Cache => "Cache",
            Category::Other => "Other",
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Category::Archive => &["zip", "gz", "7z", "tar"],
            Category::Image => &["png", "jpg", "svg", "webp"],
            Category::Video => &["mp4", "mkv", "mov"],
            Category::Audio => &["mp3", "flac", "ogg"],
            Category::Document => &["pdf", "txt", "md", "docx"],
            Category::Source => &["rs", "c", "py", "kt", "h"],
            Category::Executable => &["exe", "sh", "bin"],
            Category::Library => &["so", "dll", "a", "rlib"],
            Category::Cache => &["cache", "tmp", "idx"],
            Category::Other => &["dat", "log", "bak"],
        }
    }

    /// Share of files in this category, in percent (sums to 100).
    fn weight(self) -> u64 {
        match self {
            Category::Archive => 4,
            Category::Image => 12,
            Category::Video => 4,
            Category::Audio => 5,
            Category::Document => 10,
            Category::Source => 28,
            Category::Executable => 5,
            Category::Library => 8,
            Category::Cache => 9,
            Category::Other => 15,
        }
    }

    /// Shift of the log-normal size distribution for this category.
    fn size_mu_offset(self) -> f64 {
        match self {
            Category::Video => 3.5,
            Category::Archive => 2.5,
            Category::Audio => 1.5,
            Category::Image | Category::Executable | Category::Library => 1.0,
            Category::Document | Category::Cache | Category::Other => 0.0,
            Category::Source => -2.5,
        }
    }
}

/// Child ordering used by tree views.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SortKey {
    /// Largest first (the arena order).
    #[default]
    SizeDesc,
    /// Alphabetical by name.
    NameAsc,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    parent: u32,
    subtree_len: u32,
    name_start: u32,
    files: u32,
    child_count: u32,
    size: u64,
    name_len: u8,
    kind: Kind,
    category: Category,
    depth: u8,
}

/// Immutable synthetic file tree in preorder layout.
#[derive(Clone, Debug)]
pub struct Tree {
    nodes: Vec<Node>,
    names: String,
}

/// Iterator over the direct children of a node, in arena (size descending) order.
#[derive(Clone, Debug)]
pub struct Children<'a> {
    tree: &'a Tree,
    next: u32,
    end: u32,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        if self.next >= self.end {
            return None;
        }
        let id = self.next;
        self.next = id + self.tree.nodes[id as usize].subtree_len;
        Some(NodeId(id))
    }
}

impl Tree {
    /// Number of nodes (at least 1).
    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Always false: a tree has a root.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// Parent of `id`, `None` for the root.
    #[inline]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id).parent;
        (p != u32::MAX).then_some(NodeId(p))
    }

    /// Number of nodes in the subtree of `id`, including `id`.
    #[inline]
    pub fn subtree_len(&self, id: NodeId) -> u32 {
        self.node(id).subtree_len
    }

    /// One past the last preorder id of the subtree of `id`.
    #[inline]
    pub fn subtree_end(&self, id: NodeId) -> u32 {
        id.0 + self.node(id).subtree_len
    }

    /// Direct children in size-descending order.
    #[inline]
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            tree: self,
            next: id.0 + 1,
            end: self.subtree_end(id),
        }
    }

    /// Number of direct children.
    #[inline]
    pub fn child_count(&self, id: NodeId) -> usize {
        self.node(id).child_count as usize
    }

    /// True if the node has at least one child.
    #[inline]
    pub fn has_children(&self, id: NodeId) -> bool {
        self.node(id).subtree_len > 1
    }

    /// Next sibling of `id` in arena order.
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.parent(id)?;
        let next = self.subtree_end(id);
        (next < self.subtree_end(parent)).then_some(NodeId(next))
    }

    /// Previous sibling of `id` in arena order (linear in the sibling index).
    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.parent(id)?;
        let mut prev = None;
        for c in self.children(parent) {
            if c == id {
                return prev;
            }
            prev = Some(c);
        }
        None
    }

    /// Name of the node (the root is called `root`).
    #[inline]
    pub fn name(&self, id: NodeId) -> &str {
        let n = self.node(id);
        let start = n.name_start as usize;
        &self.names[start..start + n.name_len as usize]
    }

    /// `/`-joined path from the root, e.g. `root/dir_3/file_9.rs`.
    pub fn path(&self, id: NodeId) -> String {
        let mut parts = Vec::with_capacity(16);
        let mut cur = Some(id);
        while let Some(c) = cur {
            parts.push(self.name(c));
            cur = self.parent(c);
        }
        parts.reverse();
        parts.join("/")
    }

    /// Directory or file.
    #[inline]
    pub fn kind(&self, id: NodeId) -> Kind {
        self.node(id).kind
    }

    /// Category (`Other` for directories).
    #[inline]
    pub fn category(&self, id: NodeId) -> Category {
        self.node(id).category
    }

    /// Depth below the root (root is 0).
    #[inline]
    pub fn depth(&self, id: NodeId) -> u16 {
        u16::from(self.node(id).depth)
    }

    /// Size in bytes (aggregated for directories).
    #[inline]
    pub fn size(&self, id: NodeId) -> u64 {
        self.node(id).size
    }

    /// Number of files in the subtree (1 for a file).
    #[inline]
    pub fn files(&self, id: NodeId) -> u32 {
        self.node(id).files
    }

    /// True if `a` is a strict ancestor of `b`. O(1) via preorder ranges.
    #[inline]
    pub fn is_ancestor(&self, a: NodeId, b: NodeId) -> bool {
        a.0 < b.0 && b.0 < self.subtree_end(a)
    }

    /// True if `a == b` or `a` is an ancestor of `b`.
    #[inline]
    pub fn contains(&self, a: NodeId, b: NodeId) -> bool {
        a == b || self.is_ancestor(a, b)
    }

    /// Children in the requested order.
    pub fn children_sorted(&self, id: NodeId, key: SortKey) -> Vec<NodeId> {
        let mut v: Vec<NodeId> = self.children(id).collect();
        if key == SortKey::NameAsc {
            v.sort_unstable_by(|a, b| self.name(*a).cmp(self.name(*b)));
        }
        v
    }
}

/// Temporary, creation-ordered representation used while generating.
struct Raw {
    parent: Vec<u32>,
    first_child: Vec<u32>,
    child_cnt: Vec<u32>,
    depth: Vec<u8>,
    is_dir: Vec<bool>,
}

fn fanout(rng: &mut SplitMix64, depth: u8) -> u32 {
    if depth == 0 {
        return 12 + rng.below(29) as u32;
    }
    let u = rng.next_f64();
    if u < 0.003 {
        rng.log_uniform(500.0, 5000.0) as u32
    } else if u < 0.033 {
        rng.log_uniform(30.0, 500.0) as u32
    } else {
        let v = rng.next_f64();
        1 + (v * v * v * 29.0) as u32
    }
}

/// Phase 1: grows the topology. Directories wait in a pool and are expanded in
/// a mix of random and depth-first order, which yields deep and uneven trees.
fn grow(n: usize, rng: &mut SplitMix64) -> Raw {
    let mut raw = Raw {
        parent: vec![u32::MAX; n],
        first_child: vec![0; n],
        child_cnt: vec![0; n],
        depth: vec![0; n],
        is_dir: vec![false; n],
    };
    raw.is_dir[0] = true;
    let mut pool: Vec<u32> = vec![0];
    let mut next = 1usize;
    while next < n {
        let d = if rng.below(2) == 0 {
            pool.pop()
        } else if pool.is_empty() {
            None
        } else {
            let i = rng.below(pool.len() as u64) as usize;
            Some(pool.swap_remove(i))
        };
        let Some(d) = d else { break };
        let du = d as usize;
        let depth = raw.depth[du];
        let remaining = n - next;
        let force = pool.is_empty();
        let allow_dirs = depth + 1 < MAX_GEN_DEPTH;

        let mut cnt = fanout(rng, depth) as usize;
        if force {
            // Never let the pool run dry: guarantee a directory child, or dump
            // everything into this directory when it is too deep to nest further.
            cnt = if allow_dirs { cnt.max(2) } else { remaining };
        }
        let cnt = cnt.min(remaining);
        let p_dir = if depth == 0 {
            0.6
        } else if cnt > 100 {
            0.03
        } else {
            0.25
        };

        raw.first_child[du] = next as u32;
        raw.child_cnt[du] = cnt as u32;
        for k in 0..cnt {
            let id = next + k;
            raw.parent[id] = d;
            raw.depth[id] = depth + 1;
            if allow_dirs && ((force && k == 0) || rng.chance(p_dir)) {
                raw.is_dir[id] = true;
                pool.push(id as u32);
            }
        }
        next += cnt;
    }
    // Directories that never received children become plain files.
    for &d in &pool {
        raw.is_dir[d as usize] = false;
    }
    raw
}

fn pick_category(rng: &mut SplitMix64) -> Category {
    let mut r = rng.below(100);
    for c in Category::ALL {
        let w = c.weight();
        if r < w {
            return c;
        }
        r -= w;
    }
    Category::Other
}

fn sample_size(rng: &mut SplitMix64, c: Category) -> u64 {
    let ln = SIZE_MU + c.size_mu_offset() + SIZE_SIGMA * rng.normal();
    ln.exp().clamp(1.0, SIZE_MAX) as u64
}

fn push_u32(s: &mut String, mut v: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    // Digits are ASCII, so this is valid UTF-8.
    if let Ok(digits) = std::str::from_utf8(&buf[i..]) {
        s.push_str(digits);
    }
}

/// Generates a deterministic synthetic tree with `node_count` nodes (at least 1).
///
/// Shape: depth up to 12, heavy-tailed directory fan-out (mostly 1-30
/// children, a few hundreds to thousands), log-normal file sizes from bytes
/// to gigabytes, category-dependent size and extension. Sizes and file counts
/// are aggregated and every directory's children are sorted by size
/// descending in the preorder arena.
pub fn generate(node_count: usize, seed: u64) -> Tree {
    let n = node_count.clamp(1, (u32::MAX - 1) as usize);
    let mut rng = SplitMix64::new(seed);
    let raw = grow(n, &mut rng);

    // Leaf attributes.
    let mut category = vec![Category::Other; n];
    let mut size = vec![0u64; n];
    let mut files = vec![0u32; n];
    let mut count = vec![1u32; n];
    for i in 0..n {
        if !raw.is_dir[i] {
            let c = pick_category(&mut rng);
            category[i] = c;
            size[i] = sample_size(&mut rng, c);
            files[i] = 1;
        }
    }
    // Children always have larger creation indices than their parent.
    for i in (1..n).rev() {
        let p = raw.parent[i] as usize;
        size[p] += size[i];
        files[p] += files[i];
        count[p] += count[i];
    }

    // Phase 2: emit in preorder, children sorted by size descending.
    let mut nodes: Vec<Node> = Vec::with_capacity(n);
    let mut names = String::with_capacity(n * 12);
    let mut stack: Vec<(u32, u32)> = vec![(0, u32::MAX)];
    let mut buf: Vec<(u64, u32)> = Vec::new();
    while let Some((t, new_parent)) = stack.pop() {
        let ti = t as usize;
        let id = nodes.len() as u32;
        let name_start = names.len();
        if t == 0 {
            names.push_str("root");
        } else if raw.is_dir[ti] {
            names.push_str("dir_");
            push_u32(&mut names, t);
        } else {
            names.push_str("file_");
            push_u32(&mut names, t);
            let exts = category[ti].extensions();
            let h = t.wrapping_mul(2_654_435_761) >> 16;
            names.push('.');
            names.push_str(exts[h as usize % exts.len()]);
        }
        let is_dir = raw.is_dir[ti];
        nodes.push(Node {
            parent: new_parent,
            subtree_len: count[ti],
            name_start: name_start as u32,
            files: files[ti],
            child_count: if is_dir { raw.child_cnt[ti] } else { 0 },
            size: size[ti],
            name_len: (names.len() - name_start).min(255) as u8,
            kind: if is_dir { Kind::Dir } else { Kind::File },
            category: category[ti],
            depth: raw.depth[ti],
        });
        if is_dir {
            let first = raw.first_child[ti];
            buf.clear();
            buf.extend((first..first + raw.child_cnt[ti]).map(|c| (size[c as usize], c)));
            buf.sort_unstable_by_key(|&(s, c)| (Reverse(s), c));
            for &(_, c) in buf.iter().rev() {
                stack.push((c, id));
            }
        }
    }
    Tree { nodes, names }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use std::sync::OnceLock;

    /// Shared 1M-node tree (seed 42) so tests do not regenerate it.
    pub fn big_tree() -> &'static Tree {
        static T: OnceLock<Tree> = OnceLock::new();
        T.get_or_init(|| generate(1_000_000, 42))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn invariants_hold() {
        let t = generate(60_000, 3);
        assert_eq!(t.len(), 60_000);
        assert_eq!(t.parent(NodeId::ROOT), None);
        assert_eq!(t.depth(NodeId::ROOT), 0);
        assert_eq!(t.subtree_len(NodeId::ROOT) as usize, t.len());
        for i in 0..t.len() as u32 {
            let id = NodeId(i);
            let mut sum = 0u64;
            let mut files = 0u32;
            let mut cnt = 0usize;
            let mut prev_size = u64::MAX;
            let mut sub = 1u32;
            for c in t.children(id) {
                assert_eq!(t.parent(c), Some(id));
                assert_eq!(t.depth(c), t.depth(id) + 1);
                assert!(t.size(c) <= prev_size, "children must be size-descending");
                prev_size = t.size(c);
                sum += t.size(c);
                files += t.files(c);
                sub += t.subtree_len(c);
                cnt += 1;
            }
            assert_eq!(cnt, t.child_count(id));
            assert_eq!(sub, t.subtree_len(id));
            match t.kind(id) {
                Kind::Dir => {
                    assert_eq!(sum, t.size(id));
                    assert_eq!(files, t.files(id));
                }
                Kind::File => {
                    assert_eq!(cnt, 0);
                    assert_eq!(t.files(id), 1);
                    assert!(t.size(id) >= 1);
                }
            }
        }
        let total_files = (0..t.len() as u32)
            .filter(|&i| t.kind(NodeId(i)) == Kind::File)
            .count();
        assert_eq!(t.files(NodeId::ROOT) as usize, total_files);
    }

    #[test]
    fn deterministic() {
        let a = generate(5_000, 9);
        let b = generate(5_000, 9);
        let c = generate(5_000, 10);
        let mut differs = false;
        for i in 0..a.len() as u32 {
            let id = NodeId(i);
            assert_eq!(a.name(id), b.name(id));
            assert_eq!(a.size(id), b.size(id));
            assert_eq!(a.parent(id), b.parent(id));
            differs |= a.size(id) != c.size(id);
        }
        assert!(differs);
    }

    #[test]
    fn tiny_trees() {
        for n in [0, 1, 2, 3, 10, 100] {
            let t = generate(n, 1);
            assert_eq!(t.len(), n.max(1));
        }
    }

    #[test]
    fn ancestors_names_paths() {
        let t = generate(2_000, 5);
        let leaf = (0..t.len() as u32)
            .map(NodeId)
            .rev()
            .find(|&i| t.depth(i) >= 2)
            .unwrap();
        let p = t.parent(leaf).unwrap();
        assert!(t.is_ancestor(NodeId::ROOT, leaf));
        assert!(t.is_ancestor(p, leaf));
        assert!(!t.is_ancestor(leaf, p));
        assert!(!t.is_ancestor(leaf, leaf));
        assert!(t.contains(leaf, leaf));
        let path = t.path(leaf);
        assert!(path.starts_with("root/"));
        assert!(path.ends_with(t.name(leaf)));
        assert_eq!(path.matches('/').count(), t.depth(leaf) as usize);
        for i in 1..t.len() as u32 {
            let id = NodeId(i);
            let name = t.name(id);
            match t.kind(id) {
                Kind::Dir => assert!(name.starts_with("dir_"), "{name}"),
                Kind::File => assert!(name.starts_with("file_") && name.contains('.'), "{name}"),
            }
        }
        let first = t.children(NodeId::ROOT).next().unwrap();
        assert_eq!(t.prev_sibling(first), None);
        let second = t.next_sibling(first).unwrap();
        assert_eq!(t.prev_sibling(second), Some(first));
    }

    #[test]
    fn sorted_children() {
        let t = generate(5_000, 2);
        let by_name = t.children_sorted(NodeId::ROOT, SortKey::NameAsc);
        assert_eq!(by_name.len(), t.child_count(NodeId::ROOT));
        assert!(by_name.windows(2).all(|w| t.name(w[0]) <= t.name(w[1])));
        let by_size = t.children_sorted(NodeId::ROOT, SortKey::SizeDesc);
        assert!(by_size.windows(2).all(|w| t.size(w[0]) >= t.size(w[1])));
    }

    #[test]
    fn generate_1m_timing_and_shape() {
        let start = Instant::now();
        let t = generate(1_000_000, 42);
        let el = start.elapsed();
        let mut max_depth = 0;
        let mut dirs = 0usize;
        let mut max_fan = 0;
        let mut small = 0usize;
        let mut cats = [0usize; 10];
        let mut max_file = 0u64;
        let mut min_file = u64::MAX;
        for i in 0..t.len() as u32 {
            let id = NodeId(i);
            max_depth = max_depth.max(t.depth(id));
            if t.kind(id) == Kind::Dir {
                dirs += 1;
                max_fan = max_fan.max(t.child_count(id));
                if (1..=30).contains(&t.child_count(id)) {
                    small += 1;
                }
            } else {
                cats[t.category(id) as usize] += 1;
                max_file = max_file.max(t.size(id));
                min_file = min_file.min(t.size(id));
            }
        }
        println!(
            "generate(1_000_000, 42): {:.1} ms; dirs {dirs} (fan-out 1..=30: {small}), max fan-out {max_fan}, max depth {max_depth}, \
             file size {min_file}..{max_file}, total {} bytes, categories {cats:?}",
            el.as_secs_f64() * 1e3,
            t.size(NodeId::ROOT)
        );
        assert_eq!(t.len(), 1_000_000);
        assert!(max_depth >= 10, "depth {max_depth}");
        assert!(max_fan >= 500);
        assert!(small * 10 >= dirs * 8, "most dirs must have 1-30 children");
        if !cfg!(debug_assertions) {
            assert!(el.as_secs_f64() < 2.0, "generate too slow: {el:?}");
        }
    }
}
