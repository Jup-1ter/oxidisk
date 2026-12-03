//! JSON and CSV export of a snapshot (SAVE-002, ADR-0012 §4).
//!
//! Both formats contain one record per node in snapshot preorder. Paths are
//! absolute and include the scan root. A path that is not valid UTF-8 is
//! written as its lossy string plus a lowercase hex dump of the full path
//! bytes: `path_bytes_hex` in JSON only for that node, and an extra CSV column
//! only when at least one exported path needs it.

use std::fs::File;
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use disk_core::snapshot::{NodeFlags, NodeRec, Snapshot};
use serde::Serialize;
use serde::Serializer as _;
use serde::ser::SerializeSeq;

/// Why a snapshot could not be exported.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// The output file could not be created or written.
    #[error("snapshot export I/O failed: {0}")]
    Io(#[from] io::Error),
    /// The JSON document could not be written.
    #[error("could not write JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A CSV record could not be written.
    #[error("could not write CSV: {0}")]
    Csv(#[from] csv::Error),
    /// A node of an otherwise valid snapshot has no resolvable path.
    #[error("snapshot node {0} has no path")]
    MissingPath(u32),
    /// A modification time cannot be represented as Unix seconds.
    #[error("a modification time does not fit Unix seconds")]
    TimestampOutOfRange,
}

/// Writes `snapshot` to `path` as one JSON array of node objects (SAVE-002).
///
/// # Errors
/// [`ExportError::Io`] if the file cannot be created or written,
/// [`ExportError::Json`] if the document cannot be serialized, and
/// [`ExportError::MissingPath`] or [`ExportError::TimestampOutOfRange`] for a
/// snapshot value that cannot be represented in the export.
pub fn json(path: &Path, snapshot: &Snapshot) -> Result<(), ExportError> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    {
        let mut serializer = serde_json::Serializer::new(&mut writer);
        let mut sequence = serializer.serialize_seq(None)?;
        for (id, node) in snapshot.nodes() {
            let record = JsonNode::new(id.raw(), snapshot.path(id), node)?;
            sequence.serialize_element(&record)?;
        }
        sequence.end()?;
    }
    writer.flush()?;
    Ok(())
}

/// Writes `snapshot` to `path` as CSV with one header row and one row per node
/// (SAVE-002).
///
/// # Errors
/// [`ExportError::Io`] if the file cannot be created or written,
/// [`ExportError::Csv`] if a record cannot be written, and
/// [`ExportError::MissingPath`] or [`ExportError::TimestampOutOfRange`] for a
/// snapshot value that cannot be represented in the export.
pub fn csv(path: &Path, snapshot: &Snapshot) -> Result<(), ExportError> {
    let extra_column =
        snapshot
            .nodes()
            .try_fold(false, |needs_hex, (id, _)| -> Result<bool, ExportError> {
                let path = snapshot
                    .path(id)
                    .ok_or_else(|| ExportError::MissingPath(id.raw()))?;
                Ok(needs_hex || path.to_str().is_none())
            })?;

    let file = File::create(path)?;
    let mut writer = csv::Writer::from_writer(BufWriter::new(file));
    let mut header = vec![
        "path",
        "kind",
        "alloc_total",
        "apparent_total",
        "files",
        "dirs",
        "mtime",
        "flags",
    ];
    if extra_column {
        header.push("path_bytes_hex");
    }
    writer.write_record(&header)?;

    for (id, node) in snapshot.nodes() {
        let path = snapshot
            .path(id)
            .ok_or_else(|| ExportError::MissingPath(id.raw()))?;
        let (path_text, path_hex) = display_path(&path);
        let mtime = node.mtime().map(unix_seconds).transpose()?;
        let flags = flag_names(node.flags()).join(";");
        let mut row = vec![
            path_text,
            kind_name(node).to_owned(),
            node.alloc_total().to_string(),
            node.apparent_total().to_string(),
            node.files().to_string(),
            node.dirs().to_string(),
            mtime.map_or_else(String::new, |seconds| seconds.to_string()),
            flags,
        ];
        if let Some(hex) = path_hex {
            row.push(hex);
        } else if extra_column {
            row.push(String::new());
        }
        writer.write_record(&row)?;
    }

    let mut buffered = writer
        .into_inner()
        .map_err(csv::IntoInnerError::into_error)?;
    buffered.flush()?;
    Ok(())
}

/// One JSON node object; field order is the documented export order.
#[derive(Serialize)]
struct JsonNode {
    path: String,
    kind: &'static str,
    alloc_total: u64,
    apparent_total: u64,
    files: u32,
    dirs: u32,
    mtime: Option<i64>,
    flags: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path_bytes_hex: Option<String>,
}

impl JsonNode {
    fn new(index: u32, path: Option<PathBuf>, node: &NodeRec) -> Result<Self, ExportError> {
        let path = path.ok_or(ExportError::MissingPath(index))?;
        let (path_text, path_hex) = display_path(&path);
        Ok(Self {
            path: path_text,
            kind: kind_name(node),
            alloc_total: node.alloc_total(),
            apparent_total: node.apparent_total(),
            files: node.files(),
            dirs: node.dirs(),
            mtime: node.mtime().map(unix_seconds).transpose()?,
            flags: flag_names(node.flags()),
            path_bytes_hex: path_hex,
        })
    }
}

/// The lossy display form of `path` and, only when it is not valid UTF-8, the
/// lowercase hex dump of its full encoded bytes.
fn display_path(path: &Path) -> (String, Option<String>) {
    let text = path.to_string_lossy().into_owned();
    let hex = path.to_str().is_none().then(|| hex(path.as_os_str()));
    (text, hex)
}

/// Lowercase hex of the encoded bytes of `name`.
fn hex(name: &std::ffi::OsStr) -> String {
    use std::fmt::Write as _;

    let mut text = String::new();
    for byte in name.as_encoded_bytes() {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Name of a node kind as used by both export formats.
const fn kind_name(node: &NodeRec) -> &'static str {
    match node.kind() {
        disk_core::snapshot::NodeKind::File => "file",
        disk_core::snapshot::NodeKind::Dir => "dir",
        disk_core::snapshot::NodeKind::Symlink => "symlink",
        disk_core::snapshot::NodeKind::Special => "special",
    }
}

/// Flag names in bit order (ADR-0005 §2).
const FLAG_NAMES: [(NodeFlags, &str); 10] = [
    (NodeFlags::INCOMPLETE, "incomplete"),
    (NodeFlags::HARDLINK_SECONDARY, "hardlink_secondary"),
    (NodeFlags::EXTERNAL_LINKS, "external_links"),
    (NodeFlags::MOUNT_BOUNDARY, "mount_boundary"),
    (NodeFlags::PSEUDO_SKIPPED, "pseudo_skipped"),
    (NodeFlags::AUTOMOUNT, "automount"),
    (NodeFlags::EXCLUDED, "excluded"),
    (NodeFlags::DATALESS, "dataless"),
    (NodeFlags::ALLOC_UNKNOWN, "alloc_unknown"),
    (NodeFlags::BROKEN_SYMLINK, "broken_symlink"),
];

/// Set flag names of `flags`, in bit order.
fn flag_names(flags: NodeFlags) -> Vec<&'static str> {
    FLAG_NAMES
        .iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .map(|(_, name)| *name)
        .collect()
}

/// Whole Unix seconds of `time`; negative before the epoch.
fn unix_seconds(time: SystemTime) -> Result<i64, ExportError> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).map_err(|_| ExportError::TimestampOutOfRange),
        Err(before) => {
            let seconds = i64::try_from(before.duration().as_secs())
                .map_err(|_| ExportError::TimestampOutOfRange)?;
            Ok(seconds.saturating_neg())
        }
    }
}

#[cfg(test)]
mod tests;
