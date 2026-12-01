//! Scan totals as shown by the CLI (human text and JSON).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use disk_core::snapshot::{NodeFlags, NodeKind, Snapshot};
use serde_json::{Value, json};

/// Error kinds in output order, with their stable JSON names.
const ERROR_KINDS: [&str; 7] = [
    "permission_denied",
    "not_found",
    "io",
    "broken_symlink",
    "changed_during_scan",
    "metadata_unavailable",
    "filesystem_unavailable",
];

/// Entries recorded but not entered or counted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Skipped {
    pub(crate) mount_boundary: u64,
    pub(crate) pseudo: u64,
    pub(crate) automount: u64,
    pub(crate) excluded: u64,
}

/// Everything the CLI prints about a finished scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) root: PathBuf,
    /// Non-directory names, hard-link secondaries included.
    pub(crate) files: u64,
    /// Unique inodes behind those names (METR-012).
    pub(crate) inodes: u64,
    /// Directories, the root included.
    pub(crate) dirs: u64,
    pub(crate) apparent_bytes: u64,
    pub(crate) allocated_bytes: u64,
    /// `allocated_bytes` is a lower bound: some allocated size was unknown.
    pub(crate) allocated_lower_bound: bool,
    pub(crate) complete: bool,
    /// Names that carry no bytes because another name of the same file does.
    pub(crate) hardlink_secondary_names: u64,
    pub(crate) hardlink_deduped_apparent: u64,
    pub(crate) hardlink_deduped_allocated: u64,
    /// Names of files that have more links than names found in the scan.
    pub(crate) external_link_names: u64,
    pub(crate) skipped: Skipped,
    pub(crate) errors_total: u64,
    pub(crate) errors_by_kind: [u64; ERROR_KINDS.len()],
    pub(crate) warnings: u64,
    pub(crate) elapsed: Duration,
}

impl Report {
    pub(crate) fn from_result(result: &Snapshot) -> Self {
        let summary = result.summary();
        let mut report = Self {
            root: result.root_path().to_path_buf(),
            files: summary.files,
            inodes: result
                .node(result.root())
                .map_or(0, |node| u64::from(node.inodes())),
            dirs: summary.dirs,
            apparent_bytes: summary.apparent_bytes,
            allocated_bytes: summary.allocated_bytes,
            allocated_lower_bound: summary.allocated_unknown,
            complete: !summary.incomplete,
            hardlink_secondary_names: 0,
            hardlink_deduped_apparent: 0,
            hardlink_deduped_allocated: 0,
            external_link_names: 0,
            skipped: Skipped::default(),
            errors_total: summary.errors,
            errors_by_kind: [0; ERROR_KINDS.len()],
            warnings: result.warnings().len() as u64,
            elapsed: summary.elapsed,
        };
        for (slot, count) in report.errors_by_kind.iter_mut().zip(result.error_counts()) {
            *slot += *count;
        }
        for (id, node) in result.nodes() {
            let flags = node.flags();
            if flags.contains(NodeFlags::MOUNT_BOUNDARY) {
                report.skipped.mount_boundary += 1;
            }
            if flags.contains(NodeFlags::PSEUDO_SKIPPED) {
                report.skipped.pseudo += 1;
            }
            if flags.contains(NodeFlags::AUTOMOUNT) {
                report.skipped.automount += 1;
            }
            if flags.contains(NodeFlags::EXCLUDED) {
                report.skipped.excluded += 1;
            }
            if flags.intersects(NodeFlags::NOT_COUNTED) || node.kind() == NodeKind::Dir {
                continue;
            }
            if flags.contains(NodeFlags::EXTERNAL_LINKS) {
                report.external_link_names += 1;
            }
            if flags.contains(NodeFlags::HARDLINK_SECONDARY) {
                report.hardlink_secondary_names += 1;
                // The secondary carries no bytes; the canonical name's own
                // size is the amount that was counted once (METR-011).
                if let Some(canonical) = result.hardlink_canonical(id) {
                    report.hardlink_deduped_apparent += result.own_apparent(canonical).unwrap_or(0);
                    report.hardlink_deduped_allocated += result.own_alloc(canonical).unwrap_or(0);
                }
            }
        }
        report
    }

    pub(crate) fn to_json(&self) -> Value {
        let by_kind: serde_json::Map<String, Value> = ERROR_KINDS
            .iter()
            .zip(self.errors_by_kind)
            .map(|(name, count)| ((*name).to_owned(), json!(count)))
            .collect();
        json!({
            "root": self.root.to_string_lossy(),
            "complete": self.complete,
            "files": self.files,
            "inodes": self.inodes,
            "dirs": self.dirs,
            "apparent_bytes": self.apparent_bytes,
            "allocated_bytes": self.allocated_bytes,
            "allocated_lower_bound": self.allocated_lower_bound,
            "hard_links": {
                "secondary_names": self.hardlink_secondary_names,
                "deduped_apparent_bytes": self.hardlink_deduped_apparent,
                "deduped_allocated_bytes": self.hardlink_deduped_allocated,
                "external_link_names": self.external_link_names,
            },
            "skipped": {
                "mount_boundary": self.skipped.mount_boundary,
                "pseudo": self.skipped.pseudo,
                "automount": self.skipped.automount,
                "excluded": self.skipped.excluded,
            },
            "errors": {
                "total": self.errors_total,
                "by_kind": by_kind,
            },
            "warnings": self.warnings,
            "elapsed_ms": u64::try_from(self.elapsed.as_millis()).unwrap_or(u64::MAX),
        })
    }

    pub(crate) fn render_human(&self) -> String {
        let bound = |lower: bool| if lower { " (lower bound)" } else { "" };
        let mut s = String::new();
        // Writing to a String cannot fail.
        let _ = writeln!(s, "Scanned {}", self.root.display());
        let _ = writeln!(s, "  files:          {}", self.files);
        let _ = writeln!(s, "  unique inodes:  {}", self.inodes);
        let _ = writeln!(s, "  directories:    {}", self.dirs);
        let _ = writeln!(
            s,
            "  apparent size:  {} ({} bytes){}",
            format_bytes(self.apparent_bytes),
            self.apparent_bytes,
            bound(!self.complete)
        );
        let _ = writeln!(
            s,
            "  allocated size: {} ({} bytes){}",
            format_bytes(self.allocated_bytes),
            self.allocated_bytes,
            bound(self.allocated_lower_bound || !self.complete)
        );
        let _ = writeln!(
            s,
            "  hard links:     {} secondary names, {} apparent / {} allocated bytes counted once, {} names with links outside the scan",
            self.hardlink_secondary_names,
            self.hardlink_deduped_apparent,
            self.hardlink_deduped_allocated,
            self.external_link_names
        );
        let skipped = &self.skipped;
        let _ = writeln!(
            s,
            "  skipped:        {} mount boundaries, {} pseudo filesystems, {} automounts, {} excluded",
            skipped.mount_boundary, skipped.pseudo, skipped.automount, skipped.excluded
        );
        let kinds: Vec<String> = ERROR_KINDS
            .iter()
            .zip(self.errors_by_kind)
            .filter(|(_, n)| *n > 0)
            .map(|(name, n)| format!("{name} {n}"))
            .collect();
        if kinds.is_empty() {
            let _ = writeln!(s, "  errors:         {}", self.errors_total);
        } else {
            let _ = writeln!(
                s,
                "  errors:         {} ({})",
                self.errors_total,
                kinds.join(", ")
            );
        }
        let _ = writeln!(s, "  warnings:       {}", self.warnings);
        let _ = writeln!(
            s,
            "  completeness:   {}",
            if self.complete {
                "complete"
            } else {
                "incomplete (totals are lower bounds)"
            }
        );
        let _ = writeln!(s, "  elapsed:        {:.3} s", self.elapsed.as_secs_f64());
        s
    }
}

/// Binary (IEC) size with one decimal, for example `1.5 MiB`.
pub(crate) fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut unit = 0_usize;
    let mut scale = 1_u64;
    while unit + 1 < UNITS.len() && n / scale >= 1024 {
        scale <<= 10;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("B");
    if unit == 0 {
        return format!("{n} {name}");
    }
    let whole = n / scale;
    let tenth = (n % scale) * 10 / scale;
    format!("{whole}.{tenth} {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_uses_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(u64::MAX), "15.9 EiB");
    }

    fn sample() -> Report {
        Report {
            root: PathBuf::from("/data"),
            files: 3,
            inodes: 2,
            dirs: 2,
            apparent_bytes: 2048,
            allocated_bytes: 4096,
            allocated_lower_bound: false,
            complete: false,
            hardlink_secondary_names: 1,
            hardlink_deduped_apparent: 10,
            hardlink_deduped_allocated: 4096,
            external_link_names: 0,
            skipped: Skipped::default(),
            errors_total: 2,
            errors_by_kind: [1, 0, 1, 0, 0, 0, 0],
            warnings: 0,
            elapsed: Duration::from_millis(1500),
        }
    }

    #[test]
    fn json_has_every_error_kind_and_stable_keys() {
        let v = sample().to_json();
        assert_eq!(v["apparent_bytes"], 2048);
        assert_eq!(v["files"], 3);
        assert_eq!(v["inodes"], 2);
        assert_eq!(v["complete"], false);
        assert_eq!(v["errors"]["total"], 2);
        assert_eq!(v["errors"]["by_kind"]["permission_denied"], 1);
        assert_eq!(v["errors"]["by_kind"]["io"], 1);
        assert_eq!(v["errors"]["by_kind"]["not_found"], 0);
        assert_eq!(v["hard_links"]["secondary_names"], 1);
        assert_eq!(v["elapsed_ms"], 1500);
    }

    #[test]
    fn human_output_marks_incomplete_totals() {
        let text = sample().render_human();
        assert!(
            text.contains("2.0 KiB (2048 bytes) (lower bound)"),
            "{text}"
        );
        assert!(text.contains("permission_denied 1, io 1"), "{text}");
        assert!(text.contains("unique inodes:  2"), "{text}");
        assert!(text.contains("incomplete"), "{text}");
    }
}
