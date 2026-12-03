//! Executes a cleanup plan through the `disk-core` ports (CLEAN-002, CLEAN-030,
//! CLEAN-040…042, REL-002, UX-002).
//!
//! [`execute`] re-runs the planning guards for every item, re-verifies the live
//! identity through [`MetadataReader`], then moves the item to the trash or
//! removes it permanently through [`TrashBackend`] or [`Remover`]. Every item
//! gets exactly one [`Outcome`]; a failure never aborts the rest of the plan
//! and no method silently changes: a trash failure or an infeasible trash is
//! reported as such and never becomes permanent deletion (CLEAN-030).
//!
//! `allowed_root` is the caller's canonicalized scan root and is passed to
//! [`Remover::remove`] unchanged. The target path is never canonicalized:
//! canonicalizing would follow symbolic links (CLEAN-040).
//!
//! Cancellation is polled between items only. When it is requested, the item
//! in progress finishes and every remaining item is reported as
//! [`SkipReason::Cancelled`] without touching the filesystem; [`Report::cancelled`]
//! is set. This keeps the outcome of every planned item explicit (REL-002).
//!
//! `disk-cleanup` depends on `disk-core` only, so cancellation is a
//! `Fn() -> bool` predicate rather than the scanner's `CancelToken` type:
//! callers pass `&|| token.is_cancelled()`.

use std::io;
use std::path::{Component, Path};

use disk_core::managed::ManagedRegions;
use disk_core::ports::{
    EntryKind, ExpectedIdentity, MetadataReader, RemoveError, RemoveErrorKind, Remover,
    TrashBackend, TrashSupport,
};
use disk_core::snapshot::{NodeId, NodeKind, Snapshot};

use crate::plan::{self, Method, Plan, PlanContext, Refusal};

/// The ports and policy the executor uses for one run.
///
/// `method` is the method the user confirmed in Review and is used for every
/// item. The trash backend is optional: `None` means the platform has no trash
/// backend and the Trash method is refused per item (CLEAN-030).
pub struct ExecuteContext<'a> {
    /// Confirmed deletion method.
    pub method: Method,
    /// Effective managed regions in matching order (ADR-0011).
    pub managed_regions: &'a ManagedRegions,
    /// Metadata reader used for the per-item identity check (CLEAN-041).
    pub metadata: &'a dyn MetadataReader,
    /// Guarded permanent removal (ADR-0010).
    pub remover: &'a dyn Remover,
    /// Trash backend; `None` when the platform has none (CLEAN-030).
    pub trash: Option<&'a dyn TrashBackend>,
}

/// Why an item was not attempted (REL-002).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkipReason {
    /// A planning guard refused the item, either when the plan was built or
    /// again at execution (CLEAN-040, CLEAN-043).
    #[error("{0}")]
    Refused(Refusal),
    /// The item is not strictly below the supplied `allowed_root` (CLEAN-040).
    #[error("the item is outside the allowed root")]
    OutsideAllowedRoot,
    /// The live kind or `(volume, inode)` differs from the snapshot; the user
    /// must re-scan (CLEAN-041).
    #[error("the entry changed since the scan; re-scan before removing")]
    IdentityChanged,
    /// The snapshot has no `FileId` for the item, so its identity cannot be
    /// re-verified (CLEAN-041).
    #[error("the snapshot has no file identity for this item; re-scan before removing")]
    IdentityUnavailable,
    /// The platform has no trash backend (CLEAN-030).
    #[error("no trash backend is available on this platform")]
    TrashUnavailable,
    /// The trash backend reported the item infeasible (CLEAN-030).
    #[error("the item cannot be moved to the trash: {0}")]
    TrashInfeasible(String),
    /// The remover refused the item before unlinking anything (CLEAN-040,
    /// CLEAN-042).
    #[error("refused: {0}")]
    RemoveRefused(&'static str),
    /// The removal would cross a filesystem boundary (CLEAN-040).
    #[error("the removal would cross a filesystem boundary")]
    CrossesFilesystem,
    /// Cancellation was requested before the item started (REL-002, UX-002).
    #[error("not started: the operation was cancelled")]
    Cancelled,
}

/// Why an item failed after it was attempted (REL-002).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FailReason {
    /// The metadata read that re-verifies identity failed (CLEAN-041).
    #[error("cannot inspect the entry: {0}")]
    Metadata(io::ErrorKind),
    /// The trash backend failed; the item is left in place (CLEAN-030).
    #[error("moving the item to the trash failed: {0}")]
    Trash(io::ErrorKind),
    /// A permanent removal failed. `removed_entries` reports the entries that
    /// were already removed and cannot be restored (REL-002).
    #[error("{0}")]
    Remove(RemoveError),
}

/// The outcome of one planned item (REL-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The item was trashed or removed.
    Done,
    /// The item was left untouched for the given reason.
    Skipped(SkipReason),
    /// The item was attempted and failed; partial progress is in the reason.
    Failed(FailReason),
}

/// One item of a [`Report`], in the order of [`Plan::items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportItem {
    /// Snapshot node, if the mark resolved when the plan was built.
    pub node: Option<NodeId>,
    /// Path the item was planned for.
    pub path: std::path::PathBuf,
    /// Confirmed method used for the item.
    pub method: Method,
    /// What happened to the item.
    pub outcome: Outcome,
}

/// Result of executing a plan: one outcome per planned item (REL-002).
///
/// The items are in plan order and include the items that were refused when
/// the plan was built. On cancellation the items not started are present with
/// [`SkipReason::Cancelled`] and [`Report::cancelled`] is `true`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// One outcome per planned item.
    pub items: Vec<ReportItem>,
    /// Whether cancellation stopped the run before every item was examined.
    pub cancelled: bool,
}

/// Progress of one executed item, passed to the callback.
///
/// The callback runs on the calling thread after each examined item. Items
/// skipped because of an earlier cancellation are only in the final
/// [`Report`], not in the progress stream.
#[derive(Debug)]
pub struct Progress<'a> {
    /// Item just examined.
    pub item: &'a ReportItem,
    /// Number of examined items, including this one.
    pub completed: usize,
    /// Number of planned items.
    pub total: usize,
}

/// Executes `plan` against `snapshot` through the ports in `context`.
///
/// Every item is re-checked against `allowed_root`, the planning guards are
/// run again, the live entry is compared with the snapshot's kind and
/// `(volume, inode)` through [`MetadataReader`], and then the confirmed method
/// runs. A guard refusal or an identity mismatch is a [`SkipReason`]; an
/// operating-system failure is a [`FailReason`] carrying the progress made so
/// far (REL-002). The result has one item per planned item.
///
/// `cancel` is polled before each item; see the module documentation for how
/// cancellation appears in the report.
pub fn execute(
    snapshot: &Snapshot,
    plan: &Plan,
    context: &ExecuteContext<'_>,
    allowed_root: &Path,
    cancel: &dyn Fn() -> bool,
    on_progress: &dyn Fn(Progress<'_>),
) -> Report {
    let total = plan.len();
    let mut items = Vec::with_capacity(total);
    let mut cancelled = false;

    for (index, planned) in plan.items.iter().enumerate() {
        if cancel() {
            cancelled = true;
            for remaining in &plan.items[index..] {
                items.push(ReportItem {
                    node: remaining.node,
                    path: remaining.path.clone(),
                    method: context.method,
                    outcome: Outcome::Skipped(SkipReason::Cancelled),
                });
            }
            break;
        }

        let item = ReportItem {
            node: planned.node,
            path: planned.path.clone(),
            method: context.method,
            outcome: execute_item(snapshot, planned, context, allowed_root),
        };
        on_progress(Progress {
            item: &item,
            completed: index + 1,
            total,
        });
        items.push(item);
    }

    Report { items, cancelled }
}

/// Applies the guards, the identity check and the confirmed method to one item.
fn execute_item(
    snapshot: &Snapshot,
    planned: &crate::PlanItem,
    context: &ExecuteContext<'_>,
    allowed_root: &Path,
) -> Outcome {
    if let Some(reason) = skip_reason(snapshot, planned, context, allowed_root) {
        return Outcome::Skipped(reason);
    }

    // `skip_reason` accepted the item, so it has a node.
    let Some(node) = planned.node else {
        return Outcome::Skipped(SkipReason::Refused(Refusal::OutsideTree));
    };
    let Some(expected) = expected_identity(snapshot, node) else {
        return Outcome::Skipped(SkipReason::IdentityUnavailable);
    };

    match context.metadata.details(&planned.path) {
        Ok(details) => {
            if details.kind != expected.kind || details.file_id != Some(expected.file_id) {
                return Outcome::Skipped(SkipReason::IdentityChanged);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Outcome::Skipped(SkipReason::IdentityChanged);
        }
        Err(error) => return Outcome::Failed(FailReason::Metadata(error.kind())),
    }

    match context.method {
        Method::Trash => {
            let Some(trash) = context.trash else {
                return Outcome::Skipped(SkipReason::TrashUnavailable);
            };
            match trash.probe(&planned.path) {
                TrashSupport::Infeasible { reason } => {
                    Outcome::Skipped(SkipReason::TrashInfeasible(reason))
                }
                TrashSupport::Feasible { .. } => match trash.trash(&planned.path) {
                    Ok(()) => Outcome::Done,
                    Err(error) => Outcome::Failed(FailReason::Trash(error.kind())),
                },
            }
        }
        Method::Permanent => {
            match context
                .remover
                .remove(allowed_root, &planned.path, &expected)
            {
                Ok(()) => Outcome::Done,
                Err(error) => removal_outcome(error),
            }
        }
    }
}

/// The first guard that refuses the item, or the reason recorded by the plan.
///
/// The guards run again here, so a plan item is not trusted on its own: a
/// managed region that appeared after planning is caught, and a refusal
/// recorded by the plan stays a refusal (fail closed).
fn skip_reason(
    snapshot: &Snapshot,
    planned: &crate::PlanItem,
    context: &ExecuteContext<'_>,
    allowed_root: &Path,
) -> Option<SkipReason> {
    if let Some(node) = planned.node {
        let plan_context = PlanContext {
            managed_regions: context.managed_regions,
            method: context.method,
            trash: context.trash,
            package: None,
        };
        if let Some(refusal) = plan::refuse(snapshot, node, &planned.path, &plan_context) {
            return Some(SkipReason::Refused(refusal));
        }
    } else {
        return Some(SkipReason::Refused(
            planned.refusal.clone().unwrap_or(Refusal::OutsideTree),
        ));
    }

    if let Some(refusal) = planned.refusal.clone() {
        return Some(SkipReason::Refused(refusal));
    }
    if !below_allowed_root(allowed_root, &planned.path) {
        return Some(SkipReason::OutsideAllowedRoot);
    }
    None
}

/// Whether `path` is strictly below the absolute `allowed_root`.
///
/// Purely lexical: no path is canonicalized and no symbolic link is followed.
fn below_allowed_root(allowed_root: &Path, path: &Path) -> bool {
    if !allowed_root.is_absolute() || !path.is_absolute() {
        return false;
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    matches!(
        path.strip_prefix(allowed_root),
        Ok(below) if below.components().next().is_some()
    )
}

/// The identity recorded in the snapshot, if the snapshot has all of it.
fn expected_identity(snapshot: &Snapshot, node: NodeId) -> Option<ExpectedIdentity> {
    let record = snapshot.node(node)?;
    Some(ExpectedIdentity {
        kind: entry_kind(record.kind()),
        file_id: snapshot.file_id(node)?,
    })
}

/// Maps the snapshot kind to the port's entry kind.
const fn entry_kind(kind: NodeKind) -> EntryKind {
    match kind {
        NodeKind::File => EntryKind::File,
        NodeKind::Dir => EntryKind::Dir,
        NodeKind::Symlink => EntryKind::Symlink,
        NodeKind::Special => EntryKind::Special,
    }
}

/// Maps a `Remover` failure to an outcome.
///
/// A refusal or identity change before anything was removed is a skip
/// (CLEAN-041). Once entries were removed the item is a failure, because the
/// report must carry the partial progress honestly (REL-002).
fn removal_outcome(error: RemoveError) -> Outcome {
    if error.removed_entries == 0 {
        match &error.kind {
            RemoveErrorKind::IdentityChanged => {
                return Outcome::Skipped(SkipReason::IdentityChanged);
            }
            RemoveErrorKind::Refused(reason) => {
                return Outcome::Skipped(SkipReason::RemoveRefused(reason));
            }
            RemoveErrorKind::CrossesFilesystem => {
                return Outcome::Skipped(SkipReason::CrossesFilesystem);
            }
            RemoveErrorKind::Io(_) => {}
        }
    }
    Outcome::Failed(FailReason::Remove(error))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::UNIX_EPOCH;

    use disk_core::managed::{ManagedRegion, ManagedRegions};
    use disk_core::ports::{Capabilities, Details, FileId};
    use disk_core::snapshot::{NodePath, NodeSpec, SideTable, SnapshotBuilder};

    use super::*;
    use crate::{Marks, plan};

    fn temp_root() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        (tmp, root)
    }

    /// A snapshot with every kind of item the executor needs.
    ///
    /// Children: `done/`, `changed/`, `readonly/`, `managed/` (directories
    /// with a stored `FileId`), `plain` (a file without one) and `linked`
    /// (a file with one).
    fn fixture(root: &Path) -> Snapshot {
        let mut builder =
            SnapshotBuilder::new(root.to_path_buf(), UNIX_EPOCH, Capabilities::default());
        let mut push = |name: &str, parent: Option<NodeId>, spec: NodeSpec| {
            let mut spec = spec;
            spec.parent = parent;
            builder.push_node(OsStr::new(name), spec).unwrap()
        };
        let root_id = push(
            "scan",
            None,
            NodeSpec {
                subtree_len: 7,
                files: 2,
                dirs: 5,
                inodes: 2,
                ..NodeSpec::dir()
            },
        );
        let done = push("done", Some(root_id), NodeSpec::dir());
        let changed = push("changed", Some(root_id), NodeSpec::dir());
        let readonly = push("readonly", Some(root_id), NodeSpec::dir());
        let managed = push("managed", Some(root_id), NodeSpec::dir());
        let _plain = push("plain", Some(root_id), NodeSpec::file());
        let linked = push("linked", Some(root_id), NodeSpec::file());
        builder.set_file_ids(SideTable::from_rows(vec![
            (root_id, FileId::new(7, 1)),
            (done, FileId::new(7, 2)),
            (changed, FileId::new(7, 3)),
            (readonly, FileId::new(7, 4)),
            (managed, FileId::new(7, 5)),
            (linked, FileId::new(7, 6)),
        ]));
        builder.build().unwrap()
    }

    fn path(components: &[&str]) -> NodePath {
        NodePath::from_components(components.iter().map(OsString::from))
    }

    fn marks(components: &[&[&str]]) -> Marks {
        components
            .iter()
            .map(|components| path(components))
            .collect()
    }

    fn plan_context(managed: &ManagedRegions, method: Method) -> PlanContext<'_> {
        PlanContext {
            managed_regions: managed,
            method,
            trash: None,
            package: None,
        }
    }

    fn execute_context<'a>(
        method: Method,
        managed: &'a ManagedRegions,
        metadata: &'a TestMetadata,
        remover: &'a TestRemover,
        trash: Option<&'a TestTrash>,
    ) -> ExecuteContext<'a> {
        ExecuteContext {
            method,
            managed_regions: managed,
            metadata,
            remover,
            trash: trash.map(|trash| trash as &dyn TrashBackend),
        }
    }

    fn outcome<'a>(report: &'a Report, path: &Path) -> &'a Outcome {
        &report
            .items
            .iter()
            .find(|item| item.path == path)
            .expect("the report has a row for every planned item")
            .outcome
    }

    /// An in-memory `MetadataReader` keyed by path.
    #[derive(Default)]
    struct TestMetadata {
        entries: Mutex<HashMap<PathBuf, (EntryKind, Option<FileId>)>>,
    }

    impl TestMetadata {
        fn insert(&self, path: &Path, kind: EntryKind, file_id: FileId) {
            self.entries
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), (kind, Some(file_id)));
        }

        fn insert_kind(&self, path: &Path, kind: EntryKind, file_id: FileId) {
            self.entries
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), (kind, Some(file_id)));
        }
    }

    impl MetadataReader for TestMetadata {
        fn details(&self, path: &Path) -> io::Result<Details> {
            let entry = self.entries.lock().unwrap().get(path).copied();
            let Some((kind, file_id)) = entry else {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            };
            Ok(Details {
                kind,
                apparent: 0,
                allocated: Some(0),
                mtime: None,
                birth: None,
                ctime: None,
                mode: None,
                uid: None,
                gid: None,
                link_count: None,
                file_id,
                symlink_target: None,
            })
        }
    }

    /// A `Remover` that removes real entries below a temp root and can inject
    /// the errors a failing OS call would return.
    #[derive(Default)]
    struct TestRemover {
        calls: Mutex<Vec<PathBuf>>,
        errors: Mutex<HashMap<PathBuf, (RemoveErrorKind, u64)>>,
    }

    impl TestRemover {
        fn fail(&self, path: &Path, kind: RemoveErrorKind, removed_entries: u64) {
            self.errors
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), (kind, removed_entries));
        }

        fn calls(&self) -> Vec<PathBuf> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Remover for TestRemover {
        fn remove(
            &self,
            allowed_root: &Path,
            path: &Path,
            _expected: &ExpectedIdentity,
        ) -> Result<(), RemoveError> {
            self.calls.lock().unwrap().push(path.to_path_buf());
            assert!(
                path.starts_with(allowed_root) && path != allowed_root,
                "the test remover only removes below the allowed root"
            );
            let injected = self.errors.lock().unwrap().remove(path);
            if let Some((kind, removed_entries)) = injected {
                return Err(RemoveError {
                    kind,
                    path_relative: relative(allowed_root, path),
                    removed_entries,
                });
            }
            let metadata = fs::symlink_metadata(path).map_err(|error| RemoveError {
                kind: RemoveErrorKind::Io(error.kind()),
                path_relative: relative(allowed_root, path),
                removed_entries: 0,
            })?;
            let result = if metadata.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
            result.map_err(|error| RemoveError {
                kind: RemoveErrorKind::Io(error.kind()),
                path_relative: relative(allowed_root, path),
                removed_entries: 0,
            })
        }
    }

    fn relative(allowed_root: &Path, path: &Path) -> NodePath {
        path.strip_prefix(allowed_root).map_or_else(
            |_| NodePath::new(),
            |below| {
                NodePath::from_components(below.components().map(|c| c.as_os_str().to_os_string()))
            },
        )
    }

    /// An in-memory trash backend with a fixed probe answer and result.
    struct TestTrash {
        support: TrashSupport,
        result: Result<(), io::ErrorKind>,
        calls: AtomicUsize,
    }

    impl TestTrash {
        fn new(support: TrashSupport, result: Result<(), io::ErrorKind>) -> Self {
            Self {
                support,
                result,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl TrashBackend for TestTrash {
        fn probe(&self, _path: &Path) -> TrashSupport {
            self.support.clone()
        }

        fn trash(&self, _path: &Path) -> io::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.map_err(io::Error::from)
        }
    }

    fn create_tree(root: &Path, names: &[&str]) {
        for name in names {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(root.join("done").join("child"), b"x").unwrap();
        fs::write(root.join("readonly").join("child"), b"x").unwrap();
        fs::write(root.join("plain"), b"x").unwrap();
        fs::write(root.join("linked"), b"x").unwrap();
    }

    /// Fails loudly when permission tests could pass vacuously (testing.md §3).
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "restoring write access on a temporary test directory"
    )]
    fn require_effective_permissions() {
        let probe = tempfile::tempdir().unwrap();
        let locked = probe.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("file"), b"x").unwrap();
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&locked, permissions).unwrap();
        let denied = fs::remove_dir_all(&locked).is_err();
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&locked, permissions).unwrap();
        assert!(
            denied,
            "running as root or with CAP_DAC_OVERRIDE: permission tests would pass vacuously"
        );
    }

    /// Restores write permission on drop so the temp tree can be removed.
    struct RestoreWritable {
        path: PathBuf,
    }

    impl Drop for RestoreWritable {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "restoring write access on a temporary test directory"
        )]
        fn drop(&mut self) {
            if let Ok(metadata) = fs::metadata(&self.path) {
                let mut permissions = metadata.permissions();
                permissions.set_readonly(false);
                let _ = fs::set_permissions(&self.path, permissions);
            }
        }
    }

    // covers: CLEAN-002, CLEAN-040, CLEAN-041, REL-002, UX-002
    #[test]
    fn a_mixed_plan_reports_one_outcome_per_item() {
        require_effective_permissions();
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"], &["changed"], &["readonly"], &["missing"]]),
            &plan_context(&managed, Method::Permanent),
        );

        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        metadata.insert_kind(&root.join("changed"), EntryKind::Dir, FileId::new(7, 99));
        metadata.insert(&root.join("readonly"), EntryKind::Dir, FileId::new(7, 4));
        let mut permissions = fs::metadata(root.join("readonly")).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(root.join("readonly"), permissions).unwrap();
        let _restore = RestoreWritable {
            path: root.join("readonly"),
        };
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let seen = Mutex::new(Vec::new());
        let report = execute(
            &snapshot,
            &planned,
            &context,
            &root,
            &|| false,
            &|progress| {
                seen.lock().unwrap().push(progress.item.path.clone());
            },
        );

        assert_eq!(report.items.len(), 4, "one row per planned item");
        assert!(!report.cancelled);
        assert_eq!(outcome(&report, &root.join("done")), &Outcome::Done);
        assert!(!root.join("done").exists(), "the done item was removed");
        assert_eq!(
            outcome(&report, &root.join("changed")),
            &Outcome::Skipped(SkipReason::IdentityChanged)
        );
        assert!(root.join("changed").exists(), "the changed item is intact");
        assert!(
            matches!(
                outcome(&report, &root.join("readonly")),
                Outcome::Failed(FailReason::Remove(RemoveError {
                    kind: RemoveErrorKind::Io(io::ErrorKind::PermissionDenied),
                    removed_entries: 0,
                    ..
                }))
            ),
            "a read-only parent is reported as a failure"
        );
        assert!(root.join("readonly").exists());
        assert_eq!(
            outcome(&report, &root.join("missing")),
            &Outcome::Skipped(SkipReason::Refused(Refusal::OutsideTree))
        );
        assert_eq!(seen.lock().unwrap().len(), 4, "progress for every item");
        assert!(root.join("plain").exists(), "an unmarked file is untouched");
    }

    // covers: CLEAN-040, CLEAN-043
    #[test]
    fn execute_reruns_the_managed_region_guard() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let empty = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["managed"]]),
            &plan_context(&empty, Method::Permanent),
        );
        assert_eq!(planned.items[0].refusal, None, "allowed at plan time");

        let metadata = TestMetadata::default();
        metadata.insert(&root.join("managed"), EntryKind::Dir, FileId::new(7, 5));
        let remover = TestRemover::default();
        let mut with_region = ManagedRegions::new();
        with_region.push(ManagedRegion::new(
            root.join("managed"),
            "Nix",
            "use nix-collect-garbage",
            Vec::new(),
        ));
        let context = execute_context(Method::Permanent, &with_region, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});
        assert_eq!(
            outcome(&report, &root.join("managed")),
            &Outcome::Skipped(SkipReason::Refused(Refusal::ManagedRegion {
                owner: "Nix".to_owned(),
                hint: "use nix-collect-garbage".to_owned(),
            })),
            "the execution context must not trust the plan's refusal field"
        );
        assert!(root.join("managed").exists());
        assert!(remover.calls().is_empty(), "nothing was removed");

        // Negative: without the region the same item is removed.
        let context = execute_context(Method::Permanent, &empty, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});
        assert_eq!(outcome(&report, &root.join("managed")), &Outcome::Done);
        assert!(!root.join("managed").exists());
    }

    // covers: REL-002, UX-002
    #[test]
    fn cancel_between_items_leaves_the_remaining_items_untouched() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"], &["changed"], &["readonly"]]),
            &plan_context(&managed, Method::Permanent),
        );

        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        metadata.insert(&root.join("changed"), EntryKind::Dir, FileId::new(7, 3));
        metadata.insert(&root.join("readonly"), EntryKind::Dir, FileId::new(7, 4));
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let cancelled = AtomicBool::new(false);
        let seen = Mutex::new(Vec::new());
        let report = execute(
            &snapshot,
            &planned,
            &context,
            &root,
            &|| cancelled.load(Ordering::SeqCst),
            &|progress| {
                seen.lock().unwrap().push(progress.item.path.clone());
                cancelled.store(true, Ordering::SeqCst);
            },
        );

        assert!(report.cancelled, "the run stopped after the first item");
        assert_eq!(report.items.len(), 3, "every planned item is reported");
        assert_eq!(outcome(&report, &root.join("done")), &Outcome::Done);
        assert!(!root.join("done").exists(), "the item in progress finished");
        assert_eq!(
            outcome(&report, &root.join("changed")),
            &Outcome::Skipped(SkipReason::Cancelled)
        );
        assert_eq!(
            outcome(&report, &root.join("readonly")),
            &Outcome::Skipped(SkipReason::Cancelled)
        );
        assert!(root.join("changed").exists());
        assert!(root.join("readonly").exists());
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "no progress for cancelled items"
        );
    }

    // covers: CLEAN-030, UX-002
    #[test]
    fn a_trash_failure_never_becomes_permanent_deletion() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"]]),
            &plan_context(&managed, Method::Trash),
        );
        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        let remover = TestRemover::default();
        let trash = TestTrash::new(
            TrashSupport::Feasible {
                same_filesystem: true,
            },
            Err(io::ErrorKind::PermissionDenied),
        );
        let context = execute_context(Method::Trash, &managed, &metadata, &remover, Some(&trash));
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});

        assert!(
            matches!(
                outcome(&report, &root.join("done")),
                Outcome::Failed(FailReason::Trash(io::ErrorKind::PermissionDenied))
            ),
            "the trash error is reported as a failure"
        );
        assert!(root.join("done").exists(), "the item is left in place");
        assert_eq!(trash.calls(), 1);
        assert!(
            remover.calls().is_empty(),
            "the permanent remover must never run after a trash failure"
        );

        // Positive: a successful trash is Done and still does not use the remover.
        let trash = TestTrash::new(
            TrashSupport::Feasible {
                same_filesystem: true,
            },
            Ok(()),
        );
        let context = execute_context(Method::Trash, &managed, &metadata, &remover, Some(&trash));
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});
        assert_eq!(outcome(&report, &root.join("done")), &Outcome::Done);
        assert_eq!(remover.calls().len(), 0, "the remover was not called");
    }

    // covers: CLEAN-030, UX-002
    #[test]
    fn a_missing_or_infeasible_trash_backend_skips_without_deleting() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"], &["changed"]]),
            &plan_context(&managed, Method::Trash),
        );
        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        metadata.insert(&root.join("changed"), EntryKind::Dir, FileId::new(7, 3));
        let remover = TestRemover::default();

        // No backend compiled in or discoverable.
        let context = execute_context(Method::Trash, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});
        assert_eq!(
            outcome(&report, &root.join("done")),
            &Outcome::Skipped(SkipReason::TrashUnavailable)
        );
        assert!(root.join("done").exists());

        // Backend present but the item's volume has no usable trash.
        let trash = TestTrash::new(
            TrashSupport::Infeasible {
                reason: "no trash on this volume".to_owned(),
            },
            Ok(()),
        );
        let context = execute_context(Method::Trash, &managed, &metadata, &remover, Some(&trash));
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});
        assert_eq!(
            outcome(&report, &root.join("changed")),
            &Outcome::Skipped(SkipReason::TrashInfeasible(
                "no trash on this volume".to_owned()
            ))
        );
        assert!(root.join("changed").exists());
        assert_eq!(trash.calls(), 0, "an infeasible item is not trashed");
        assert!(
            remover.calls().is_empty(),
            "no infeasible trash item becomes permanent deletion"
        );
    }

    // covers: CLEAN-041
    #[test]
    fn an_item_without_a_stored_identity_is_skipped() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["plain"], &["linked"]]),
            &plan_context(&managed, Method::Permanent),
        );
        assert_eq!(planned.items[0].refusal, None);
        assert_eq!(planned.items[1].refusal, None);

        let metadata = TestMetadata::default();
        metadata.insert(&root.join("plain"), EntryKind::File, FileId::new(7, 99));
        metadata.insert(&root.join("linked"), EntryKind::File, FileId::new(7, 6));
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});

        assert_eq!(
            outcome(&report, &root.join("plain")),
            &Outcome::Skipped(SkipReason::IdentityUnavailable)
        );
        assert!(root.join("plain").exists());
        assert_eq!(outcome(&report, &root.join("linked")), &Outcome::Done);
        assert!(!root.join("linked").exists());
        assert_eq!(remover.calls(), [root.join("linked")]);
    }

    // covers: CLEAN-041
    #[test]
    fn a_kind_change_is_skipped_before_the_remover() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"]]),
            &plan_context(&managed, Method::Permanent),
        );
        let metadata = TestMetadata::default();
        metadata.insert_kind(&root.join("done"), EntryKind::File, FileId::new(7, 2));
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});

        assert_eq!(
            outcome(&report, &root.join("done")),
            &Outcome::Skipped(SkipReason::IdentityChanged)
        );
        assert!(root.join("done").exists());
        assert_eq!(remover.calls().len(), 0, "the remover was not called");
    }

    // covers: CLEAN-040
    #[test]
    fn an_item_outside_the_executor_allowed_root_is_skipped() {
        let (_tmp, root) = temp_root();
        let (_other, other) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"]]),
            &plan_context(&managed, Method::Permanent),
        );
        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &other, &|| false, &|_| {});

        assert_eq!(
            outcome(&report, &root.join("done")),
            &Outcome::Skipped(SkipReason::OutsideAllowedRoot)
        );
        assert!(root.join("done").exists());
        assert_eq!(remover.calls().len(), 0, "the remover was not called");
    }

    // covers: CLEAN-040, CLEAN-041, CLEAN-042, REL-002
    #[test]
    fn remover_refusals_are_skips_but_partial_removal_is_a_failure() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&["done"], &["changed"], &["readonly"]]),
            &plan_context(&managed, Method::Permanent),
        );
        let metadata = TestMetadata::default();
        metadata.insert(&root.join("done"), EntryKind::Dir, FileId::new(7, 2));
        metadata.insert(&root.join("changed"), EntryKind::Dir, FileId::new(7, 3));
        metadata.insert(&root.join("readonly"), EntryKind::Dir, FileId::new(7, 4));
        let remover = TestRemover::default();
        remover.fail(&root.join("done"), RemoveErrorKind::CrossesFilesystem, 0);
        remover.fail(
            &root.join("changed"),
            RemoveErrorKind::Refused("a mount point cannot be removed"),
            0,
        );
        remover.fail(&root.join("readonly"), RemoveErrorKind::IdentityChanged, 1);
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});

        assert_eq!(
            outcome(&report, &root.join("done")),
            &Outcome::Skipped(SkipReason::CrossesFilesystem)
        );
        assert_eq!(
            outcome(&report, &root.join("changed")),
            &Outcome::Skipped(SkipReason::RemoveRefused("a mount point cannot be removed"))
        );
        assert!(
            matches!(
                outcome(&report, &root.join("readonly")),
                Outcome::Failed(FailReason::Remove(RemoveError {
                    kind: RemoveErrorKind::IdentityChanged,
                    removed_entries: 1,
                    ..
                }))
            ),
            "a partial removal is a failure, not a skip"
        );
        assert!(root.join("done").exists());
        assert!(root.join("changed").exists());
        assert!(root.join("readonly").exists());
    }

    // covers: CLEAN-040
    #[test]
    fn the_scan_root_is_skipped_and_never_removed() {
        let (_tmp, root) = temp_root();
        create_tree(&root, &["done", "changed", "readonly", "managed"]);

        let snapshot = fixture(&root);
        let managed = ManagedRegions::new();
        let planned = plan(
            &snapshot,
            &marks(&[&[]]),
            &plan_context(&managed, Method::Permanent),
        );
        assert_eq!(planned.items[0].refusal, Some(Refusal::ScanRoot));

        let metadata = TestMetadata::default();
        let remover = TestRemover::default();
        let context = execute_context(Method::Permanent, &managed, &metadata, &remover, None);
        let report = execute(&snapshot, &planned, &context, &root, &|| false, &|_| {});

        assert_eq!(
            outcome(&report, &root),
            &Outcome::Skipped(SkipReason::Refused(Refusal::ScanRoot))
        );
        assert!(root.exists(), "the scan root was not removed");
        assert_eq!(remover.calls().len(), 0, "the remover was not called");
    }
}
