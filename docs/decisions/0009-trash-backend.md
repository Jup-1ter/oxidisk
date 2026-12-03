# 0009 — Trash backend

- Status: accepted for Linux; proposed for macOS (API facts to verify on the Mac; macOS deferred, ADR-0016)
- Date: 2026-11-29
- Requirements: CLEAN-030, CLEAN-031, CLEAN-033, MAC-006, PLAT-004, UX-002
- Supersedes / superseded by: -

## Context

The `TrashBackend` port (`probe`, `trash`) exists in `disk-core::ports`. Trashing must never silently become permanent deletion, must not shell out, and on macOS must use the system API.

## Options

| Option | Pros | Cons |
|---|---|---|
| `trash` crate | ready, cross-platform | recalled (unverified): its macOS default scripts Finder, which CLEAN-033/MAC-006 forbid; on Linux it may copy across filesystems; little control over probe semantics |
| In-house, per platform | exact semantics, per-path probe, no copy | more code, needs tests |

## Decision

In-house implementations; no trash crate.

### Linux (`disk-platform-linux::trash`), freedesktop.org Trash specification 1.0

- **Home trash:** `$XDG_DATA_HOME/Trash` (default `~/.local/share/Trash`) with `files/` and `info/`, created with mode 0700 if absent.
- **Other filesystems:** top directory = mount point of the item's filesystem (from `LinuxMountTable`). Use `$top/.Trash/$uid` only if `$top/.Trash` is a real directory (not a symlink) with the sticky bit; else `$top/.Trash-$uid` (create with 0700). Otherwise infeasible.
- **Choice:** the home trash if the item is on the same filesystem (`st_dev` of the item's parent equals `st_dev` of the home trash directory); else the top-directory trash. The move is always a `rename` on one filesystem. **Never copy.** If no same-filesystem trash exists, `probe` returns `Infeasible`.
- **Procedure for `trash(path)`:** create `info/<name>.trashinfo` with `O_CREAT|O_EXCL` (pick `<name>`, then `<name>.2`, `.3`, … on `EEXIST`), write `[Trash Info]`, `Path=` (absolute path, percent-encoded per RFC 2396 on raw bytes; for top-directory trashes the path relative to `$top`), `DeletionDate=` (local time `YYYY-MM-DDThh:mm:ss`); then `renameat` the item to `files/<name>`; on rename failure remove the info file and return the error. The item is left in place on any failure.
- **`probe`:** feasibility per path as above, without creating anything; `same_filesystem` is always `true` on Linux (the only allowed move), so Review always shows "frees nothing until emptied".
- `directorysizes` cache of the spec is not written (optional in the spec).

### macOS (`disk-platform-macos::trash`)

- `NSFileManager.defaultManager.trashItemAtURL:resultingItemURL:error:` through `objc2-foundation` (add the dependency in this task; MIT/Apache/Zlib licenses expected, check with `cargo deny`).
- **`probe`:** `Feasible { same_filesystem: true }` if the item's volume is local (`statfs` `MNT_LOCAL`) and not read-only; `Infeasible` otherwise. *Unverified:* whether external and network volumes have a usable trash; the Mac check decides, and the probe is tightened if needed.
- Errors from the API are returned as `io::Error` with the `NSError` description; no fallback.

### Shared rules

- The backend never deletes. The cleanup executor never falls back from Trash to permanent deletion.
- No backend on a platform → `Platform::trash` is `None` → the UI hides the method (CLEAN-030).

## Consequences

- Tests (Linux, temp dirs only): `XDG_DATA_HOME` pointed at a temp dir; info file content and percent-encoding of non-UTF-8 names; name collision; rename failure leaves item and no info file; probe across filesystems uses a tmpfs/btrfs pair only where the sandbox has one (otherwise unit-test the decision function on synthetic `st_dev`s).
- macOS: manual check (testing.md §9): item appears in Finder's Trash with "Put Back".

## Verification

Linux: against the specification text. macOS: pending the Mac run.
