//! Versioned `.dascan` snapshot save and load (ADR-0012).
//!
//! A file is a 16-byte header followed by a zstd-compressed (level 3)
//! `postcard` encoding of [`SavedSnapshotV1`]. The DTO is separate from the
//! in-memory types, so `disk-core` keeps no serde dependency. Loading checks
//! every invariant by rebuilding through
//! [`SnapshotBuilder`](disk_core::snapshot::SnapshotBuilder); a malformed file
//! never panics.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use disk_core::age::{AgeHist, BUCKET_COUNT};
use disk_core::names::os_string_from_encoded;
use disk_core::ports::{AccessHint, Capabilities, EntryError, EntryErrorKind, FileId, FsToken};
use disk_core::snapshot::{
    FsInfo, NodeFlags, NodeId, NodeKind, NodeSpec, ScanWarning, SideTable, Snapshot,
    SnapshotBuilder, Summary,
};
use serde::{Deserialize, Serialize};

pub mod export;

/// Magic bytes at the start of every `.dascan` file.
pub const MAGIC: [u8; 8] = *b"DASCAN\0\0";

/// Format version written by this crate.
pub const FORMAT_VERSION: u32 = 1;

/// Size of the fixed file header: magic, version and flags.
pub const HEADER_LEN: usize = 16;

/// Compression level of the saved payload (ADR-0012).
const ZSTD_LEVEL: i32 = 3;

/// Header flags of version 1; no flags are defined yet.
const FLAGS: u32 = 0;

/// Why a snapshot could not be saved or loaded.
#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    /// The file could not be read or written, or the payload could not be
    /// compressed.
    #[error("snapshot I/O failed: {0}")]
    Io(#[from] io::Error),
    /// The file is damaged or violates a snapshot invariant.
    #[error("the snapshot file is corrupt: {0}")]
    Corrupt(String),
    /// The file uses a format version from a newer build.
    #[error("unsupported snapshot format version {0}")]
    UnsupportedVersion(u32),
}

/// Writes `snapshot` to `path` as a `.dascan` file (SAVE-001, ADR-0012).
///
/// # Errors
/// [`PersistError::Io`] if the file or the compressed payload cannot be
/// written, [`PersistError::Corrupt`] if a timestamp does not fit the format.
pub fn save(path: &Path, snapshot: &Snapshot) -> Result<(), PersistError> {
    let bytes = encode(snapshot)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Loads and validates a `.dascan` file (SAVE-001, ADR-0012).
///
/// # Errors
/// [`PersistError::Io`] if the file cannot be read,
/// [`PersistError::UnsupportedVersion`] for a newer format, and
/// [`PersistError::Corrupt`] for anything that is not a valid snapshot.
pub fn load(path: &Path) -> Result<Snapshot, PersistError> {
    let bytes = std::fs::read(path)?;
    decode(&bytes)
}

/// Encodes `snapshot` into a complete `.dascan` byte string (ADR-0012).
///
/// # Errors
/// [`PersistError::Io`] if the payload cannot be compressed, or
/// [`PersistError::Corrupt`] if a timestamp does not fit the format.
pub fn encode(snapshot: &Snapshot) -> Result<Vec<u8>, PersistError> {
    let saved = SavedSnapshotV1::from_snapshot(snapshot)?;
    let payload = postcard::to_allocvec(&saved).map_err(|error| {
        PersistError::Io(io::Error::other(format!(
            "could not encode the snapshot payload: {error}"
        )))
    })?;
    let compressed = zstd::stream::encode_all(payload.as_slice(), ZSTD_LEVEL)?;
    let mut bytes = Vec::with_capacity(HEADER_LEN.saturating_add(compressed.len()));
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&FLAGS.to_le_bytes());
    bytes.extend_from_slice(&compressed);
    Ok(bytes)
}

/// Decodes and validates a complete `.dascan` byte string (ADR-0012).
///
/// # Errors
/// [`PersistError::UnsupportedVersion`] for a newer format and
/// [`PersistError::Corrupt`] for a damaged file or a snapshot invariant
/// violation.
pub fn decode(bytes: &[u8]) -> Result<Snapshot, PersistError> {
    let Some(magic) = bytes.get(..MAGIC.len()) else {
        return Err(corrupt("the file is truncated before the header"));
    };
    if magic != MAGIC {
        return Err(corrupt("the file does not start with the DASCAN magic"));
    }
    let version = header_u32(bytes, 8).ok_or_else(|| corrupt("the header is truncated"))?;
    let flags = header_u32(bytes, 12).ok_or_else(|| corrupt("the header is truncated"))?;
    if version > FORMAT_VERSION {
        return Err(PersistError::UnsupportedVersion(version));
    }
    if version != FORMAT_VERSION {
        return Err(corrupt(format!(
            "format version {version} is not supported by this build"
        )));
    }
    if flags != FLAGS {
        return Err(corrupt(format!("unknown header flags {flags:#x}")));
    }

    let Some(compressed) = bytes.get(HEADER_LEN..) else {
        return Err(corrupt("the file is truncated before the payload"));
    };
    if compressed.is_empty() {
        return Err(corrupt("the file has no compressed payload"));
    }
    let payload = zstd::stream::decode_all(compressed)
        .map_err(|error| corrupt(format!("could not decompress the payload: {error}")))?;
    let (saved, rest) = postcard::take_from_bytes::<SavedSnapshotV1>(&payload)
        .map_err(|error| corrupt(format!("could not decode the payload: {error}")))?;
    if !rest.is_empty() {
        return Err(corrupt(format!(
            "{} bytes remain after the saved snapshot",
            rest.len()
        )));
    }
    saved.into_snapshot()
}

fn corrupt(reason: impl Into<String>) -> PersistError {
    PersistError::Corrupt(reason.into())
}

/// One little-endian `u32` at `offset`, if the header is long enough.
fn header_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let field: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(field))
}

/// Stored version of one snapshot (ADR-0012 §2).
#[derive(Debug, Serialize, Deserialize)]
struct SavedSnapshotV1 {
    /// Version of the build that wrote the file.
    producing_version: String,
    /// Raw encoded bytes of the scan root (ADR-0005 §8).
    root_path: Vec<u8>,
    /// Reference time of the scan (ADR-0007).
    reference_time: SavedTime,
    /// Optional platform features of the producing reader.
    capabilities: SavedCapabilities,
    /// Nodes in preorder.
    nodes: Vec<SavedNode>,
    /// Symlink side table, sorted by node id.
    symlinks: Vec<(u32, SavedSymlink)>,
    /// Error side table, sorted by node id.
    errors: Vec<(u32, SavedError)>,
    /// Hard-link side table, sorted by node id.
    hardlinks: Vec<(u32, u32)>,
    /// File-identity side table, sorted by node id.
    file_ids: Vec<(u32, SavedFileId)>,
    /// Age side table, sorted by node id.
    dir_age: Vec<(u32, SavedAgeHist)>,
    /// Filesystem-boundary side table, sorted by node id.
    filesystems: Vec<(u32, u32)>,
    /// Filesystem list the `filesystems` table indexes into.
    fs: Vec<SavedFsInfo>,
    /// Final totals of the producing scan.
    summary: SavedSummary,
    /// Recorded errors per class.
    error_counts: Vec<u64>,
    /// Non-fatal warnings, sorted by the builder.
    warnings: Vec<SavedWarning>,
}

impl SavedSnapshotV1 {
    /// Copies every field of `snapshot` into the DTO.
    fn from_snapshot(snapshot: &Snapshot) -> Result<Self, PersistError> {
        let mut nodes = Vec::with_capacity(snapshot.len());
        for (id, node) in snapshot.nodes() {
            let name = snapshot
                .name_bytes(id)
                .ok_or_else(|| corrupt(format!("node {id} has no name")))?;
            nodes.push(SavedNode {
                name: name.to_vec(),
                parent: node.parent().map(NodeId::raw),
                subtree_len: node.subtree_len(),
                kind: node.kind().into(),
                flags: node.flags().bits(),
                error: node.error().map(Into::into),
                mtime: node.mtime().map(SavedTime::from_system_time),
                alloc_total: node.alloc_total(),
                apparent_total: node.apparent_total(),
                files: node.files(),
                dirs: node.dirs(),
                inodes: node.inodes(),
            });
        }

        let symlinks = snapshot
            .symlinks()
            .rows()
            .iter()
            .map(|(id, target)| {
                let target = match target {
                    Ok(target) => Ok(target.as_os_str().as_encoded_bytes().to_vec()),
                    Err(error) => Err(SavedError::from(error)),
                };
                (id.raw(), SavedSymlink { target })
            })
            .collect();
        let errors = snapshot
            .errors()
            .rows()
            .iter()
            .map(|(id, error)| (id.raw(), SavedError::from(error)))
            .collect();
        let hardlinks = snapshot
            .hardlinks()
            .rows()
            .iter()
            .map(|(id, canonical)| (id.raw(), canonical.raw()))
            .collect();
        let file_ids = snapshot
            .file_ids()
            .rows()
            .iter()
            .map(|(id, file_id)| {
                (
                    id.raw(),
                    SavedFileId {
                        volume: file_id.volume(),
                        index: file_id.index(),
                    },
                )
            })
            .collect();
        let dir_age = snapshot
            .dir_age_rows()
            .iter()
            .map(|(id, hist)| (id.raw(), SavedAgeHist::from(hist)))
            .collect();
        let filesystems = snapshot
            .filesystems()
            .rows()
            .iter()
            .map(|(id, index)| (id.raw(), *index))
            .collect();
        let fs = snapshot
            .fs()
            .iter()
            .map(|info| SavedFsInfo {
                token: info.token.raw(),
                mount_point: info.mount_point.as_os_str().as_encoded_bytes().to_vec(),
                fs_type: info.fs_type.as_os_str().as_encoded_bytes().to_vec(),
            })
            .collect();
        let summary = SavedSummary::from(snapshot.summary());
        let error_counts = snapshot.error_counts().to_vec();
        let warnings = snapshot.warnings().iter().map(SavedWarning::from).collect();

        Ok(Self {
            producing_version: env!("CARGO_PKG_VERSION").to_owned(),
            root_path: snapshot.root_path().as_os_str().as_encoded_bytes().to_vec(),
            reference_time: SavedTime::from_system_time(snapshot.reference_time()),
            capabilities: SavedCapabilities::from(snapshot.capabilities()),
            nodes,
            symlinks,
            errors,
            hardlinks,
            file_ids,
            dir_age,
            filesystems,
            fs,
            summary,
            error_counts,
            warnings,
        })
    }

    /// Rebuilds and validates a snapshot through [`SnapshotBuilder`].
    #[expect(
        clippy::too_many_lines,
        reason = "one linear rebuild pass; splitting it would obscure validation order"
    )]
    fn into_snapshot(self) -> Result<Snapshot, PersistError> {
        let root_path = PathBuf::from(os_string_from_encoded(&self.root_path));
        let reference_time = self.reference_time.to_system_time()?;
        let mut builder = SnapshotBuilder::new(root_path, reference_time, self.capabilities.into());
        let name_bytes = self.nodes.iter().map(|node| node.name.len()).sum::<usize>();
        builder.reserve(self.nodes.len(), name_bytes);

        for (index, node) in self.nodes.iter().enumerate() {
            if node.flags & !NodeFlags::ALL.bits() != 0 {
                return Err(corrupt(format!(
                    "node {index} has unknown flag bits {:#x}",
                    node.flags
                )));
            }
            let spec = NodeSpec {
                parent: node.parent.map(NodeId::from_index),
                subtree_len: node.subtree_len,
                kind: node.kind.into(),
                flags: NodeFlags::from_bits(node.flags),
                error: node.error.map(Into::into),
                mtime: node.mtime.map(SavedTime::to_system_time).transpose()?,
                alloc_total: node.alloc_total,
                apparent_total: node.apparent_total,
                files: node.files,
                dirs: node.dirs,
                inodes: node.inodes,
            };
            builder
                .push_node_encoded(&node.name, spec)
                .map_err(|error| corrupt(format!("node {index} is invalid: {error}")))?;
        }

        builder.set_symlinks(SideTable::from_rows(
            self.symlinks
                .into_iter()
                .map(|(id, symlink)| {
                    let target = symlink
                        .target
                        .map(|target| PathBuf::from(os_string_from_encoded(&target)))
                        .map_err(EntryError::from);
                    (NodeId::from_index(id), target)
                })
                .collect(),
        ));
        builder.set_errors(SideTable::from_rows(
            self.errors
                .into_iter()
                .map(|(id, error)| (NodeId::from_index(id), error.into()))
                .collect(),
        ));
        builder.set_hardlinks(SideTable::from_rows(
            self.hardlinks
                .into_iter()
                .map(|(id, canonical)| (NodeId::from_index(id), NodeId::from_index(canonical)))
                .collect(),
        ));
        builder.set_file_ids(SideTable::from_rows(
            self.file_ids
                .into_iter()
                .map(|(id, file_id)| {
                    (
                        NodeId::from_index(id),
                        FileId::new(file_id.volume, file_id.index),
                    )
                })
                .collect(),
        ));
        builder.set_dir_age(SideTable::from_rows(
            self.dir_age
                .into_iter()
                .map(|(id, hist)| {
                    hist.into_age_hist()
                        .map(|hist| (NodeId::from_index(id), hist))
                })
                .collect::<Result<Vec<_>, _>>()?,
        ));
        builder.set_filesystems(SideTable::from_rows(
            self.filesystems
                .into_iter()
                .map(|(id, index)| (NodeId::from_index(id), index))
                .collect(),
        ));
        builder.set_fs(
            self.fs
                .into_iter()
                .map(|info| FsInfo {
                    token: FsToken::new(info.token),
                    mount_point: PathBuf::from(os_string_from_encoded(&info.mount_point)),
                    fs_type: os_string_from_encoded(&info.fs_type),
                })
                .collect(),
        );
        builder.set_elapsed(self.summary.elapsed.into_duration()?);
        builder.set_warnings(
            self.warnings
                .into_iter()
                .map(SavedWarning::into_scan_warning)
                .collect(),
        );

        let snapshot = builder
            .build()
            .map_err(|error| corrupt(format!("snapshot invariants are violated: {error}")))?;
        self.summary.validate(&snapshot)?;

        if self.error_counts.as_slice() != snapshot.error_counts() {
            return Err(corrupt(
                "saved error counts disagree with the rebuilt snapshot",
            ));
        }
        // The producing version is informational; a file from another build
        // stays readable as long as its format version is known.
        let _ = self.producing_version;
        Ok(snapshot)
    }
}

/// One stored node record (ADR-0005 §2).
#[derive(Debug, Serialize, Deserialize)]
struct SavedNode {
    name: Vec<u8>,
    parent: Option<u32>,
    subtree_len: u32,
    kind: SavedNodeKind,
    flags: u16,
    error: Option<SavedErrorKind>,
    mtime: Option<SavedTime>,
    alloc_total: u64,
    apparent_total: u64,
    files: u32,
    dirs: u32,
    inodes: u32,
}

/// Kind of a stored node (ADR-0005 §2).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum SavedNodeKind {
    File,
    Dir,
    Symlink,
    Special,
}

impl From<NodeKind> for SavedNodeKind {
    fn from(kind: NodeKind) -> Self {
        match kind {
            NodeKind::File => Self::File,
            NodeKind::Dir => Self::Dir,
            NodeKind::Symlink => Self::Symlink,
            NodeKind::Special => Self::Special,
        }
    }
}

impl From<SavedNodeKind> for NodeKind {
    fn from(kind: SavedNodeKind) -> Self {
        match kind {
            SavedNodeKind::File => Self::File,
            SavedNodeKind::Dir => Self::Dir,
            SavedNodeKind::Symlink => Self::Symlink,
            SavedNodeKind::Special => Self::Special,
        }
    }
}

/// Classified error of one entry (spec SCAN-030).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum SavedErrorKind {
    PermissionDenied(Option<SavedAccessHint>),
    NotFound,
    Io,
    BrokenSymlink,
    ChangedDuringScan,
    MetadataUnavailable,
    FilesystemUnavailable,
}

/// Hint attached to a permission failure (spec MAC-002).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum SavedAccessHint {
    Permissions,
    PrivacyProtection,
}

impl From<EntryErrorKind> for SavedErrorKind {
    fn from(kind: EntryErrorKind) -> Self {
        match kind {
            EntryErrorKind::PermissionDenied(hint) => Self::PermissionDenied(hint.map(Into::into)),
            EntryErrorKind::NotFound => Self::NotFound,
            EntryErrorKind::Io => Self::Io,
            EntryErrorKind::BrokenSymlink => Self::BrokenSymlink,
            EntryErrorKind::ChangedDuringScan => Self::ChangedDuringScan,
            EntryErrorKind::MetadataUnavailable => Self::MetadataUnavailable,
            EntryErrorKind::FilesystemUnavailable => Self::FilesystemUnavailable,
        }
    }
}

impl From<SavedErrorKind> for EntryErrorKind {
    fn from(kind: SavedErrorKind) -> Self {
        match kind {
            SavedErrorKind::PermissionDenied(hint) => Self::PermissionDenied(hint.map(Into::into)),
            SavedErrorKind::NotFound => Self::NotFound,
            SavedErrorKind::Io => Self::Io,
            SavedErrorKind::BrokenSymlink => Self::BrokenSymlink,
            SavedErrorKind::ChangedDuringScan => Self::ChangedDuringScan,
            SavedErrorKind::MetadataUnavailable => Self::MetadataUnavailable,
            SavedErrorKind::FilesystemUnavailable => Self::FilesystemUnavailable,
        }
    }
}

impl From<AccessHint> for SavedAccessHint {
    fn from(hint: AccessHint) -> Self {
        match hint {
            AccessHint::Permissions => Self::Permissions,
            AccessHint::PrivacyProtection => Self::PrivacyProtection,
        }
    }
}

impl From<SavedAccessHint> for AccessHint {
    fn from(hint: SavedAccessHint) -> Self {
        match hint {
            SavedAccessHint::Permissions => Self::Permissions,
            SavedAccessHint::PrivacyProtection => Self::PrivacyProtection,
        }
    }
}

/// Full per-entry error (spec SCAN-030).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedError {
    kind: SavedErrorKind,
    os_code: Option<i32>,
}

impl From<&EntryError> for SavedError {
    fn from(error: &EntryError) -> Self {
        Self {
            kind: error.kind.into(),
            os_code: error.os_code,
        }
    }
}

impl From<SavedError> for EntryError {
    fn from(error: SavedError) -> Self {
        Self {
            kind: error.kind.into(),
            os_code: error.os_code,
        }
    }
}

/// One symlink side-table row.
#[derive(Debug, Serialize, Deserialize)]
struct SavedSymlink {
    target: Result<Vec<u8>, SavedError>,
}

/// One file identity (spec METR-010).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SavedFileId {
    volume: u64,
    index: u64,
}

/// One filesystem seen during the scan (ADR-0005 §7).
#[derive(Debug, Serialize, Deserialize)]
struct SavedFsInfo {
    token: u64,
    mount_point: Vec<u8>,
    fs_type: Vec<u8>,
}

/// Optional platform features of the producing reader (spec PLAT-004).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors the independent platform flags of disk-core::ports::Capabilities"
)]
struct SavedCapabilities {
    birth_time: bool,
    allocated_size: bool,
    mount_identity: bool,
    dataless_detection: bool,
}

impl From<Capabilities> for SavedCapabilities {
    fn from(capabilities: Capabilities) -> Self {
        Self {
            birth_time: capabilities.birth_time,
            allocated_size: capabilities.allocated_size,
            mount_identity: capabilities.mount_identity,
            dataless_detection: capabilities.dataless_detection,
        }
    }
}

impl From<SavedCapabilities> for Capabilities {
    fn from(capabilities: SavedCapabilities) -> Self {
        Self {
            birth_time: capabilities.birth_time,
            allocated_size: capabilities.allocated_size,
            mount_identity: capabilities.mount_identity,
            dataless_detection: capabilities.dataless_detection,
        }
    }
}

/// One decade histogram (METR-032, ADR-0007).
#[derive(Debug, Serialize, Deserialize)]
struct SavedAgeHist {
    alloc: Vec<u64>,
    files: Vec<u32>,
    unknown_alloc: u64,
    unknown_files: u32,
    future_files: u32,
    /// The `u128` weight, little endian (postcard has no 128-bit integer).
    age_weighted: [u8; 16],
}

impl From<&AgeHist> for SavedAgeHist {
    fn from(hist: &AgeHist) -> Self {
        Self {
            alloc: hist.alloc.to_vec(),
            files: hist.files.to_vec(),
            unknown_alloc: hist.unknown_alloc,
            unknown_files: hist.unknown_files,
            future_files: hist.future_files,
            age_weighted: hist.age_weighted.to_le_bytes(),
        }
    }
}

impl SavedAgeHist {
    /// Rebuilds the histogram, rejecting a row with the wrong bucket count.
    fn into_age_hist(self) -> Result<AgeHist, PersistError> {
        let Ok(alloc) = <[u64; BUCKET_COUNT]>::try_from(self.alloc) else {
            return Err(corrupt("an age histogram has the wrong bucket count"));
        };
        let Ok(files) = <[u32; BUCKET_COUNT]>::try_from(self.files) else {
            return Err(corrupt("an age histogram has the wrong bucket count"));
        };
        Ok(AgeHist {
            alloc,
            files,
            unknown_alloc: self.unknown_alloc,
            unknown_files: self.unknown_files,
            future_files: self.future_files,
            age_weighted: u128::from_le_bytes(self.age_weighted),
        })
    }
}

/// Final totals of the producing scan (ADR-0005 §7).
#[derive(Debug, Serialize, Deserialize)]
struct SavedSummary {
    files: u64,
    dirs: u64,
    errors: u64,
    apparent_bytes: u64,
    allocated_bytes: u64,
    allocated_unknown: bool,
    incomplete: bool,
    elapsed: SavedDuration,
}

impl From<&Summary> for SavedSummary {
    fn from(summary: &Summary) -> Self {
        Self {
            files: summary.files,
            dirs: summary.dirs,
            errors: summary.errors,
            apparent_bytes: summary.apparent_bytes,
            allocated_bytes: summary.allocated_bytes,
            allocated_unknown: summary.allocated_unknown,
            incomplete: summary.incomplete,
            elapsed: SavedDuration::from(summary.elapsed),
        }
    }
}

impl SavedSummary {
    /// Checks the saved totals against the rebuilt snapshot.
    fn validate(&self, snapshot: &Snapshot) -> Result<(), PersistError> {
        let rebuilt = snapshot.summary();
        let same = self.files == rebuilt.files
            && self.dirs == rebuilt.dirs
            && self.errors == rebuilt.errors
            && self.apparent_bytes == rebuilt.apparent_bytes
            && self.allocated_bytes == rebuilt.allocated_bytes
            && self.allocated_unknown == rebuilt.allocated_unknown
            && self.incomplete == rebuilt.incomplete
            && self.elapsed.seconds == rebuilt.elapsed.as_secs()
            && self.elapsed.nanos == rebuilt.elapsed.subsec_nanos();
        if same {
            Ok(())
        } else {
            Err(corrupt("saved summary disagrees with the rebuilt snapshot"))
        }
    }
}

/// One non-fatal scan warning (spec SCAN-016).
#[derive(Debug, Serialize, Deserialize)]
enum SavedWarning {
    EntryVanished { path: Vec<u8>, kind: SavedErrorKind },
    MissingFileId { path: Vec<u8>, link_count: u64 },
    UnknownMount { path: Vec<u8> },
}

impl From<&ScanWarning> for SavedWarning {
    fn from(warning: &ScanWarning) -> Self {
        match warning {
            ScanWarning::EntryVanished { path, kind } => Self::EntryVanished {
                path: path.as_os_str().as_encoded_bytes().to_vec(),
                kind: (*kind).into(),
            },
            ScanWarning::MissingFileId { path, link_count } => Self::MissingFileId {
                path: path.as_os_str().as_encoded_bytes().to_vec(),
                link_count: *link_count,
            },
            ScanWarning::UnknownMount { path } => Self::UnknownMount {
                path: path.as_os_str().as_encoded_bytes().to_vec(),
            },
        }
    }
}

impl SavedWarning {
    fn into_scan_warning(self) -> ScanWarning {
        match self {
            Self::EntryVanished { path, kind } => ScanWarning::EntryVanished {
                path: PathBuf::from(os_string_from_encoded(&path)),
                kind: kind.into(),
            },
            Self::MissingFileId { path, link_count } => ScanWarning::MissingFileId {
                path: PathBuf::from(os_string_from_encoded(&path)),
                link_count,
            },
            Self::UnknownMount { path } => ScanWarning::UnknownMount {
                path: PathBuf::from(os_string_from_encoded(&path)),
            },
        }
    }
}

/// A `SystemTime` as whole seconds and nanoseconds on either side of the
/// Unix epoch.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SavedTime {
    before_epoch: bool,
    seconds: u64,
    nanos: u32,
}

impl SavedTime {
    fn from_system_time(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => Self {
                before_epoch: false,
                seconds: duration.as_secs(),
                nanos: duration.subsec_nanos(),
            },
            Err(error) => Self {
                before_epoch: true,
                seconds: error.duration().as_secs(),
                nanos: error.duration().subsec_nanos(),
            },
        }
    }

    fn to_system_time(self) -> Result<SystemTime, PersistError> {
        if self.nanos >= 1_000_000_000 {
            return Err(corrupt("a timestamp has more than 999999999 nanoseconds"));
        }
        let duration = Duration::new(self.seconds, self.nanos);
        let time = if self.before_epoch {
            UNIX_EPOCH.checked_sub(duration)
        } else {
            UNIX_EPOCH.checked_add(duration)
        };
        time.ok_or_else(|| corrupt("a timestamp does not fit the platform clock"))
    }
}

/// A `Duration` as whole seconds and nanoseconds.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SavedDuration {
    seconds: u64,
    nanos: u32,
}

impl From<Duration> for SavedDuration {
    fn from(duration: Duration) -> Self {
        Self {
            seconds: duration.as_secs(),
            nanos: duration.subsec_nanos(),
        }
    }
}

impl SavedDuration {
    fn into_duration(self) -> Result<Duration, PersistError> {
        if self.nanos >= 1_000_000_000 {
            return Err(corrupt("a duration has more than 999999999 nanoseconds"));
        }
        Ok(Duration::new(self.seconds, self.nanos))
    }
}

#[cfg(test)]
mod tests;
