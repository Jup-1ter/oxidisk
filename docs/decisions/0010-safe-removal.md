# 0010 — Safe recursive removal

- Status: accepted (Linux); macOS behaviour to verify on the Mac (deferred, ADR-0016)
- Date: 2026-11-29
- Requirements: CLEAN-040, CLEAN-041, CLEAN-042, CLEAN-033, REL-002, UX-002
- Supersedes / superseded by: -

## Context

The `Remover` port takes `allowed_root`, `path`, `ExpectedIdentity`. Removal must not follow symlinks, must not cross mounts, must not be redirected by a concurrent symlink swap, and must not shell out. The same POSIX calls exist on Linux and macOS.

## Decision

One implementation, `disk_platform_unix::remove::UnixRemover`, on `rustix` (`openat`, `fstat`, `statat` with `AT_SYMLINK_NOFOLLOW`, `unlinkat`, `getdents` through the existing `OpenDir`). The Linux and macOS crates re-export it.

1. **Lexical checks first.** `path` and `allowed_root` must be absolute; `path` must have no `.`/`..` components; `path` must be strictly below `allowed_root` (component-wise comparison of raw bytes). `path == allowed_root` → refuse. These checks run before any I/O.
2. **Anchored walk.** Open `allowed_root` with `O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC`, record its `st_dev`. For every intermediate component, `openat(parent_fd, name, O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC)`; a symlink anywhere fails with `ELOOP`/`ENOTDIR` → refuse. Every opened directory must have the root's `st_dev`, else refuse ("crosses a filesystem boundary"). This is stricter than "same mount" on Btrfs (subvolumes have their own `st_dev`) and is intended: the tool never removes across a subvolume boundary.
3. **Identity.** `statat(parent_fd, last, AT_SYMLINK_NOFOLLOW)`; kind and `(volume, st_ino)` must equal `ExpectedIdentity`, else return an error of a dedicated kind (`RemoveError::IdentityChanged`) so the executor reports "changed since scan, re-scan" (CLEAN-041). The `volume` component is the platform volume identity defined in ADR-0005 item 10 (`st_dev` on Linux, the `statfs` fsid on macOS), taken from `fstatfs(parent_fd)` — not from the entry's `st_dev`. The boundary check in §2 keeps comparing `st_dev`, because it asks whether the walk crossed a mount, not which volume an inode belongs to; on macOS the two questions have different answers inside an APFS volume group.
4. **Non-directory:** `unlinkat(parent_fd, last, 0)`. Symlinks are unlinked as links.
5. **Directory:** open it with `openat(parent_fd, last, O_DIRECTORY|O_NOFOLLOW)`, verify `fstat` identity again on the fd (closes the swap window between 3 and 5), then depth-first removal with an explicit stack of `(OpenDir, name)` frames, never recursion on the call stack. For each entry: `statat(dir_fd, name, AT_SYMLINK_NOFOLLOW)`; directories are opened with `O_NOFOLLOW` and their `st_dev` checked (a different device = a mount point inside the tree → stop with an error, nothing below it is touched); everything else is `unlinkat(dir_fd, name, 0)`. After a directory is empty, `unlinkat(parent_fd, name, AT_REMOVEDIR)`. Depth limit 4096 frames → error.
6. **Failure policy.** Stop at the first failure; return `RemoveError { kind, path_relative, removed_entries }`. Already removed entries stay removed (they cannot be restored); the executor reports the item as failed with the count. No retries.
7. **Port change.** `Remover::remove` keeps its signature but its error becomes a typed `RemoveError` (with `kind: RemoveErrorKind { Refused(reason), IdentityChanged, CrossesFilesystem, Io(io::ErrorKind) }`, `removed_entries: u64`). This is an approved port change, done in the M5 task that implements the remover.

## Consequences

- Concurrent replacement of a component by a symlink is caught by `O_NOFOLLOW` at every step; a concurrent swap of a directory between check and open is caught by the fd identity re-check.
- Removing a whole mount, a subvolume or anything containing a mount point is impossible by construction; `disk-cleanup` guards still refuse those earlier with better messages.
- Tests (temp dirs only, `allowed_root` = the temp dir), one positive and one negative per guard (testing.md §6): outside root, equal to root, `..` in path, symlink in an intermediate component, symlink as the target (link removed, target intact), identity changed (replace file between scan and remove), nested symlink to a directory outside the tree (outside untouched), depth limit, read-only subdirectory (stop with error and correct `removed_entries`). A mount inside the tree cannot be created unprivileged: unit-test the device check through an injected `stat` seam.

## Verification

Linux: tests above. macOS: the same tests run on the Mac (testing.md §9).
