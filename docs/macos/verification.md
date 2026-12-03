# macOS verification procedure (frozen)

Moved verbatim from `docs/testing.md` §9 on 2026-12-03. Suspended by ADR-0016; see [README.md](README.md) for how to resume. Where this text mentions `docs/macos/pending-checks.md` or `docs/macos/run-log.md`, the files are now [pending-checks.md](pending-checks.md) and [run-log.md](run-log.md).

## 9. macOS verification (manual, until CI)

Agents work on Linux and cannot run macOS code. The developer or a Mac agent runs on an Apple Silicon Mac, from a clean checkout of the commit under test; the checks to run are queued in [`pending-checks.md`](pending-checks.md), results go to [`run-log.md`](run-log.md), and the Linux executor folds them into `plan.md`. The standard commands are:

```sh
nix develop -c scripts/check.sh
nix develop -c cargo test --workspace -- --ignored   # mount tests on disk images, when present
```

plus the milestone's manual items (for example: scan `/` and compare with `du`, TCC hint on `~/Library/Mail`, Trash via the GUI). Triggers: every milestone exit, every change to `disk-platform-unix` or `disk-platform-macos`, and every ADR that depends on macOS behavior. The result is recorded in `plan.md` (`macOS check:` line). The exact command list for each run is not written in a chat message but queued, with ids and failure scenarios, in `pending-checks.md`; the Mac agent that runs it appends to `run-log.md`. The two fixture-gated tests (`DISK_ANALYZER_TCC_DIR`, `DISK_ANALYZER_DATALESS_FILE`) skip themselves when their variable is unset (the notice appears with `--nocapture`), so the `--ignored` run passes on a Mac that has no fixture prepared.

### 9.1 `disk-platform-macos` (M1) — first run 2026-12-01, not passed yet

Written by an agent on Linux. Nothing about macOS behavior is verified until the developer records a `macOS check:` line in `plan.md`. Run on an Apple Silicon Mac from a clean checkout of the commit under test, in a Terminal **without** Full Disk Access unless a step says otherwise. Three runs are recorded: 2026-12-01 (`75c773a`) left one wrong assumption in the firmlink test (fixed in `b6d14ab`); 2026-12-02 (`ea362a7`, C1–C7 in `pending-checks.md`) passed every test and the manual items; the re-run at `ce60065` (C1, C9) closed the two tooling items — the full `scripts/check.sh` passes on Darwin arm64, and the data-volume total matches `du` within 0.003% (`du -sx /` is not a valid root oracle, see §3 deviation 8).

```sh
nix develop -c scripts/check.sh
nix develop -c cargo test -p disk-platform-macos          # unit tests + tests/macos.rs
nix develop -c cargo test -p disk-platform-macos -- --ignored --nocapture probe_firmlink_facts
```

**Expected:** `check.sh` passes; `cargo test -p disk-platform-macos` runs the unit tests and these platform tests (`crates/disk-platform-macos/tests/macos.rs`), all passing:

| Test | Checks | Assumption it verifies |
|---|---|---|
| `lists_a_temp_tree_with_metadata` | sizes, `st_blocks*512`, hard-link identity, birth time, symlink target/existence | `st_birthtime` set on APFS |
| `symlinked_root_is_not_followed` | root symlink, `ChangedDuringScan` for a swapped-in link | `O_NOFOLLOW`+`O_DIRECTORY` errno on macOS (`ENOTDIR` or `ELOOP`) |
| `mount_table_tokens_equal_the_tokens_of_entries` | `getfsstat` token of the mount holding the temp dir and of `/` equals the token the reader puts into entries | the mount table and the reader agree on one token (they do not both come from `st_dev`: on macOS 26 `f_fsid.val[0]` of `/` is `0x1000014` while `st_dev` is `0x100000f`) |
| `devfs_is_pseudo` | `/dev` is `devfs`, class `Pseudo`, flagged `mount_point` | type names |
| `firmlinked_directories_share_the_mount_of_the_system_volume` | `/Users` and `/Applications` report the data volume's `st_dev` (equal to or different from `/`'s, both layouts exist); `/`, the firmlinks and `/System/Volumes/Data` share one token; no mount-point flag; `FileId` keeps the raw device and inode | firmlinks reach the data volume; volume merge or a shared device |
| `data_volume_is_an_alias_only_when_scanning_from_above` | from root `/`, only `/System/Volumes/Data` has `volume_alias`; none from root `/System/Volumes/Data` or `/Users` | MAC-001 |
| `autofs_mount_points_are_flagged_and_not_entered` | every `autofs` mount (`/System/Volumes/Data/home`, `.../net`) is `Automount`, flagged `automount`, token equals the table's; the test fails if there is none | SCAN-017 |
| `ordinary_permission_denial_is_not_a_privacy_denial` | `chmod 000` gives `EACCES` → `Permissions` hint | MAC-002 negative |
| `fs_stats_of_the_root_and_a_temp_dir` | `statfs` totals; `reserved` is `None` on APFS | FS-001 |
| `constants_match_libc` | local `MNT_LOCAL` equals `libc::MNT_LOCAL` | |

**Manual items (ignored tests and commands):**

1. `probe_firmlink_facts` (third command above): paste its output into the PR/ADR-0003. It prints `st_dev`, `st_ino`, `st_flags` of `/`, `/Users`, `/Applications`, `/private`, `/System/Volumes/Data`, `/net`, and the whole mount table with tokens and classes. Look for: whether the firmlink targets report the data volume's `st_dev`, and whether that device equals `/`'s. Both answers are handled: a different device is the layout `VolumeGroup` merges; the same device (observed on macOS 26: the whole volume group reports one `st_dev`, `/` and `/System/Volumes/Data` differ only in the `statfs` fsid) makes the merge a no-op. Also check `st_flags` of the firmlink directories for a bit the code does not know (`ls -lO /`).
2. TCC hint (MAC-002), without Full Disk Access for the terminal: `DISK_ANALYZER_TCC_DIR=$HOME/Library/Mail nix develop -c cargo test -p disk-platform-macos -- --ignored tcc_protected_directory_gets_the_privacy_hint`. Expected: pass (`EPERM` → `PermissionDenied(Some(PrivacyProtection))`). Repeat with `$HOME/Library/Safari` and `$HOME/Desktop`. The error must be `EPERM`, not `EACCES` (a plain permission failure); record the errno. `~/Desktop` is prompt-based and succeeds once the terminal has been granted access to it, unlike `~/Library/Mail`/`Safari` which need Full Disk Access, so run the Desktop case from a terminal that has not been granted it.
3. Dataless (MAC-003): evict a file in iCloud Drive (Finder, "Remove Download"; `ls -lO` shows `dataless`), then `DISK_ANALYZER_DATALESS_FILE=<that file> nix develop -c cargo test -p disk-platform-macos -- --ignored dataless_file_is_flagged_and_not_materialised`. Expected: pass, and `ls -lO` still shows `dataless` afterwards (the file was not downloaded). A failure on the first assertion means `SF_DATALESS = 0x40000000` is wrong.
4. Scan `/` once the CLI exists: the data volume must not be counted twice, and `/Users` must be entered under the default "stay on mount" policy. Compare the data volume with `du -sx /System/Volumes/Data`; do not compare `/` with `du -sx /` on macOS 26 (deviation 8 in §3: the firmlinks and the shared `st_dev` make `du` count the data volume twice, and GNU `du` cannot finish the root walk). Record whether `/System/Volumes/Data/...` paths outside any firmlink (for example `/System/Volumes/Data/.Spotlight-V100`) are absent, as intended.
5. Automount: `ls /net` must not be run by the tester during the check (it triggers the automounter); scan `/` and confirm `/net` and `/home` are reported as automount points and nothing under `/net` is mounted afterwards (`mount | grep net`).
6. Disk image (mount boundary): `hdiutil create -size 20m -fs APFS -volname T /tmp/t.dmg && hdiutil attach /tmp/t.dmg -mountpoint /tmp/da-mnt`, scan `/tmp` (canonical `/private/tmp`) with the default policy: `/private/tmp/da-mnt` is a boundary; with "cross all" it is entered. Detach with `hdiutil detach /tmp/da-mnt`.
7. Hung mounts: `getfsstat` and `statfs` figures are cached (`MNT_NOWAIT`); on a Mac with an unresponsive network mount the scan must still start (no hang).

Known gaps, not testable here: no `getattrlistbulk` path (ADR-0014); paths longer than 1024 bytes (`PATH_MAX`) fail with `Io`; a symlink chain that ends in an automount can still trigger it through the existence check.

### 9.2 `disk-cli` oracle on macOS (M1, T1.3) — oracle passed 2026-12-01 and 2026-12-02

T1.3 wires `MacDirReader`/`MacMountTable` into `disk-cli`; the oracle tests now also compile for macOS. On an Apple Silicon Mac, from a clean checkout in the dev shell (`du` on `PATH` is GNU coreutils from the flake):

```sh
nix develop -c cargo test -p disk-cli
```

**Expected:** the unit tests, `tests/broken_pipe.rs` and `tests/oracle.rs` pass. `oracle.rs` runs the real `disk-cli scan --json` against fixture trees in temp directories and compares with GNU `du -s -x -B1` (allocated) and `du -s -x --apparent-size -B1` (apparent); the only allowed differences are the deviations in §3. Linux-only parts of the fixture and tests (non-UTF-8 name, FIFO, SIGINT cancellation test) are compiled out with `cfg(target_os = "linux")`, so the Mac fixture has no FIFO.

Separately, the ADR-0014 benchmark: build the CLI and time it against `du -s` on a warm home directory (PERF-001 gate 1.5×; record the load):

```sh
nix develop -c cargo build --release -p disk-cli
time ./target/release/disk-cli scan "$HOME"
time du -s "$HOME"
```

Record both results with a `macOS check:` line in `plan.md`.

**First run (2026-12-01, `75c773a`, macOS 26, Apple Silicon).** All 14 oracle tests and the 2 broken-pipe tests passed on APFS. On `$HOME`: `disk-cli scan` reported 770 447 files, 752 422 unique inodes, 81 107 directories, 667 647 014 545 B apparent (621.7 GiB) and 181 388 029 952 B allocated (168.9 GiB) in 8.5 s; `du -s` printed 354 275 576 blocks (181 389 094 912 B at 512 B/block), so allocated matched within 1 064 960 B (0.0006%) and the scan was faster (8.5 s versus 15.1 s wall). Apparent exceeds allocated because of dataless iCloud files and compression. The `du` binary was the system one, not the flake's GNU `du`; the block size was inferred from the match.

**Data volume (2026-12-02, `ce60065`).** `scan /System/Volumes/Data` reported 242 690 924 544 B allocated; BSD `du -sx` on the same path reported 242 684 265 472 B, a difference of 6 659 072 B (0.003%). On `/` the comparison is not valid: BSD `du -sx /` reports 497 729 828 864 B because `-x` cannot stop inside the volume group and `du` walks the data volume twice, and GNU `du` cannot finish the walk at all (`fts_read failed` at `/System/Volumes/Data/Library`); see §3 deviation 8.

### 9.3 `disk-gui` macOS specifics (M4, T4.8) — pending

These steps cover the behaviour that has no automated test on Linux: the TCC
banner, package labels, Finder reveal and the native menu. Run them on the Mac
from a clean checkout, in a Terminal **without** Full Disk Access unless a step
says otherwise. The app is started from the dev shell:

```sh
nix develop -c cargo run -p disk-gui
```

1. **Full Disk Access notice (MAC-002).** Scan `$HOME/Library/Mail` (or
   `$HOME/Library/Safari`). Expected: the scan finishes, the status bar counts
   errors, and a warning banner names the path
   `System Settings > Privacy & Security > Full Disk Access` and the number of
   skipped locations. The app must not try to bypass TCC. Grant the terminal
   Full Disk Access, restart the app and scan again: the banner is gone.
2. **Package indicator (MAC-004).** Scan `/Applications`. Expected: `.app`
   directories show `Package` in the tree's Type column and `Package: yes` in
   the Details panel. They are still directories, so expanding one lists its
   contents. To check the configurable list, add
   `mybundle = true` under `[package_extensions]` in
   `~/Library/Application Support/disk-analyzer/settings.toml`, restart, and
   scan a tree containing `foo.mybundle`; it must show `Package`. Setting
   `app = false` turns the `.app` indicator off.
3. **Reveal in Finder (MAC-007).** Select a file and use the toolbar
   `Reveal in Finder`, `File > Reveal in Finder` (Cmd+Shift+R) and the
   right-click menu on the tree and the treemap. Expected: Finder opens with
   the item selected every time. With no selection the toolbar button is
   disabled and the menu item does nothing.
4. **Application menu (MAC-007).** Expected menu bar: the Disk Analyzer app
   menu (About, Services, Hide, Hide Others, Show All, Quit), File (Open
   Directory… Cmd+O, Reveal in Finder Cmd+Shift+R, Close Window Cmd+W) and View
   (Search Cmd+F). Cmd+O opens the directory chooser, Cmd+F focuses the search
   field and Cmd+Q quits. No action should fire twice.

Record: the banner text, one example of each Type label, the Finder behaviour
and the menu items, plus any panic or assertion output.

**Scenario on FAIL:** note the step number, the exact banner/menu text and
whether the app panicked. For a missing package label, include the directory
name and the `[package_extensions]` section of the settings file. Do not change
code on the Mac.

### 9.4 Theme and HiDPI (M4, T4.9) — pending on macOS

The theme is checked on Linux: the light and the dark theme render, the picker
is in the toolbar, and a `theme = "light"` line in
`<config>/disk-analyzer/settings.toml` survives a restart. The 2x scale was
checked under Xvfb with `WINIT_X11_SCALE_FACTOR=2`. The Mac is the only place
where the system appearance and a Retina display exist:

```sh
nix develop -c cargo run -p disk-gui
```

1. **Follow the system.** With `theme = "system"`, switch macOS between Light
   and Dark in System Settings. The whole window, the window decorations and
   the popups follow without a restart.
2. **Explicit theme.** Choose `Light` and then `Dark` in the toolbar picker.
   The window and its title bar change immediately, and the choice is still
   there after a restart (`theme = "light"`/`"dark"` in the settings file).
3. **Retina.** On the built-in display the tree rows are 16 points tall and
   the treemap labels are crisp, not blurry or half-sized; a window dragged to
   an external non-Retina display keeps its logical size. Compare the toolbar
   text with a native app: the same apparent size.
4. **Text.** No toolbar button, tooltip, header, column title, details row or
   status line shows an empty box or a missing glyph.

Record: which appearance each step showed, the settings file after step 2, and
any glyph that renders as a box.

**Scenario on FAIL:** note the step number, the theme value that was active,
and the display arrangement (which screen, which scale). Do not change code on
the Mac.
