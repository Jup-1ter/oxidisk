# oxidisk — Specification

Living document; macOS is suspended (ADR-0016). See also: [architecture](architecture.md), [plan](plan.md), [testing](testing.md), [decisions](decisions/README.md)

## 0. How to read this document

- **MUST / SHOULD / MAY** are used as in RFC 2119. Text without one of these words is explanation, not a requirement.
- Every requirement has a stable ID (`SCAN-010`) and a milestone tag (`[M1]`) that links it to [plan.md](plan.md). IDs are never reused; removed requirements are marked `(withdrawn)`. Tag `[B]` = backlog (not scheduled).
- Tests, tasks and ADRs reference IDs.
- Numbers in §9 are **initial budgets** (assumptions). They are calibrated after the first benchmarks (M1, M2) and then enforced.
- This document says *what* and *why*. *How* lives in [architecture.md](architecture.md) and ADRs.

## 1. Purpose

oxidisk is a desktop application for understanding where disk space goes and for freeing it safely. It has three pillars:

1. **Explore** — structure of a file tree through a Treemap and a hierarchical Tree View over one shared data model.
2. **Analyze** — distribution of data by directory, type, size and age.
3. **Clean** — manual mark-and-review deletion, plus a catalog of known reclaimable locations. Data owned by a package manager (Nix, Homebrew, …) is handed off to that manager, not handled by the app (§7.4).

Ideas from existing analyzers (QDirStat, Disktree and similar) may inform the design. Implementation, architecture and UI are original (see LIC-002).

## 2. Non-goals (v1)

- Replacing a file manager; general file management.
- Content search or content indexing.
- Continuous filesystem monitoring.
- Managing disks, partitions or filesystems.
- Automatic cleanup without user confirmation.
- Running with elevated privileges or escalating them.
- Remote (SSH) scanning.
- Doing a package manager's work: listing or pruning generations, garbage collection, cache cleaning (PKG-001).
- Shipping Windows or FreeBSD implementations (design only, see §3).

## 3. Platform policy

- **PLAT-001** [M0] The base platforms are Linux (FHS-layout systems and NixOS) and macOS. Amended by ADR-0016 (2026-12-03): while macOS is suspended, a milestone's exit criteria MUST pass on Linux only; the macOS code is kept compiling (cross clippy) and is not verified. The earlier macOS procedure is in `docs/macos/`.
- **PLAT-006** [M0] macOS target: Apple Silicon (`aarch64-apple-darwin`), macOS 14 or later. Intel Macs are not targeted; code SHOULD NOT preclude them.
- **PLAT-002** [M0] Crates above the platform layer MUST NOT use OS-specific APIs (`std::os::unix`, `libc`, …). OS access goes through ports defined in `disk-core` (see architecture §3).
- **PLAT-003** [M1] File names and paths MUST be carried as `OsString`/`PathBuf` end to end. Non-UTF-8 names MUST be representable, searchable and displayable (lossy rendering with a visible indicator).
- **PLAT-004** [M1] Capabilities that can be absent (trash, birth time, mount identity, …) MUST be exposed as queryable capabilities. The UI hides actions that cannot work rather than letting them fail.
- **PLAT-005** [M0] The design MUST NOT preclude Windows and FreeBSD. Known divergences are tracked in architecture §9. Cost rule: portability is paid for only where it is cheap (type choices, ports, no Unix-isms in upper layers), not by writing speculative platform code.
- **GUI-001** [M0] Native rendering is preferred; a web-renderer-based framework is acceptable only with an ADR that justifies it. The framework MUST run on Linux under Wayland and X11 and on macOS, and MUST have no known blocker for Windows. FreeBSD is best effort.
- **GUI-002** [M0] All application state and logic MUST live outside the GUI crate (headless `disk-app`), so the GUI framework stays replaceable.

### 3.1 macOS specifics

Deferred while macOS is suspended (ADR-0016): no milestone schedules MAC-001…008. They stay as the requirements for the day macOS resumes.

Facts behind these requirements are from memory and MUST be verified on a Mac before the related ADR is accepted.

- **MAC-001** [M1] Scanning `/` MUST NOT count the data volume twice through firmlinks (paths such as `/Users` that resolve into `/System/Volumes/Data`). Method per ADR-0003.
- **MAC-002** [M1] Permission failures caused by macOS privacy protection (TCC) SHOULD be distinguished from ordinary permission failures where the platform makes that possible (they are still `PermissionDenied`, with a hint). [M4] The UI MUST explain that Full Disk Access is needed to see these locations and how to grant it. The app MUST NOT try to bypass TCC.
- **MAC-003** [M2] *Dataless* files (iCloud Drive and other File Provider placeholders whose content is not on disk) MUST be flagged. The scanner MUST NOT cause them to be downloaded. [M5] Cleanup of items in synced locations MUST warn that deletion may propagate to the cloud and to other devices.
- **MAC-004** [M4] Bundle directories (`.app`, `.photoslibrary`, `.bundle`, …; identified by a configurable extension list, no extra I/O) are scanned as directories and shown with a *package* indicator. [M5] Marking an entry *inside* a package requires an explicit warning that this can break the package.
- **MAC-005** [M5] Built-in managed regions on macOS (CLEAN-043, ADR-0011): SIP-protected system locations (`/System`, `/usr` except `/usr/local`, `/bin`, `/sbin`), the Homebrew prefix (owner: Homebrew), `/opt/local` (owner: MacPorts), `/nix/store` where Nix is installed.
- **MAC-006** [M5] Move to Trash uses the system file-manager API, so items land in the user-visible Trash with the system's semantics. Moving files into `.Trash` directories by hand and scripting Finder (AppleScript, `osascript`) are forbidden (CLEAN-033).
- **MAC-007** [M4] Keyboard shortcuts and the menu follow platform conventions (Cmd-based shortcuts and an application menu on macOS).
- **MAC-008** [M9] macOS distribution is an `.app` bundle. Code signing beyond ad-hoc and notarization are out of scope until a public binary release needs them.

## 4. Scanning

### Sources

- **SCAN-001** [M1] The user MUST be able to scan an arbitrary directory, the home directory (default), a mount point, or the root of a filesystem.

### Traversal

- **SCAN-010** [M1] The scanner MUST walk directories recursively and record files, directories, symbolic links and special files. It MUST NOT open the content of non-regular files.
- **SCAN-011** [M1] Symbolic links MUST NOT be followed. A link is recorded with its target and its own size.
- **SCAN-012** [M1] Hidden entries MUST be included by default.
- **SCAN-013** [M1] Hard links MUST be handled per METR-010…012.
- **SCAN-014** [M1] By default the scanner MUST NOT cross mount boundaries. The policy MUST be configurable: stay on mount / stay on filesystem / cross all. Pseudo filesystems (proc, sysfs, cgroup, devtmpfs, …) MUST be excluded unless explicitly requested. Mount identity MUST NOT rely on `st_dev` alone (Btrfs subvolumes have distinct `st_dev` within one mount); method per ADR-0003.
- **SCAN-015** [M1] Exclusions by name and path pattern MUST be supported.
- **SCAN-016** [M1] Entries that vanish or change during the scan MUST be recorded as warnings and MUST NOT abort the scan.
- **SCAN-017** [M1] Scanning MUST NOT trigger automounts (systemd automount points on Linux; autofs maps such as `/net` on macOS) unless explicitly requested. An untriggered automount point is recorded as such, not as an empty directory.

### Control and progress

- **SCAN-020** [M1] Scanning MUST be parallel with a configurable, bounded number of workers.
- **SCAN-021** [M4] Scanning MUST NOT block the UI. It MUST be cancellable (budget: PERF-005). A cancelled scan produces no snapshot.
- **SCAN-022** [M1] The scanner MUST report: current path, entries (files, directories), errors, elapsed time, state. Events MUST be coalesced so a consumer never receives more than ~20 per second.

### Errors and completeness

- **SCAN-030** [M1] A per-entry failure MUST NOT abort the scan. Errors are classified: PermissionDenied, NotFound, Io, BrokenSymlink, ChangedDuringScan, MetadataUnavailable, FilesystemUnavailable.
- **SCAN-031** [M1] Each node MUST carry a completeness flag. A node whose subtree was partly unreadable is *incomplete*; the flag propagates to all ancestors. Sizes of incomplete nodes are lower bounds and the UI MUST mark them as such. An unknown size MUST NOT be represented as zero.
- **SCAN-032** [M2] Errors MUST be countable per kind and navigable to the affected nodes.
- **SCAN-033** [M1] Unprivileged operation is the normal mode. Partial results are an expected case and MUST be first-class in the UI (see FS-002).

## 5. Metrics

### 5.1 Sizes

- **METR-001** [M1] *Apparent size* is the logical size (`st_size` on Unix).
- **METR-002** [M1] *Allocated size* is the space allocated by the filesystem per file metadata (`st_blocks × 512` on Unix). It MAY be unknown (see METR-004).
- **METR-003** [M2] Whether a directory's own size contributes to totals MUST be decided in ADR-0005, documented, and be consistent with the `du` oracle in tests, or the deviations listed.
- **METR-004** [M2] The snapshot stores for every node only what aggregation and display need: kind, flags, sizes, mtime, counts. Other metadata (ctime, mode, uid, gid, link count, inode, symlink target) is fetched on demand by the Details panel and MAY be stored in sparse side tables. Unavailable values are explicit `unknown`, never invented.

### 5.2 Hard links

- **METR-010** [M1] File identity is `(device, inode)` (platform-neutral `FileId`). One identity MUST be counted once in size totals within the scan area.
- **METR-011** [M1] The canonical name of a hard-linked file MUST be chosen deterministically and independently of thread scheduling: the lexicographically smallest path among the names found in the scan. Other names are *secondary*: they add 0 to size totals and still count as names. Deduplication is a post-scan pass (ADR-0006).
- **METR-012** [M2] The model MUST distinguish names, unique inodes, and bytes attributed to unique inodes. If `link_count` exceeds the names found, the node MUST be flagged *external links*.

### 5.3 Measured vs. releasable

- **METR-020** [M5] The application MUST keep three quantities apart and label them so: (1) measured size from metadata, (2) estimate of releasable space, (3) observed change of free space after an operation. Measured size is never labelled "will free".
- **METR-021** [M5] The estimate MUST warn about: reflinks (Btrfs, XFS) and clones (APFS), snapshots (including APFS local snapshots), compression, shared blocks, external hard links, dataless files (MAC-003), and Move-to-Trash on the same filesystem (frees ≈ 0).

### 5.4 Age

- **METR-030** [M2] Age is computed from mtime by default. Birth time MAY be offered where the platform provides it (capability). atime MUST be labelled unreliable (`relatime`/`noatime`). ctime is inode-change time, not creation time, and MUST NOT be presented as such.
- **METR-031** [M2] Age is measured against a reference time fixed per snapshot (scan start), so results are deterministic and reproducible from a saved scan.
- **METR-032** [M2] Every directory MUST carry an additive histogram over fixed age buckets (<1 day, <1 week, <1 month, <3 months, <6 months, <1 year, <2 years, <5 years, ≥5 years): allocated bytes and file count per bucket.
- **METR-033** [M2] Derived values: size-weighted mean age, approximate median age, and "bytes older than T" (T on bucket boundaries). Mean and median are not additive and MUST be derived from the histogram or from additive sums, never combined from children's means/medians.

### 5.5 Filesystem statistics

- **FS-001** [M4] The app MUST show for the filesystem containing the selected object: total, used, free, reserved (if available), usage percentage, type, mount point. With several filesystems in one scan, statistics are kept per filesystem. Where the platform distinguishes free from available space (APFS purgeable space, APFS containers shared by several volumes), the app MUST label which value is shown.
- **FS-002** [M6] When the scan root covers a whole filesystem, the app SHOULD show *unaccounted space* = filesystem used − scanned total, with an explanation (snapshots, unreadable directories, other mounts, deleted-but-open files).

## 6. Exploration UI

### 6.1 Tree View

- **TREE-001** [M4] Columns: Name, Type, Allocated, Apparent, Percentage, Files, Directories, Modified. Sorting by any column.
- **TREE-002** [M4] Expand/collapse, multi-select, keyboard navigation, context menu, jump-to-object from other views.
- **TREE-003** [M4] The tree MUST be virtualized; cost per frame is independent of total node count.
- **TREE-004** [M6] Column reordering and visibility.
- **TREE-005** [M4] Tree View and Treemap share one selection state; a change in one updates the other.

### 6.2 Treemap

- **MAP-001** [M4] Area metric is selectable: Allocated (default), Apparent, File count.
- **MAP-002** [M4] Colour scheme is **independent** of the area metric. Schemes: Type, Age, Depth. Overlays: selection, marked-for-deletion, incomplete.
- **MAP-003** [M6] Optional area metric "bytes older than T" (additive through METR-032).
- **MAP-004** [M3] Layout MUST be squarified (or comparable), hierarchical, free of overlaps, with child rectangles inside parents, area proportional to the metric within pixel rounding, zero-weight nodes omitted, deterministic output for equal input.
- **MAP-005** [M3] Layout MUST apply level-of-detail: depth limit and minimum cell size in pixels; siblings below the threshold are merged into one synthetic *other* cell. Hit testing MUST work on the laid-out cells.
- **MAP-006** [M4] Interaction: select, multi-select, zoom into a directory, go up, zoom to pointer, tooltips, parent highlight, breadcrumb navigation, navigation history.
- **MAP-007** [M4] Every Treemap action MUST be reachable from the keyboard.
- **MAP-008** [M4] Type categories (archives, images, video, audio, documents, source, executables, libraries, cache, other) are derived from file extension and are configurable. Content sniffing is out of scope.

### 6.3 Search and filter

- **FIND-001** [M4] Search over the snapshot by name substring; [M6] by full path and extension. Matching MUST be insensitive to Unicode normalization form (macOS names are often stored decomposed) and case-insensitive by default.
- **FIND-002** [M4] Filter by minimum size; [M6] maximum size, extension, kind, mtime range, hidden, directories/files/symlinks only.
- **FIND-003** [M4] Search and filters MUST NOT mutate the snapshot. They affect visualization and result lists only.

### 6.4 Details panel

- **INFO-001** [M4] Shows: name, path, type, sizes, share of scan total, counts, times, permissions, owner, group, link count, symlink target, filesystem, completeness and error status.
- **INFO-002** [M4] Fields not stored in the snapshot are fetched on demand. If the fresh read disagrees with the snapshot (changed or missing), the panel MUST show the object as *stale*.

## 7. Cleanup

### 7.1 Process

- **CLEAN-001** [M1] Scanning MUST NOT modify the filesystem.
- **CLEAN-002** [M5] Deletion is a two-stage process: mark, then review and confirm. All deletion goes through the Review screen.

### 7.2 Marking and review

- **CLEAN-010** [M5] Marks are stored separately from the snapshot and keyed by path identity. A marked directory dominates marked descendants; descendants MUST NOT be counted twice.
- **CLEAN-011** [M5] The Review screen MUST show: marked paths, size of each, filesystem of each, the estimate per method (METR-020/021), warnings, per-item unmark, and cancel for the whole operation.
- **CLEAN-012** [M5] A mark records what was marked (kind, file identity where the snapshot has one, size and modification time) and MUST NOT silently act on another entry. Every new snapshot (full scan, partial rescan) reconciles the marks: a mark is kept only if its path lies below the new scan root, resolves there, and still names the marked entry (file identity when both snapshots have one; otherwise kind, size and modification time; a directory is identified by its file identity only, a size change is reported). Other marks are removed and the user is told how many were kept and removed. Loading a saved snapshot clears the marks. A Review MUST NOT be executed against a snapshot other than the one it was built from, nor twice.
- **CLEAN-013** [M5] A mark action applies to the whole selection: with several items selected, the mark shortcut, the selection bar and the context menu of a selected item mark all of them, or unmark all of them when every one is already marked. Items that cannot be marked (CLEAN-043) are reported once and do not stop the others.

### 7.3 Methods

- **CLEAN-030** [M5] *Move to Trash* is offered only when the platform trash backend reports it feasible. The backend is probed per path (on Linux, trash location depends on the filesystem of the item). If the platform has no trash backend, the option MUST be hidden. If some items are infeasible, those items are flagged in Review and cannot use this method. There MUST be no silent fallback to permanent deletion.
- **CLEAN-031** [M5] For Move to Trash on the same filesystem the Review screen MUST state that no space is freed until the trash is emptied. Emptying the trash is out of scope until a decision is made (see plan backlog).
- **CLEAN-032** [M5] *Delete Permanently* requires a separate confirmation that lists the affected paths.
- **CLEAN-033** [M5] Built-in deletion MUST NOT invoke shell commands.

### 7.4 Guards, managed regions, hand-off

- **CLEAN-040** [M5] The app MUST refuse to delete: the scan root, a filesystem root, a mount point, anything outside the scanned tree. It MUST NOT follow symbolic links and MUST NOT descend into other mounts during recursive removal.
- **CLEAN-041** [M5] Before each item the app MUST re-verify identity (kind, device, inode). If it differs from the snapshot, the item is skipped, reported, and the user is asked to re-scan.
- **CLEAN-042** [M5] Removal MUST use directory-relative operations that cannot be redirected by concurrent symlink replacement (platform-specific, ADR-0010).
- **CLEAN-043** [M5] *Managed regions* are paths owned by a package manager (built-in: `/nix/store`; on FHS systems, system directories such as `/usr`; on macOS, MAC-005). Objects in managed regions MUST NOT be markable. The UI explains why and names the owner.
- **CLEAN-050** [M5] After an operation the app MUST: re-scan only the affected parent directories and update aggregates; re-read filesystem free space; show counts of successes, failures and remaining items; show the observed free-space change with the caveat that it may include unrelated activity (METR-020).
- **PKG-001** [M0] The app MUST NOT reimplement package manager functions (generations, garbage collection, cache pruning). Anything the manager can do, the manager does.
- **PKG-002** [M7] For managed regions the app MAY offer a user-confirmed hand-off action that runs an external command defined by a catalog rule or custom action. The exact command is shown before it runs.
- **PKG-003** [M0] The design MUST allow package-manager-specific knowledge to be added as data (catalog rules) or as optional providers, without changing core crates.

### 7.5 Known-locations catalog

- **CAT-001** [M7] A declarative catalog of rules: id, match (path pattern, optional sibling marker file), description, regenerability/risk, action (*mark* or *hand-off*). Rules are matched against the snapshot only (no extra I/O). Examples: `target/` next to `Cargo.toml`, `node_modules/`, `~/.cache`, Gradle caches.
- **CAT-002** [M7] The catalog is user-extensible.
- **CAT-003** [B] Nix-specific entries, for example leftover build directories under `/nix/var/nix/builds`. Whether and when Nix cleans these must be verified before a rule is written (not verified at the time of writing).

## 8. Analytics, persistence, extras

- **STAT-001** [M6] Largest files and largest directories (top N, N configurable), with navigation to the object.
- **STAT-002** [M6] Statistics by extension and category: count, allocated, apparent, percentage; navigation to files.
- **STAT-003** [M6] Size distribution histogram: min, max, mean, median, percentiles, configurable bins.
- **STAT-004** [M6] Age statistics from METR-032 by bucket, with the caveat that mtime is not last-use time.
- **SAVE-001** [M8] Save and load scans in a versioned format: tree, metrics, filesystem data, scan time, errors, completeness.
- **SAVE-002** [M8] CSV and JSON export.
- **DIFF-001** [M8] Compare two snapshots: added, removed, changed sizes, per-directory deltas, total change.
- **ACT-001** [B] Custom actions: open in file manager, terminal here, copy path, hash, user scripts. Safe argument substitution, confirmation for dangerous actions, stdout/stderr display.
- **DUP-001** [B] Duplicate finder: size grouping, then checksums, then byte comparison. Never by name or size alone.
- **BM-001** [B] Bookmarks.
- **REMOTE-001** [B] Remote scan over SSH after the local scanner is stable.

## 9. Non-functional requirements

Initial budgets; see §0.

### Performance

- **PERF-001** [M1] Scan wall time on a warm cache SHOULD be no slower than `du -s` on the same tree and machine. A regression gate fails at 1.5×.
- **PERF-002** [M4] Frame time ≤ 16 ms during hover, pan and zoom with a 1M-node snapshot.
- **PERF-003** [M4] Changing the selection costs O(depth) and triggers neither a Treemap relayout nor any O(N) work.
- **PERF-004** [M3] Treemap relayout after a resize ≤ 50 ms for ≤ 10 000 visible cells.
- **PERF-005** [M1] First progress event within 200 ms of start; cancellation takes effect within 500 ms.
- **PERF-006** [M2] Targets for test corpora: 100 000 files (comfortable interactive use) and 1 000 000 files (scan completes, UI remains responsive).

### Memory

- **MEM-001** [M2] ≤ 64 bytes per node record excluding names; a 1M-node snapshot including names and side tables ≲ 150 MB.
- **MEM-002** [M4] No GUI object per file; only visible rows and cells are materialized.

### Reliability

- **REL-001** [M1] A failure of one entry never loses all results; partial results are explicit.
- **REL-002** [M5] Cleanup operations have a defined outcome per item (done / skipped / failed with reason).
- **REL-003** [M4] The UI never displays data that disagrees with the snapshot without a stale indicator.
- **REL-004** [M1] Cancellation releases all resources.

### Usability

- **UX-001** [M4] Light and dark themes, HiDPI, full keyboard operation, shortcuts, informative tooltips, clear warnings.
- **UX-002** [M5] No unexpected deletion, ever.
- **UX-003** [M4] UI strings are externalized (initial language: English) so translation can be added later.

### Configuration and diagnostics

- **CFG-001** [M4] Settings live in the platform's standard config location (XDG on Linux, `~/Library/Application Support` on macOS), in a documented text format.
- **CFG-002** [M1] Diagnostics use structured logging (`tracing`). Logs never contain file contents.

### Licensing and provenance

- **LIC-001** [M0] The project is open source; the license is decided in ADR-0001 before the first public release.
- **LIC-002** [M0] Code from existing disk analyzers MUST NOT be copied or translated, by humans or by AI tools. Ideas and documented behavior may be used.
- **LIC-003** [M0] Dependency and GUI framework licenses MUST be compatible with the chosen project license; this is checked in CI once ADR-0001 is accepted.
