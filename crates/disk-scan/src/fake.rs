//! In-memory fake filesystem implementing [`DirReader`] for tests.
//!
//! Available with `cfg(test)` and with the `fake-fs` feature, so tests of
//! other crates can scan a synthetic tree without touching a disk.
//!
//! A tree is described with [`FakeFsBuilder`]: directories, files with
//! apparent and allocated sizes, hard links (shared [`FileId`], also links
//! whose other names are outside the tree), symbolic links (broken or not),
//! special files, mounts, and injected failures of every
//! [`EntryErrorKind`]. [`generate`] builds large deterministic trees from a
//! seed. [`Jittery`] and [`CancelAfter`] wrap any reader to perturb
//! scheduling or cancel at a chosen point.
//!
//! All paths given to the builder are absolute within the fake filesystem
//! (`/a/b`); the scan root of a test is usually `/`.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::time::{Duration, SystemTime};

use disk_core::ports::{
    AccessHint, Capabilities, DirReader, EntryError, EntryErrorKind, EntryFlags, EntryKind, FileId,
    FsToken, MountClass, MountInfo, MountToken, RawEntry, RawMeta, SymlinkInfo,
};

use crate::config::CancelToken;
use crate::model::to_u32;

/// Mount token of the root of every fake filesystem.
pub const ROOT_MOUNT: MountToken = MountToken::new(1);
/// Filesystem token of the root mount.
pub const ROOT_FS: FsToken = FsToken::new(1);
/// Default own size of a directory (like a typical `st_size` and one block).
pub const DIR_SIZE: u64 = 4096;

/// A malformed builder call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FakeError {
    /// The path does not exist.
    #[error("no such path: {0:?}")]
    NoSuchPath(PathBuf),
    /// The name is already taken in its directory.
    #[error("path exists already: {0:?}")]
    Exists(PathBuf),
    /// A path component is not a directory.
    #[error("not a directory: {0:?}")]
    NotADirectory(PathBuf),
    /// The path has a component other than a plain name.
    #[error("unsupported path component in {0:?}")]
    BadPath(PathBuf),
    /// The operation needs a non-directory entry.
    #[error("not a file-like entry: {0:?}")]
    NotAFile(PathBuf),
}

/// Builds an [`EntryError`] of the given kind without an OS code.
#[must_use]
pub const fn error(kind: EntryErrorKind) -> EntryError {
    EntryError {
        kind,
        os_code: None,
    }
}

/// Every error kind, for exhaustive tests (permission errors with both hints).
pub const ALL_ERROR_KINDS: [EntryErrorKind; 9] = [
    EntryErrorKind::PermissionDenied(None),
    EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
    EntryErrorKind::PermissionDenied(Some(AccessHint::PrivacyProtection)),
    EntryErrorKind::NotFound,
    EntryErrorKind::Io,
    EntryErrorKind::BrokenSymlink,
    EntryErrorKind::ChangedDuringScan,
    EntryErrorKind::MetadataUnavailable,
    EntryErrorKind::FilesystemUnavailable,
];

#[derive(Debug, Clone)]
enum FKind {
    Dir,
    File,
    Special,
    Symlink {
        target: Result<PathBuf, EntryError>,
        exists: Option<bool>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct FInode {
    pub(crate) apparent: u64,
    pub(crate) allocated: Option<u64>,
    pub(crate) mtime: Option<SystemTime>,
    /// Hard links whose names are outside the fake tree.
    pub(crate) extra_links: u64,
    /// Names inside the fake tree.
    pub(crate) names: u64,
    pub(crate) file_id: Option<FileId>,
    pub(crate) link_count_known: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FNode {
    pub(crate) name: OsString,
    pub(crate) parent: Option<usize>,
    kind: FKind,
    pub(crate) children: Vec<usize>,
    pub(crate) inode: usize,
    mount_override: Option<MountToken>,
    pub(crate) mount: MountToken,
    flags: EntryFlags,
    pub(crate) meta_error: Option<EntryError>,
    pub(crate) list_error: Option<EntryError>,
    pub(crate) open_error: Option<EntryError>,
}

impl FNode {
    pub(crate) const fn is_dir(&self) -> bool {
        matches!(self.kind, FKind::Dir)
    }
}

/// Describes a fake filesystem. See the [module documentation](self).
#[derive(Debug, Clone)]
pub struct FakeFsBuilder {
    nodes: Vec<FNode>,
    inodes: Vec<FInode>,
    mounts: Vec<MountInfo>,
    first_error: Option<FakeError>,
}

impl Default for FakeFsBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeFsBuilder {
    /// A filesystem with an empty root directory `/` on [`ROOT_MOUNT`].
    #[must_use]
    pub fn new() -> Self {
        let mut b = Self {
            nodes: Vec::new(),
            inodes: Vec::new(),
            mounts: vec![MountInfo {
                token: ROOT_MOUNT,
                filesystem: ROOT_FS,
                mount_point: PathBuf::from("/"),
                fs_type: OsString::from("ext4"),
                class: MountClass::Regular,
            }],
            first_error: None,
        };
        let inode = b.new_inode(DIR_SIZE, Some(DIR_SIZE));
        b.nodes.push(FNode {
            name: OsString::new(),
            parent: None,
            kind: FKind::Dir,
            children: Vec::new(),
            inode,
            mount_override: Some(ROOT_MOUNT),
            mount: ROOT_MOUNT,
            flags: EntryFlags::default(),
            meta_error: None,
            list_error: None,
            open_error: None,
        });
        b
    }

    fn new_inode(&mut self, apparent: u64, allocated: Option<u64>) -> usize {
        let idx = self.inodes.len();
        self.inodes.push(FInode {
            apparent,
            allocated,
            mtime: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            extra_links: 0,
            names: 0,
            file_id: Some(FileId::new(1, idx as u64 + 1)),
            link_count_known: true,
        });
        idx
    }

    fn fail(&mut self, e: FakeError) {
        if self.first_error.is_none() {
            self.first_error = Some(e);
        }
    }

    fn names_of(path: &Path) -> Result<Vec<&OsStr>, FakeError> {
        let mut out = Vec::new();
        for c in path.components() {
            match c {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(n) => out.push(n),
                _ => return Err(FakeError::BadPath(path.to_path_buf())),
            }
        }
        Ok(out)
    }

    fn child_named(&self, parent: usize, name: &OsStr) -> Option<usize> {
        self.nodes
            .get(parent)?
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes.get(c).is_some_and(|n| n.name == name))
    }

    fn lookup(&self, path: &Path) -> Result<usize, FakeError> {
        let mut cur = 0;
        for name in Self::names_of(path)? {
            cur = self
                .child_named(cur, name)
                .ok_or_else(|| FakeError::NoSuchPath(path.to_path_buf()))?;
        }
        Ok(cur)
    }

    /// Adds a node without checking for name clashes (callers guarantee uniqueness).
    fn push_node(&mut self, parent: usize, name: OsString, kind: FKind, inode: usize) -> usize {
        let idx = self.nodes.len();
        if let Some(i) = self.inodes.get_mut(inode) {
            i.names += 1;
        }
        self.nodes.push(FNode {
            name,
            parent: Some(parent),
            kind,
            children: Vec::new(),
            inode,
            mount_override: None,
            mount: ROOT_MOUNT,
            flags: EntryFlags::default(),
            meta_error: None,
            list_error: None,
            open_error: None,
        });
        if let Some(p) = self.nodes.get_mut(parent) {
            p.children.push(idx);
        }
        idx
    }

    /// `mkdir -p` for the directory path; returns its index.
    fn mkdirs(&mut self, path: &Path) -> Result<usize, FakeError> {
        let mut cur = 0;
        for name in Self::names_of(path)? {
            cur = if let Some(c) = self.child_named(cur, name) {
                if !self.nodes.get(c).is_some_and(FNode::is_dir) {
                    return Err(FakeError::NotADirectory(path.to_path_buf()));
                }
                c
            } else {
                let inode = self.new_inode(DIR_SIZE, Some(DIR_SIZE));
                self.push_node(cur, name.to_os_string(), FKind::Dir, inode)
            };
        }
        Ok(cur)
    }

    /// Creates a new leaf (file-like) entry; parents are created as needed.
    fn add_leaf(&mut self, path: &Path, kind: FKind, inode: Option<usize>) -> Option<usize> {
        let result = (|| {
            let name = path
                .file_name()
                .ok_or_else(|| FakeError::BadPath(path.to_path_buf()))?
                .to_os_string();
            let parent = path.parent().unwrap_or_else(|| Path::new("/"));
            let parent_idx = self.mkdirs(parent)?;
            if self.child_named(parent_idx, &name).is_some() {
                return Err(FakeError::Exists(path.to_path_buf()));
            }
            let inode = inode.unwrap_or_else(|| self.new_inode(0, Some(0)));
            Ok(self.push_node(parent_idx, name, kind, inode))
        })();
        match result {
            Ok(i) => Some(i),
            Err(e) => {
                self.fail(e);
                None
            }
        }
    }

    fn with_node(&mut self, path: &Path, f: impl FnOnce(&mut FNode)) -> &mut Self {
        match self.lookup(path) {
            Ok(i) => {
                if let Some(n) = self.nodes.get_mut(i) {
                    f(n);
                }
            }
            Err(e) => self.fail(e),
        }
        self
    }

    fn with_inode(&mut self, path: &Path, f: impl FnOnce(&mut FInode)) -> &mut Self {
        match self.lookup(path) {
            Ok(i) => {
                let inode = self.nodes.get(i).map(|n| n.inode);
                if let Some(ino) = inode.and_then(|k| self.inodes.get_mut(k)) {
                    f(ino);
                }
            }
            Err(e) => self.fail(e),
        }
        self
    }

    /// Creates a directory and its missing parents.
    pub fn dir(&mut self, path: impl AsRef<Path>) -> &mut Self {
        if let Err(e) = self.mkdirs(path.as_ref()) {
            self.fail(e);
        }
        self
    }

    /// Sets the own sizes of a directory (default: 4096/4096).
    pub fn dir_size(
        &mut self,
        path: impl AsRef<Path>,
        apparent: u64,
        allocated: Option<u64>,
    ) -> &mut Self {
        self.with_inode(path.as_ref(), |i| {
            i.apparent = apparent;
            i.allocated = allocated;
        })
    }

    /// Creates a regular file (parents are created as needed).
    pub fn file(
        &mut self,
        path: impl AsRef<Path>,
        apparent: u64,
        allocated: Option<u64>,
    ) -> &mut Self {
        let path = path.as_ref();
        if let Some(n) = self.add_leaf(path, FKind::File, None) {
            let ino = self.nodes.get(n).map_or(0, |x| x.inode);
            if let Some(i) = self.inodes.get_mut(ino) {
                i.apparent = apparent;
                i.allocated = allocated;
            }
        }
        self
    }

    /// Creates a special file (device, FIFO, socket).
    pub fn special(&mut self, path: impl AsRef<Path>, apparent: u64) -> &mut Self {
        if let Some(n) = self.add_leaf(path.as_ref(), FKind::Special, None) {
            let ino = self.nodes.get(n).map_or(0, |x| x.inode);
            if let Some(i) = self.inodes.get_mut(ino) {
                i.apparent = apparent;
                i.allocated = Some(0);
            }
        }
        self
    }

    /// Creates a symbolic link. `target_exists` says whether the target
    /// exists (a broken link has `false`). The link's own size is the target
    /// length, as on Unix.
    pub fn symlink(
        &mut self,
        path: impl AsRef<Path>,
        target: impl AsRef<Path>,
        target_exists: bool,
    ) -> &mut Self {
        self.symlink_with(path, Ok(target.as_ref().to_path_buf()), Some(target_exists))
    }

    /// Creates a symbolic link with full control over what the reader
    /// reports: the target (or a read failure) and whether it exists
    /// (`None` = could not be determined).
    pub fn symlink_with(
        &mut self,
        path: impl AsRef<Path>,
        target: Result<PathBuf, EntryError>,
        target_exists: Option<bool>,
    ) -> &mut Self {
        let len = target
            .as_ref()
            .map_or(0, |t| t.as_os_str().as_encoded_bytes().len() as u64);
        let kind = FKind::Symlink {
            target,
            exists: target_exists,
        };
        if let Some(n) = self.add_leaf(path.as_ref(), kind, None) {
            let ino = self.nodes.get(n).map_or(0, |x| x.inode);
            if let Some(i) = self.inodes.get_mut(ino) {
                i.apparent = len;
                i.allocated = Some(0);
            }
        }
        self
    }

    /// Adds another name for the file at `existing`: same inode, same
    /// [`FileId`], link count grows.
    pub fn hard_link(
        &mut self,
        new_path: impl AsRef<Path>,
        existing: impl AsRef<Path>,
    ) -> &mut Self {
        let existing = existing.as_ref();
        match self.lookup(existing) {
            Ok(i) => {
                let Some(src) = self.nodes.get(i).cloned() else {
                    return self;
                };
                if src.is_dir() {
                    self.fail(FakeError::NotAFile(existing.to_path_buf()));
                } else {
                    self.add_leaf(new_path.as_ref(), src.kind, Some(src.inode));
                }
            }
            Err(e) => self.fail(e),
        }
        self
    }

    /// Declares `extra` further hard links to the file at `path` whose names
    /// are outside the tree (the reported link count includes them).
    pub fn external_links(&mut self, path: impl AsRef<Path>, extra: u64) -> &mut Self {
        self.with_inode(path.as_ref(), |i| i.extra_links = extra)
    }

    /// Makes the reader report no [`FileId`] for the entry (the scanner
    /// cannot deduplicate it).
    pub fn unknown_file_id(&mut self, path: impl AsRef<Path>) -> &mut Self {
        self.with_inode(path.as_ref(), |i| i.file_id = None)
    }

    /// Makes the reader report no link count for the entry.
    pub fn unknown_link_count(&mut self, path: impl AsRef<Path>) -> &mut Self {
        self.with_inode(path.as_ref(), |i| i.link_count_known = false)
    }

    /// Sets the modification time (seconds since the Unix epoch; `None` = unknown).
    pub fn mtime(&mut self, path: impl AsRef<Path>, secs: Option<u64>) -> &mut Self {
        self.with_inode(path.as_ref(), |i| {
            i.mtime = secs.map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        })
    }

    /// Replaces the platform flags of an entry.
    pub fn flags(&mut self, path: impl AsRef<Path>, flags: EntryFlags) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.flags = flags)
    }

    /// Marks an entry as dataless (MAC-003).
    pub fn dataless(&mut self, path: impl AsRef<Path>) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.flags.dataless = true)
    }

    /// Marks a directory as a firmlink-like alias of another volume (MAC-001).
    pub fn volume_alias(&mut self, path: impl AsRef<Path>) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.flags.volume_alias = true)
    }

    /// Mounts a filesystem at the directory `path` (created if missing).
    /// The directory and everything below it carries `token`; a mount table
    /// entry is added. `automount` additionally sets the entry flag that an
    /// untriggered automount point reports.
    pub fn mount(
        &mut self,
        path: impl AsRef<Path>,
        token: MountToken,
        filesystem: FsToken,
        class: MountClass,
        fs_type: impl Into<OsString>,
    ) -> &mut Self {
        let path = path.as_ref();
        match self.mkdirs(path) {
            Ok(i) => {
                if let Some(n) = self.nodes.get_mut(i) {
                    n.mount_override = Some(token);
                    n.flags.mount_point = true;
                    n.flags.automount = class == MountClass::Automount;
                }
                let mount_point = Path::new("/").join(path.strip_prefix("/").unwrap_or(path));
                self.mounts.push(MountInfo {
                    token,
                    filesystem,
                    mount_point,
                    fs_type: fs_type.into(),
                    class,
                });
            }
            Err(e) => self.fail(e),
        }
        self
    }

    /// Changes the mount token of a directory without adding a mount table
    /// entry (a mount the table does not know about).
    pub fn mount_token_only(&mut self, path: impl AsRef<Path>, token: MountToken) -> &mut Self {
        match self.mkdirs(path.as_ref()) {
            Ok(i) => {
                if let Some(n) = self.nodes.get_mut(i) {
                    n.mount_override = Some(token);
                }
            }
            Err(e) => self.fail(e),
        }
        self
    }

    /// The entry's metadata cannot be read: its listing entry carries this error.
    pub fn meta_error(&mut self, path: impl AsRef<Path>, kind: EntryErrorKind) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.meta_error = Some(error(kind)))
    }

    /// The directory cannot be listed (`read_dir` fails).
    pub fn list_error(&mut self, path: impl AsRef<Path>, kind: EntryErrorKind) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.list_error = Some(error(kind)))
    }

    /// The directory cannot be opened by its parent (`open_child` fails),
    /// as when it vanishes between listing and reading.
    pub fn open_error(&mut self, path: impl AsRef<Path>, kind: EntryErrorKind) -> &mut Self {
        self.with_node(path.as_ref(), |n| n.open_error = Some(error(kind)))
    }

    /// Finishes the description.
    ///
    /// # Errors
    /// The first malformed builder call, if any.
    pub fn build(self) -> Result<FakeFs, FakeError> {
        if let Some(e) = self.first_error {
            return Err(e);
        }
        Ok(FakeFs::from_parts(self.nodes, self.inodes, self.mounts))
    }
}

/// An in-memory filesystem; see [`FakeFsBuilder`].
#[derive(Debug)]
pub struct FakeFs {
    pub(crate) nodes: Vec<FNode>,
    pub(crate) inodes: Vec<FInode>,
    mounts: Vec<MountInfo>,
    /// Per node: `read_dir` was called.
    listed: Vec<AtomicBool>,
    list_calls: AtomicUsize,
    /// Per node: indices of `children` sorted by name, for `open_child`.
    sorted: Vec<Vec<u32>>,
}

/// Directory handle of [`FakeFs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FakeDir(usize);

impl FakeFs {
    fn from_parts(mut nodes: Vec<FNode>, inodes: Vec<FInode>, mounts: Vec<MountInfo>) -> Self {
        // Parents precede children, so one forward pass resolves inheritance.
        for i in 0..nodes.len() {
            let inherited = nodes
                .get(i)
                .and_then(|n| n.parent)
                .and_then(|p| nodes.get(p))
                .map(|p| p.mount);
            if let Some(n) = nodes.get_mut(i) {
                n.mount = n.mount_override.or(inherited).unwrap_or(ROOT_MOUNT);
            }
        }
        let sorted = nodes
            .iter()
            .map(|n| {
                let mut v: Vec<u32> = n.children.iter().map(|&c| to_u32(c)).collect();
                v.sort_by(|&a, &b| {
                    let na = nodes.get(a as usize).map(|x| x.name.as_encoded_bytes());
                    let nb = nodes.get(b as usize).map(|x| x.name.as_encoded_bytes());
                    na.cmp(&nb)
                });
                v
            })
            .collect();
        let listed = nodes.iter().map(|_| AtomicBool::new(false)).collect();
        Self {
            nodes,
            inodes,
            mounts,
            listed,
            list_calls: AtomicUsize::new(0),
            sorted,
        }
    }

    /// The mount table of this filesystem.
    #[must_use]
    pub fn mounts(&self) -> &[MountInfo] {
        &self.mounts
    }

    /// Number of entries (the root included).
    #[must_use]
    pub const fn entry_count(&self) -> usize {
        self.nodes.len()
    }

    /// Total number of `read_dir` calls so far.
    #[must_use]
    pub fn list_calls(&self) -> usize {
        self.list_calls.load(AtomicOrdering::Relaxed)
    }

    /// Whether the directory at `path` was listed (by `read_dir`) so far.
    #[must_use]
    pub fn was_listed(&self, path: impl AsRef<Path>) -> bool {
        self.find(path.as_ref())
            .and_then(|i| self.listed.get(i))
            .is_some_and(|f| f.load(AtomicOrdering::Relaxed))
    }

    fn find(&self, path: &Path) -> Option<usize> {
        let mut cur = 0;
        for c in path.components() {
            match c {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(name) => cur = self.child(cur, name)?,
                _ => return None,
            }
        }
        Some(cur)
    }

    fn child(&self, parent: usize, name: &OsStr) -> Option<usize> {
        let sorted = self.sorted.get(parent)?;
        let key = name.as_encoded_bytes();
        sorted
            .binary_search_by(|&c| {
                self.nodes
                    .get(c as usize)
                    .map_or(Ordering::Greater, |n| n.name.as_encoded_bytes().cmp(key))
            })
            .ok()
            .and_then(|i| sorted.get(i))
            .map(|&c| c as usize)
    }

    fn raw_entry(&self, idx: usize) -> Result<RawEntry, EntryError> {
        let node = self
            .nodes
            .get(idx)
            .ok_or_else(|| error(EntryErrorKind::NotFound))?;
        let ino = self
            .inodes
            .get(node.inode)
            .ok_or_else(|| error(EntryErrorKind::Io))?;
        let (kind, symlink) = match &node.kind {
            FKind::Dir => (EntryKind::Dir, None),
            FKind::File => (EntryKind::File, None),
            FKind::Special => (EntryKind::Special, None),
            FKind::Symlink { target, exists } => (
                EntryKind::Symlink,
                Some(SymlinkInfo {
                    target: target.clone(),
                    target_exists: *exists,
                }),
            ),
        };
        let meta = node.meta_error.as_ref().map_or_else(
            || {
                Ok(RawMeta {
                    apparent: ino.apparent,
                    allocated: ino.allocated,
                    mtime: ino.mtime,
                    birth: None,
                    link_count: ino.link_count_known.then(|| {
                        if node.is_dir() {
                            2
                        } else {
                            ino.names + ino.extra_links
                        }
                    }),
                    file_id: ino.file_id,
                    mount: node.mount,
                    flags: node.flags,
                    symlink,
                })
            },
            |e| Err(e.clone()),
        );
        Ok(RawEntry {
            name: node.name.clone(),
            kind,
            meta,
        })
    }
}

impl DirReader for FakeFs {
    type Dir = FakeDir;

    fn root(&self, path: &Path) -> Result<(RawEntry, Option<FakeDir>), EntryError> {
        let idx = self
            .find(path)
            .ok_or_else(|| error(EntryErrorKind::NotFound))?;
        let entry = self.raw_entry(idx)?;
        if let Err(e) = &entry.meta {
            return Err(e.clone());
        }
        let dir = (entry.kind == EntryKind::Dir).then_some(FakeDir(idx));
        Ok((entry, dir))
    }

    fn read_dir(&self, dir: &FakeDir) -> Result<Vec<RawEntry>, EntryError> {
        self.list_calls.fetch_add(1, AtomicOrdering::Relaxed);
        if let Some(f) = self.listed.get(dir.0) {
            f.store(true, AtomicOrdering::Relaxed);
        }
        let node = self
            .nodes
            .get(dir.0)
            .ok_or_else(|| error(EntryErrorKind::NotFound))?;
        if let Some(e) = &node.list_error {
            return Err(e.clone());
        }
        node.children.iter().map(|&c| self.raw_entry(c)).collect()
    }

    fn open_child(&self, parent: &FakeDir, name: &OsStr) -> Result<FakeDir, EntryError> {
        let idx = self
            .child(parent.0, name)
            .ok_or_else(|| error(EntryErrorKind::NotFound))?;
        let node = self
            .nodes
            .get(idx)
            .ok_or_else(|| error(EntryErrorKind::NotFound))?;
        if let Some(e) = &node.open_error {
            return Err(e.clone());
        }
        if node.is_dir() {
            Ok(FakeDir(idx))
        } else {
            Err(error(EntryErrorKind::ChangedDuringScan))
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            birth_time: false,
            allocated_size: true,
            mount_identity: true,
            dataless_detection: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Wrappers
// ---------------------------------------------------------------------------

const fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Wraps a reader and randomly delays directory listings, to vary the
/// scheduling of a scan. The delays are derived from `seed` and a call
/// counter, so a run is reproducible up to thread interleaving.
#[derive(Debug)]
pub struct Jittery<R> {
    inner: R,
    seed: u64,
    max_micros: u64,
    calls: AtomicUsize,
}

impl<R> Jittery<R> {
    /// Wraps `inner`; each listing sleeps up to `max_micros` microseconds
    /// (or only yields), chosen pseudo-randomly.
    #[must_use]
    pub const fn new(inner: R, seed: u64, max_micros: u64) -> Self {
        Self {
            inner,
            seed,
            max_micros,
            calls: AtomicUsize::new(0),
        }
    }

    /// The wrapped reader.
    #[must_use]
    pub const fn inner(&self) -> &R {
        &self.inner
    }

    fn perturb(&self) {
        let n = self.calls.fetch_add(1, AtomicOrdering::Relaxed) as u64;
        let r = splitmix(self.seed ^ splitmix(n));
        match r & 3 {
            0 if self.max_micros > 0 => {
                std::thread::sleep(Duration::from_micros((r >> 8) % self.max_micros));
            }
            1 => std::thread::yield_now(),
            _ => {}
        }
    }
}

impl<R: DirReader> DirReader for Jittery<R> {
    type Dir = R::Dir;

    fn root(&self, path: &Path) -> Result<(RawEntry, Option<Self::Dir>), EntryError> {
        self.inner.root(path)
    }

    fn read_dir(&self, dir: &Self::Dir) -> Result<Vec<RawEntry>, EntryError> {
        self.perturb();
        self.inner.read_dir(dir)
    }

    fn open_child(&self, parent: &Self::Dir, name: &OsStr) -> Result<Self::Dir, EntryError> {
        self.inner.open_child(parent, name)
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
}

/// Wraps a reader and cancels `token` when the `after`-th directory listing
/// (counting from 0) starts.
#[derive(Debug)]
pub struct CancelAfter<R> {
    inner: R,
    token: CancelToken,
    after: usize,
    calls: AtomicUsize,
}

impl<R> CancelAfter<R> {
    /// Wraps `inner`.
    #[must_use]
    pub const fn new(inner: R, token: CancelToken, after: usize) -> Self {
        Self {
            inner,
            token,
            after,
            calls: AtomicUsize::new(0),
        }
    }
}

impl<R: DirReader> DirReader for CancelAfter<R> {
    type Dir = R::Dir;

    fn root(&self, path: &Path) -> Result<(RawEntry, Option<Self::Dir>), EntryError> {
        self.inner.root(path)
    }

    fn read_dir(&self, dir: &Self::Dir) -> Result<Vec<RawEntry>, EntryError> {
        if self.calls.fetch_add(1, AtomicOrdering::Relaxed) >= self.after {
            self.token.cancel();
        }
        self.inner.read_dir(dir)
    }

    fn open_child(&self, parent: &Self::Dir, name: &OsStr) -> Result<Self::Dir, EntryError> {
        self.inner.open_child(parent, name)
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
}

// ---------------------------------------------------------------------------
// Generator
// ---------------------------------------------------------------------------

/// Small deterministic generator (xorshift64*), so no `rand` dependency.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(splitmix(seed) | 1)
    }

    const fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `lo..=hi`.
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        lo + u32::try_from(self.next() % u64::from(hi - lo + 1)).unwrap_or(0)
    }

    fn percent(&mut self, p: u8) -> bool {
        p > 0 && (self.next() % 100) < u64::from(p)
    }
}

/// Parameters of [`generate`]. Equal specs give identical filesystems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenSpec {
    /// Seed of the pseudo-random generator.
    pub seed: u64,
    /// Stop creating entries after this many (the tree may end up a bit smaller).
    pub max_entries: usize,
    /// Depth limit (the root has depth 0).
    pub max_depth: u32,
    /// Subdirectories per directory, inclusive range.
    pub dirs_per_dir: (u32, u32),
    /// Files and other leaves per directory, inclusive range.
    pub files_per_dir: (u32, u32),
    /// Share of leaves that are extra names of an existing file, in percent.
    pub hardlink_percent: u8,
    /// Share of leaves that are symbolic links, in percent.
    pub symlink_percent: u8,
    /// Share of leaves that are special files, in percent.
    pub special_percent: u8,
    /// Share of entries with an injected failure (metadata, listing or open), in percent.
    pub error_percent: u8,
    /// Share of files with an unknown allocated size, in percent.
    pub unknown_alloc_percent: u8,
}

impl GenSpec {
    /// A broad, shallow tree of about `entries` entries.
    #[must_use]
    pub const fn wide(seed: u64, entries: usize) -> Self {
        Self {
            seed,
            max_entries: entries,
            max_depth: 6,
            dirs_per_dir: (2, 8),
            files_per_dir: (4, 40),
            hardlink_percent: 3,
            symlink_percent: 2,
            special_percent: 1,
            error_percent: 0,
            unknown_alloc_percent: 1,
        }
    }

    /// A chain of `depth` nested directories with a few files in each.
    #[must_use]
    pub const fn deep(seed: u64, depth: u32) -> Self {
        Self {
            seed,
            max_entries: usize::MAX,
            max_depth: depth,
            dirs_per_dir: (1, 1),
            files_per_dir: (0, 3),
            hardlink_percent: 5,
            symlink_percent: 5,
            special_percent: 0,
            error_percent: 0,
            unknown_alloc_percent: 0,
        }
    }
}

const GEN_ERRORS: [EntryErrorKind; 6] = [
    EntryErrorKind::PermissionDenied(Some(AccessHint::Permissions)),
    EntryErrorKind::NotFound,
    EntryErrorKind::Io,
    EntryErrorKind::ChangedDuringScan,
    EntryErrorKind::MetadataUnavailable,
    EntryErrorKind::FilesystemUnavailable,
];

/// Generates a deterministic filesystem from `spec`.
///
/// Names are unique and not sorted in insertion order, directory sizes are
/// the default, file sizes mix empty, small, large and huge files, hard links
/// point to earlier files anywhere in the tree (some files also have links
/// outside the tree).
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one linear generator; splitting it would obscure the order of random draws"
)]
pub fn generate(spec: &GenSpec) -> FakeFs {
    let mut b = FakeFsBuilder::new();
    let mut rng = Rng::new(spec.seed);
    // Files that can be hard-linked later: (inode, kind).
    let mut linkable: Vec<(usize, bool)> = Vec::new();
    let mut counter: u64 = 0;
    let mut queue: VecDeque<(usize, u32)> = VecDeque::from([(0, 0)]);

    while let Some((dir, depth)) = queue.pop_front() {
        if b.nodes.len() >= spec.max_entries {
            break;
        }
        let n_files = rng.range(spec.files_per_dir.0, spec.files_per_dir.1);
        for _ in 0..n_files {
            if b.nodes.len() >= spec.max_entries {
                break;
            }
            counter += 1;
            let name = OsString::from(format!("{:x}.{}", rng.next() % 4096, counter));
            let roll = rng.range(0, 99);
            let (kind, inode) = if rng.percent(spec.hardlink_percent) && !linkable.is_empty() {
                let pick = rng.range(0, to_u32(linkable.len() - 1)) as usize;
                let (ino, is_special) = linkable.get(pick).copied().unwrap_or((0, false));
                (
                    if is_special {
                        FKind::Special
                    } else {
                        FKind::File
                    },
                    ino,
                )
            } else if rng.percent(spec.symlink_percent) {
                let exists = rng.percent(50);
                let ino = b.new_inode(rng.range(1, 60).into(), Some(0));
                (
                    FKind::Symlink {
                        target: Ok(PathBuf::from(format!("../t{counter}"))),
                        exists: Some(exists),
                    },
                    ino,
                )
            } else if rng.percent(spec.special_percent) {
                let ino = b.new_inode(0, Some(0));
                linkable.push((ino, true));
                (FKind::Special, ino)
            } else {
                let apparent: u64 = match roll {
                    0..=7 => 0,
                    8..=69 => u64::from(rng.range(1, 8192)),
                    70..=94 => u64::from(rng.range(8192, 4_000_000)),
                    95..=98 => u64::from(rng.range(4_000_000, u32::MAX)),
                    _ => u64::from(rng.range(1, u32::MAX)) << 12,
                };
                let allocated = if rng.percent(spec.unknown_alloc_percent) {
                    None
                } else if apparent > 1 << 20 && rng.percent(10) {
                    Some(apparent / 8 / 4096 * 4096) // sparse
                } else {
                    Some(apparent.div_ceil(4096) * 4096)
                };
                let ino = b.new_inode(apparent, allocated);
                if let Some(i) = b.inodes.get_mut(ino) {
                    i.mtime = Some(
                        SystemTime::UNIX_EPOCH + Duration::from_secs(rng.next() % 1_900_000_000),
                    );
                    if rng.percent(5) {
                        i.extra_links = u64::from(rng.range(1, 3));
                    }
                }
                linkable.push((ino, false));
                (FKind::File, ino)
            };
            let idx = b.push_node(dir, name, kind, inode);
            if rng.percent(spec.error_percent)
                && let Some(n) = b.nodes.get_mut(idx)
            {
                let k = GEN_ERRORS.get(rng.range(0, 5) as usize).copied();
                n.meta_error = k.map(error);
            }
        }
        if depth < spec.max_depth {
            let n_dirs = rng.range(spec.dirs_per_dir.0, spec.dirs_per_dir.1);
            for _ in 0..n_dirs {
                if b.nodes.len() >= spec.max_entries {
                    break;
                }
                counter += 1;
                let name = OsString::from(format!("d{:x}.{}", rng.next() % 4096, counter));
                let ino = b.new_inode(DIR_SIZE, Some(DIR_SIZE));
                let idx = b.push_node(dir, name, FKind::Dir, ino);
                if rng.percent(spec.error_percent) {
                    let k = GEN_ERRORS.get(rng.range(0, 5) as usize).copied();
                    if let Some(n) = b.nodes.get_mut(idx) {
                        match rng.range(0, 2) {
                            0 => n.meta_error = k.map(error),
                            1 => n.list_error = k.map(error),
                            _ => n.open_error = k.map(error),
                        }
                    }
                }
                queue.push_back((idx, depth + 1));
            }
        }
    }
    FakeFs::from_parts(b.nodes, b.inodes, b.mounts)
}
