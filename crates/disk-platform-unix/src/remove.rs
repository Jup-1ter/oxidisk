//! Guarded, directory-relative permanent removal (CLEAN-040…042, ADR-0010).
//!
//! [`UnixRemover`] never follows a symbolic link and never descends into
//! another filesystem: the scan root is opened once and every directory the
//! walk opens must live on the root's `st_dev`. Before anything is unlinked the
//! target's kind and `(volume, inode)` identity are compared with the
//! snapshot's [`ExpectedIdentity`]; a directory is re-verified again on its
//! opened descriptor to close the check/open race. Removal stops at the first
//! failure and reports the entries already removed.
//!
//! `volume` is the platform volume identity of ADR-0005 item 10. On Linux it
//! is `st_dev` of the containing directory. The macOS `statfs` fsid is
//! deferred under ADR-0016; this implementation refuses before unlinking
//! anything on other platforms, so no destructive path is reachable there.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::BorrowedFd;
use std::path::{Component, Path};

use disk_core::ports::{
    EntryKind, ExpectedIdentity, FileId, RemoveError, RemoveErrorKind, Remover,
};
use disk_core::snapshot::NodePath;
use rustix::fs::AtFlags;
use rustix::io::Errno;

use crate::dir::{DirItem, OpenDir, kind_from_mode, lstat_at};

/// Maximum number of directory frames kept on the removal stack.
const MAX_DEPTH: usize = 4096;

/// Guarded, directory-relative permanent removal (CLEAN-040…042, ADR-0010).
///
/// The type is stateless; use [`Remover::remove`]. It never invokes a shell
/// (CLEAN-033) and never retries a failed item (ADR-0010 §6).
#[derive(Debug, Clone, Copy, Default)]
pub struct UnixRemover;

impl UnixRemover {
    /// Creates a remover.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Removes one item with an injected device probe and depth limit.
    ///
    /// Production uses [`PosixProbe`] and [`MAX_DEPTH`]. The seam exists so
    /// the device guard and the depth guard can be tested without privileges
    /// (ADR-0010 Consequences).
    #[expect(
        clippy::too_many_lines,
        reason = "one straight-line critical section keeps the walk reviewable"
    )]
    fn remove_with(
        allowed_root: &Path,
        path: &Path,
        expected: &ExpectedIdentity,
        devices: &dyn DeviceProbe,
        max_depth: usize,
    ) -> Result<(), RemoveError> {
        let relative = relative_under_root(allowed_root, path)?;

        let mut current =
            OpenDir::open(allowed_root).map_err(|e| io_error(e, NodePath::new(), 0))?;
        let root_fd = current.fd().map_err(|e| io_error(e, NodePath::new(), 0))?;
        let root_device = devices
            .device(root_fd, None)
            .map_err(|e| io_error_kind(e.kind(), NodePath::new(), 0))?;

        let components = relative.as_os_strings();
        let Some((last, intermediates)) = components.split_last() else {
            return Err(refused(
                "the allowed root itself cannot be removed",
                NodePath::new(),
                0,
            ));
        };

        // Anchored walk: open every intermediate component with O_NOFOLLOW and
        // check its device against the root's. A symbolic link (ELOOP/ENOTDIR)
        // or a different device refuses before anything is touched.
        for (index, name) in intermediates.iter().enumerate() {
            let component_path = NodePath::from_components(components[..=index].to_vec());
            let next = current.open_child(name.as_os_str()).map_err(|e| {
                if is_not_directory(e) {
                    refused(
                        "a path component is a symbolic link or not a directory",
                        component_path.clone(),
                        0,
                    )
                } else {
                    io_error(e, component_path.clone(), 0)
                }
            })?;
            let fd = next
                .fd()
                .map_err(|e| io_error(e, component_path.clone(), 0))?;
            let device = devices
                .device(fd, Some(name.as_os_str()))
                .map_err(|e| io_error_kind(e.kind(), component_path.clone(), 0))?;
            if device != root_device {
                return Err(crosses_filesystem(component_path, 0));
            }
            current = next;
        }

        let parent_fd = current.fd().map_err(|e| io_error(e, relative.clone(), 0))?;
        let stat = lstat_at(parent_fd, last.as_os_str())
            .map_err(|e| identity_or_io(e, relative.clone(), 0))?;
        if kind_from_mode(stat.st_mode) != expected.kind {
            return Err(identity_changed(relative, 0));
        }
        let volume =
            volume_of_dir(parent_fd).map_err(|e| io_error_kind(e.kind(), relative.clone(), 0))?;
        if FileId::new(volume, stat.st_ino) != expected.file_id {
            return Err(identity_changed(relative, 0));
        }

        if expected.kind != EntryKind::Dir {
            rustix::fs::unlinkat(parent_fd, last.as_os_str(), AtFlags::empty())
                .map_err(|e| identity_or_io(e, relative, 0))?;
            return Ok(());
        }

        // Open the target without following it, then re-verify identity on the
        // descriptor so a swap between the stat above and this open fails.
        let mut target = OpenDir::open_at(parent_fd, last.as_os_str())
            .map_err(|e| identity_or_io(e, relative.clone(), 0))?;
        let target_fd = target.fd().map_err(|e| io_error(e, relative.clone(), 0))?;
        let opened = rustix::fs::fstat(target_fd).map_err(|e| io_error(e, relative.clone(), 0))?;
        if kind_from_mode(opened.st_mode) != EntryKind::Dir
            || FileId::new(volume, opened.st_ino) != expected.file_id
        {
            return Err(identity_changed(relative, 0));
        }
        let target_device = devices
            .device(target_fd, Some(last.as_os_str()))
            .map_err(|e| io_error_kind(e.kind(), relative.clone(), 0))?;
        if target_device != root_device {
            return Err(crosses_filesystem(relative, 0));
        }

        let items = target
            .list()
            .map_err(|e| io_error(e, relative.clone(), 0))?;
        let mut stack = vec![Frame {
            dir: target,
            name: last.clone(),
            items,
            next: 0,
        }];
        let mut removed = 0u64;

        // Explicit-stack depth-first removal: no recursion on the call stack.
        while let Some(frame) = stack.last() {
            if frame.next < frame.items.len() {
                let index = frame.next;
                let name = frame.items[index].name.clone();
                let path = path_for(&relative, &stack, Some(&name));
                let dir_fd = frame
                    .dir
                    .fd()
                    .map_err(|e| io_error(e, path.clone(), removed))?;
                let stat = lstat_at(dir_fd, &name)
                    .map_err(|e| identity_or_io(e, path.clone(), removed))?;

                if kind_from_mode(stat.st_mode) == EntryKind::Dir {
                    if stack.len() >= max_depth {
                        return Err(refused(
                            "the directory tree is deeper than the removal limit",
                            path,
                            removed,
                        ));
                    }
                    let mut child = OpenDir::open_at(dir_fd, name.as_os_str()).map_err(|e| {
                        if is_not_directory(e) {
                            refused(
                                "a directory entry was replaced by a symbolic link or file",
                                path.clone(),
                                removed,
                            )
                        } else {
                            io_error(e, path.clone(), removed)
                        }
                    })?;
                    let child_fd = child.fd().map_err(|e| io_error(e, path.clone(), removed))?;
                    let device = devices
                        .device(child_fd, Some(&name))
                        .map_err(|e| io_error_kind(e.kind(), path.clone(), removed))?;
                    if device != root_device {
                        return Err(crosses_filesystem(path, removed));
                    }
                    let items = child
                        .list()
                        .map_err(|e| io_error(e, path.clone(), removed))?;
                    // The frame index was read above; advance only after the
                    // child is ready so a failure leaves the state accurate.
                    if let Some(parent) = stack.last_mut() {
                        parent.next = index + 1;
                    }
                    stack.push(Frame {
                        dir: child,
                        name,
                        items,
                        next: 0,
                    });
                } else {
                    rustix::fs::unlinkat(dir_fd, &name, AtFlags::empty())
                        .map_err(|e| identity_or_io(e, path, removed))?;
                    if let Some(parent) = stack.last_mut() {
                        parent.next = index + 1;
                    }
                    removed += 1;
                }
            } else {
                let path = path_for(&relative, &stack, None);
                let Some(frame) = stack.pop() else {
                    break;
                };
                let parent = match stack.last() {
                    Some(parent) => parent
                        .dir
                        .fd()
                        .map_err(|e| io_error(e, path.clone(), removed))?,
                    None => parent_fd,
                };
                rustix::fs::unlinkat(parent, &frame.name, AtFlags::REMOVEDIR)
                    .map_err(|e| io_error(e, path, removed))?;
                removed += 1;
            }
        }

        Ok(())
    }
}

impl Remover for UnixRemover {
    fn remove(
        &self,
        allowed_root: &Path,
        path: &Path,
        expected: &ExpectedIdentity,
    ) -> Result<(), RemoveError> {
        Self::remove_with(allowed_root, path, expected, &PosixProbe, MAX_DEPTH)
    }
}

/// One directory in the explicit removal stack.
struct Frame {
    dir: OpenDir,
    /// Name of this directory in its parent (the target's name is relative to
    /// `allowed_root`).
    name: OsString,
    /// Entries listed when the directory was opened.
    items: Vec<DirItem>,
    /// Next entry to process.
    next: usize,
}

/// Device probe used by the walk.
///
/// Production calls `fstat` on the descriptor. Tests inject a different device
/// for one directory, because a mount point inside a temporary tree cannot be
/// created unprivileged (ADR-0010 Consequences).
trait DeviceProbe {
    /// Device of the opened directory `dir`; `name` is only for test
    /// injection and is ignored by the production probe.
    fn device(&self, dir: BorrowedFd<'_>, name: Option<&OsStr>) -> io::Result<u64>;
}

/// [`DeviceProbe`] backed by `fstat`.
struct PosixProbe;

impl DeviceProbe for PosixProbe {
    fn device(&self, dir: BorrowedFd<'_>, _name: Option<&OsStr>) -> io::Result<u64> {
        let device = rustix::fs::fstat(dir).map_err(io::Error::from)?.st_dev;
        device_value(device)
    }
}

/// Volume identity of the directory open on `fd` (ADR-0005 item 10).
///
/// Linux uses `st_dev` of the containing directory. Other platforms refuse
/// before unlinking because their identity is deferred by ADR-0016.
fn volume_of_dir(fd: BorrowedFd<'_>) -> io::Result<u64> {
    #[cfg(target_os = "linux")]
    {
        let device = rustix::fs::fstat(fd).map_err(io::Error::from)?.st_dev;
        device_value(device)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Checks the lexical guards and returns the target below `allowed_root`
/// (ADR-0010 §1).
fn relative_under_root(allowed_root: &Path, path: &Path) -> Result<NodePath, RemoveError> {
    if !allowed_root.is_absolute() {
        return Err(refused(
            "the allowed root is not absolute",
            NodePath::new(),
            0,
        ));
    }
    if !path.is_absolute() {
        return Err(refused("the path is not absolute", NodePath::new(), 0));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err(refused(
            "the path contains a '.' or '..' component",
            NodePath::new(),
            0,
        ));
    }
    if path == allowed_root {
        return Err(refused(
            "the scan root cannot be removed",
            NodePath::new(),
            0,
        ));
    }
    let below = path
        .strip_prefix(allowed_root)
        .map_err(|_| refused("the path is outside the allowed root", NodePath::new(), 0))?;
    let mut components = Vec::new();
    for component in below.components() {
        let Component::Normal(name) = component else {
            return Err(refused(
                "the path is outside the allowed root",
                NodePath::new(),
                0,
            ));
        };
        components.push(name.to_os_string());
    }
    if components.is_empty() {
        return Err(refused(
            "the scan root cannot be removed",
            NodePath::new(),
            0,
        ));
    }
    Ok(NodePath::from_components(components))
}

/// Builds the path of a stack position, relative to `allowed_root`.
fn path_for(relative: &NodePath, stack: &[Frame], extra: Option<&OsStr>) -> NodePath {
    let mut components = relative.as_os_strings().to_vec();
    for frame in stack.iter().skip(1) {
        components.push(frame.name.clone());
    }
    if let Some(name) = extra {
        components.push(name.to_os_string());
    }
    NodePath::from_components(components)
}

/// Converts the platform `st_dev` type (`u64` on Linux, `i32` on macOS) to the
/// port's `u64` volume identity without a lossy cast.
fn device_value<T: TryInto<u64>>(device: T) -> io::Result<u64> {
    device
        .try_into()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

/// Whether the error means a component stopped being a directory (a symlink
/// swap or a concurrent change).
const fn is_not_directory(errno: Errno) -> bool {
    matches!(errno, Errno::NOTDIR | Errno::LOOP)
}

const fn refused(
    reason: &'static str,
    path_relative: NodePath,
    removed_entries: u64,
) -> RemoveError {
    RemoveError {
        kind: RemoveErrorKind::Refused(reason),
        path_relative,
        removed_entries,
    }
}

const fn identity_changed(path_relative: NodePath, removed_entries: u64) -> RemoveError {
    RemoveError {
        kind: RemoveErrorKind::IdentityChanged,
        path_relative,
        removed_entries,
    }
}

const fn crosses_filesystem(path_relative: NodePath, removed_entries: u64) -> RemoveError {
    RemoveError {
        kind: RemoveErrorKind::CrossesFilesystem,
        path_relative,
        removed_entries,
    }
}

fn io_error(errno: Errno, path_relative: NodePath, removed_entries: u64) -> RemoveError {
    io_error_kind(
        io::Error::from(errno).kind(),
        path_relative,
        removed_entries,
    )
}

const fn io_error_kind(
    kind: io::ErrorKind,
    path_relative: NodePath,
    removed_entries: u64,
) -> RemoveError {
    RemoveError {
        kind: RemoveErrorKind::Io(kind),
        path_relative,
        removed_entries,
    }
}

/// A missing/looping entry during identity verification means the snapshot's
/// entry is gone; other errors keep their I/O kind.
fn identity_or_io(errno: Errno, path_relative: NodePath, removed_entries: u64) -> RemoveError {
    match errno {
        Errno::NOENT | Errno::NOTDIR | Errno::LOOP => {
            identity_changed(path_relative, removed_entries)
        }
        other => io_error(other, path_relative, removed_entries),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs::{self, Metadata};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    fn temp_root() -> (TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        (tmp, root)
    }

    fn kind_of(metadata: &Metadata) -> EntryKind {
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Special
        }
    }

    fn expected(path: &Path) -> ExpectedIdentity {
        let metadata = fs::symlink_metadata(path).unwrap();
        let parent = fs::metadata(path.parent().unwrap()).unwrap();
        ExpectedIdentity {
            kind: kind_of(&metadata),
            file_id: FileId::new(parent.dev(), metadata.ino()),
        }
    }

    fn dummy_expected() -> ExpectedIdentity {
        ExpectedIdentity {
            kind: EntryKind::File,
            file_id: FileId::new(0, 0),
        }
    }

    fn remove(root: &Path, path: &Path) -> Result<(), RemoveError> {
        UnixRemover::new().remove(root, path, &expected(path))
    }

    fn assert_refused(result: Result<(), RemoveError>) {
        let error = result.unwrap_err();
        assert!(
            matches!(error.kind, RemoveErrorKind::Refused(_)),
            "{:?}",
            error.kind
        );
    }

    // covers: CLEAN-040
    #[test]
    fn a_path_outside_the_root_is_refused() {
        let (_outer, outer) = temp_root();
        let (_root, root) = temp_root();
        let outside = outer.join("outside");
        fs::write(&outside, b"keep").unwrap();

        let error = UnixRemover::new()
            .remove(&root, &outside, &expected(&outside))
            .unwrap_err();
        assert!(matches!(error.kind, RemoveErrorKind::Refused(_)));
        assert!(outside.exists(), "the outside file was not touched");

        // Negative: the same file inside the root is removed.
        let inside = root.join("inside");
        fs::write(&inside, b"remove").unwrap();
        remove(&root, &inside).unwrap();
        assert!(!inside.exists());
    }

    // covers: CLEAN-040
    #[test]
    fn the_root_itself_is_refused() {
        let (_tmp, root) = temp_root();
        let child = root.join("child");
        fs::write(&child, b"x").unwrap();

        let error = UnixRemover::new()
            .remove(&root, &root, &expected(&root))
            .unwrap_err();
        assert!(matches!(error.kind, RemoveErrorKind::Refused(_)));
        assert!(root.is_dir(), "the root was not removed");

        // Negative: a regular child is removed.
        remove(&root, &child).unwrap();
        assert!(!child.exists());
    }

    // covers: CLEAN-040
    #[test]
    fn a_dot_dot_component_is_refused() {
        let (_tmp, root) = temp_root();
        fs::create_dir(root.join("sub")).unwrap();
        let file = root.join("sub").join("file");
        fs::write(&file, b"x").unwrap();
        let sneaky = root.join("sub").join("..").join("sub").join("file");

        let error = UnixRemover::new()
            .remove(&root, &sneaky, &expected(&file))
            .unwrap_err();
        assert!(matches!(error.kind, RemoveErrorKind::Refused(_)));
        assert!(file.exists());

        // Negative: the clean spelling of the same path is removed.
        remove(&root, &file).unwrap();
        assert!(!file.exists());
    }

    // covers: CLEAN-040
    #[test]
    fn relative_paths_are_refused() {
        let (_tmp, root) = temp_root();
        let file = root.join("file");
        fs::write(&file, b"x").unwrap();

        let error = UnixRemover::new()
            .remove(Path::new("root"), &file, &dummy_expected())
            .unwrap_err();
        assert!(matches!(error.kind, RemoveErrorKind::Refused(_)));

        let error = UnixRemover::new()
            .remove(&root, Path::new("file"), &dummy_expected())
            .unwrap_err();
        assert!(matches!(error.kind, RemoveErrorKind::Refused(_)));
        assert!(file.exists());

        // Negative: an absolute path below an absolute root is removed.
        remove(&root, &file).unwrap();
    }

    // covers: CLEAN-040, CLEAN-042
    #[test]
    fn an_intermediate_symlink_is_refused() {
        let (_tmp, root) = temp_root();
        let real = root.join("real");
        fs::create_dir(&real).unwrap();
        let file = real.join("file");
        fs::write(&file, b"x").unwrap();
        let link = root.join("link");
        symlink("real", &link).unwrap();
        let through_link = link.join("file");

        assert_refused(UnixRemover::new().remove(&root, &through_link, &expected(&file)));
        assert!(file.exists(), "the symlink target was not touched");
        assert!(link.symlink_metadata().is_ok(), "the symlink is intact");

        // Negative: the real path is removed.
        remove(&root, &file).unwrap();
        assert!(!file.exists());
    }

    // covers: CLEAN-040, CLEAN-042
    #[test]
    fn a_symlink_target_is_unlinked_as_a_link() {
        let (_tmp, root) = temp_root();
        let target = root.join("target");
        fs::write(&target, b"keep").unwrap();
        let link = root.join("link");
        symlink("target", &link).unwrap();

        remove(&root, &link).unwrap();
        assert!(link.symlink_metadata().is_err(), "the link was removed");
        assert!(target.exists(), "the link target is intact");

        // Negative: a regular file (not a link) is removed too.
        remove(&root, &target).unwrap();
        assert!(!target.exists());
    }

    // covers: CLEAN-041, CLEAN-042
    #[test]
    fn a_directory_swapped_for_a_symlink_is_not_followed() {
        let (_tmp, root) = temp_root();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let keep = outside.join("keep");
        fs::write(&keep, b"keep").unwrap();

        let victim = root.join("victim");
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("file"), b"x").unwrap();
        let stale = expected(&victim);

        fs::remove_dir_all(&victim).unwrap();
        symlink("outside", &victim).unwrap();

        let error = UnixRemover::new()
            .remove(&root, &victim, &stale)
            .unwrap_err();
        assert_eq!(error.kind, RemoveErrorKind::IdentityChanged);
        assert_eq!(error.removed_entries, 0);
        assert!(keep.exists(), "the symlink target was not followed");
        assert!(
            victim.symlink_metadata().is_ok(),
            "the replacement link is intact"
        );

        // Negative: an unchanged directory is removed recursively.
        fs::remove_file(&victim).unwrap();
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("file"), b"x").unwrap();
        remove(&root, &victim).unwrap();
        assert!(!victim.exists());
    }

    // covers: CLEAN-041
    #[test]
    fn a_changed_inode_is_reported_as_identity_changed() {
        let (_tmp, root) = temp_root();
        let file = root.join("file");
        fs::write(&file, b"old").unwrap();
        let stale = expected(&file);

        let replacement = root.join("replacement");
        fs::write(&replacement, b"new").unwrap();
        fs::rename(&replacement, &file).unwrap();

        let error = UnixRemover::new().remove(&root, &file, &stale).unwrap_err();
        assert_eq!(error.kind, RemoveErrorKind::IdentityChanged);
        assert_eq!(error.removed_entries, 0);
        assert!(file.exists(), "the replacement file is intact");

        // Negative: the fresh identity is removed.
        remove(&root, &file).unwrap();
        assert!(!file.exists());
    }

    // covers: CLEAN-041
    #[test]
    fn a_changed_kind_is_reported_as_identity_changed() {
        let (_tmp, root) = temp_root();
        let path = root.join("entry");
        fs::write(&path, b"x").unwrap();
        let stale = expected(&path);

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();

        let error = UnixRemover::new().remove(&root, &path, &stale).unwrap_err();
        assert_eq!(error.kind, RemoveErrorKind::IdentityChanged);
        assert_eq!(error.removed_entries, 0);
        assert!(path.is_dir(), "the new directory is intact");

        // Negative: the fresh directory identity is removed.
        remove(&root, &path).unwrap();
        assert!(!path.exists());
    }

    // covers: CLEAN-040, CLEAN-042
    #[test]
    fn a_nested_symlink_to_outside_is_not_descended() {
        let (_outer, outer) = temp_root();
        let outside = outer.join("outside");
        fs::create_dir(&outside).unwrap();
        let keep = outside.join("keep");
        fs::write(&keep, b"keep").unwrap();

        let (_tmp, root) = temp_root();
        let tree = root.join("tree");
        fs::create_dir(&tree).unwrap();
        let inside = tree.join("inside");
        fs::write(&inside, b"x").unwrap();
        let escape = tree.join("escape");
        symlink(&outside, &escape).unwrap();

        remove(&root, &tree).unwrap();
        assert!(!tree.exists(), "the tree and its symlink were removed");
        assert!(!inside.exists());
        assert!(keep.exists(), "the outside directory was not descended");

        // Negative: a real nested directory is removed.
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(nested.join("sub")).unwrap();
        fs::write(nested.join("sub").join("file"), b"x").unwrap();
        remove(&root, &nested).unwrap();
        assert!(!nested.exists());
    }

    // covers: CLEAN-042
    #[test]
    fn a_read_only_subdirectory_stops_with_the_correct_count() {
        let (_tmp, root) = temp_root();
        let tree = root.join("tree");
        let locked = tree.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("file"), b"x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        let guard = RestoreMode {
            path: locked.clone(),
        };

        let error = UnixRemover::new()
            .remove(&root, &tree, &expected(&tree))
            .unwrap_err();
        assert_eq!(
            error.kind,
            RemoveErrorKind::Io(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(error.removed_entries, 0);
        assert_eq!(
            error.path_relative.as_os_strings().first(),
            Some(&OsString::from("tree"))
        );
        assert!(locked.join("file").exists(), "the read-only file remains");
        drop(guard);

        // Negative: once writable, the same tree is removed.
        remove(&root, &tree).unwrap();
        assert!(!tree.exists());
    }

    // covers: CLEAN-040, CLEAN-042
    #[test]
    fn a_filesystem_boundary_is_refused() {
        let (_tmp, root) = temp_root();
        let tree = root.join("tree");
        let mnt = tree.join("mnt");
        fs::create_dir_all(&mnt).unwrap();
        let file = mnt.join("file");
        fs::write(&file, b"x").unwrap();

        let spoof = SpoofProbe {
            name: OsString::from("mnt"),
            device: u64::MAX,
        };
        let error = UnixRemover::remove_with(&root, &tree, &expected(&tree), &spoof, MAX_DEPTH)
            .unwrap_err();
        assert_eq!(error.kind, RemoveErrorKind::CrossesFilesystem);
        assert_eq!(error.removed_entries, 0);
        assert_eq!(
            error.path_relative,
            NodePath::from_components([OsString::from("tree"), OsString::from("mnt")])
        );
        assert!(file.exists(), "nothing below the boundary was touched");

        // The target itself is refused when it is the boundary.
        let error =
            UnixRemover::remove_with(&root, &mnt, &expected(&mnt), &spoof, MAX_DEPTH).unwrap_err();
        assert_eq!(error.kind, RemoveErrorKind::CrossesFilesystem);
        assert!(file.exists());

        // Negative: the real (same device) tree is removed.
        remove(&root, &tree).unwrap();
        assert!(!tree.exists());
    }

    // covers: CLEAN-040, CLEAN-042
    #[test]
    fn the_depth_limit_is_enforced() {
        let (_tmp, root) = temp_root();
        let tree = root.join("tree");
        fs::create_dir_all(tree.join("a").join("b")).unwrap();
        let identity = expected(&tree);

        let error = UnixRemover::remove_with(&root, &tree, &identity, &PosixProbe, 2).unwrap_err();
        assert!(
            matches!(error.kind, RemoveErrorKind::Refused(_)),
            "{:?}",
            error.kind
        );
        assert_eq!(error.removed_entries, 0);
        assert!(tree.exists());

        // Negative: the same tree fits under a higher limit.
        UnixRemover::remove_with(&root, &tree, &identity, &PosixProbe, 3).unwrap();
        assert!(!tree.exists());
    }

    /// A probe that reports `device` for the directory called `name`.
    struct SpoofProbe {
        name: OsString,
        device: u64,
    }

    impl DeviceProbe for SpoofProbe {
        fn device(&self, dir: BorrowedFd<'_>, name: Option<&OsStr>) -> io::Result<u64> {
            if name == Some(self.name.as_os_str()) {
                Ok(self.device)
            } else {
                let device = rustix::fs::fstat(dir).map_err(io::Error::from)?.st_dev;
                device_value(device)
            }
        }
    }

    /// Restores permissions on drop so the temporary directory can be removed
    /// even if an assertion fails.
    struct RestoreMode {
        path: PathBuf,
    }

    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o700));
        }
    }
}
