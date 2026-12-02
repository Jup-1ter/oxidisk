# Pending checks (Mac)

Queue of checks that cannot be run on Linux: real macOS behavior, APFS, TCC,
dataless files, mount boundaries, and anything that needs a privileged or
physical machine. Two files carry the whole protocol; no instruction lives
only in a chat message:

- **this file** — instructions, owned by the Linux executor;
- [`macos-run-log.md`](macos-run-log.md) — results, written by the Mac agent.

## Roles

- **Linux executor** (agent on the Linux host): adds checks before a gate,
  keeps the `C<n>` ids stable, names the commit to test, and marks a check
  done by pointing at its result section. It cannot run the checks.
- **Mac agent** (agent on the developer's Mac): checks out the named commit,
  runs every `pending` check in order, appends the results to
  `docs/macos-run-log.md`, and commits that file alone. It does not edit this
  file, does not push, and does not run commands that are not listed here —
  the only exception is the failure scenario written under a check.

## Protocol

1. Before a gate, the Linux executor adds the checks with their exact
   commands, the expected result, and a failure scenario (what to run next,
   what to include in the log).
2. The Mac agent runs them in order inside the project dev shell (`nix develop`)
   unless a command is marked `[host]`, then records for each check:
   `C<n>`, `PASS`/`FAIL`/`SKIP`, the commands as run, and the output trimmed
   to the relevant lines — never reworded, never summarised away.
3. `FAIL` triggers that check's scenario. Run the scenario commands, record
   their output, and continue with the remaining checks unless the scenario
   says to stop.
4. The Mac agent commits the log with
   `test(macos): record the pending-check run <date>` and reports the commit
   hash. No push.
5. The Linux executor reads the log, updates the `macOS check:` lines in
   `plan.md`, the affected ADR verification notes, and the state in this
   file.

## Result file format

`docs/macos-run-log.md` is append-only, oldest run first:

```text
## <YYYY-MM-DD> — <commit> — <macOS version>, <Mac model>
### C<n> — PASS|FAIL|SKIP
Commands: (as run)
Output:   (fenced text block, trimmed)
Facts:    (the values the check asked for)
Notes:    (free text, separated from the output)
```

## Queue

**Commit under test:** the head of `exp/tier1` when the run starts. Code is unchanged since `4fd431b`; every later commit is documentation or the devShell fix.
**Last run:** 2026-12-02 at `ce60065`, macOS 26.6.2, Mac15,12 — see `macos-run-log.md`.
**State:** C1–C7 and C9 pass; C8 blocked (needs an unresponsive network mount); C10 is pending (T4.5 macOS metadata, config dirs and stale flow).

| ID | Check | Requirements | State |
|---|---|---|---|
| C1 | Full check suite on the Mac | all | PASS 2026-12-02 (re-run at `ce60065`) |
| C2 | `--ignored` run skips the fixture tests | test harness | PASS 2026-12-02 |
| C3 | Device and fsid facts of the volume group | MAC-001 | PASS 2026-12-02 |
| C4 | Scan `/`: `/Users` entered, no double count, boundaries | MAC-001 | PASS 2026-12-02 |
| C5 | Hard-link identity across the volume group | METR-010, METR-011 | PASS 2026-12-02 (no collision seen; not a proof) |
| C6 | Automount points are not triggered | SCAN-017 | PASS 2026-12-02 |
| C7 | Disk image is a mount boundary | SCAN-014 | PASS 2026-12-02 (two expectation deviations) |
| C8 | Hung mount does not block the scan | SCAN-016 | blocked |
| C9 | `du` agreement on the data volume; root `du` validity | MAC-001, PERF-001 | PASS 2026-12-02 (root `du -x` is not a valid oracle) |
| C10 | Metadata reader, config dirs and the stale flow | INFO-001, INFO-002, REL-003, CFG-001, FS-001 | pending |

### C1 — Full check suite

Goal: the suite passes on macOS at the commit under test, including `cargo
deny` and `nix flake check`, which the 2026-12-01 run never reached.

**State 2026-12-02: FAIL on tooling, then PASS on the re-run.** The first
attempt (at `ea362a7`) had `cargo fmt`, clippy and `cargo test --workspace`
passing, but `cargo deny` could not refresh the advisory database: it invokes
`git`, `/usr/bin/git` is an `xcrun` shim, and the `xcrun` on the dev shell's
`PATH` did not find the tool (`error: tool 'git' not found`). `pkgs.git` was
added to the devShell's `common` list and the re-run at `ce60065` passed:
`cargo deny` reports `advisories ok, bans ok, licenses ok, sources ok`, and
`nix flake check` reports `all checks passed!`. `cargo deny` still prints
three `license-not-encountered` warnings for unused allowances in
`deny.toml` (BSD-2-Clause, BSD-3-Clause, ISC); they are not failures and are
left as they are.

```sh
nix develop -c scripts/check.sh
```

Expected: the last line is `All checks passed on <system>.` (observed:
`All checks passed on Darwin arm64.`).

Record: the last 15 lines; on failure the name of the failing test or step.

**Scenario on FAIL:** run the failing part alone and include it verbatim:

```sh
nix develop -c cargo test -p disk-platform-macos -- --nocapture
nix develop -c cargo clippy --workspace --all-targets -- -D warnings
```

If a test in another crate failed, run that crate's tests with `--nocapture`
instead. Continue with C2.

### C2 — Ignored run

Goal: the fixture-gated tests skip instead of failing when their variables are
unset, so the `--ignored` run stays usable for mount tests.

```sh
nix develop -c cargo test --workspace -- --ignored --nocapture
```

Expected: green; `tcc_protected_directory_gets_the_privacy_hint` and
`dataless_file_is_flagged_and_not_materialised` print
`skipping: set … (testing.md §9)`.

Record: the skip lines and the per-binary test results.

**Scenario on FAIL:** paste the failing output, then run that binary alone:

```sh
nix develop -c cargo test -p disk-platform-macos -- --ignored --nocapture
```

### C3 — Device and fsid facts

Goal: decide whether the volume group's shared `st_dev` is group-only. `/usr`
is on the sealed system volume, `/nix` is a separate APFS volume; both must
keep their own device if per-entry `st_dev` is still a usable mount identity.

```sh
nix develop -c cargo test -p disk-platform-macos -- --ignored --nocapture probe_firmlink_facts
```

Expected: the probe table.

Record: the whole table. Facts to name explicitly:

- `st_dev` of `/usr` and `/nix`, compared with the group's `0x100000f`;
- the mount token of `/nix` from the table (was `16777235` on 2026-12-01);
- whether `/usr`/`/nix` devices differ from the group's.

**Scenario:** none. The values decide C4's interpretation and the reviewer
risk; do not change code.

### C4 — Scan `/`: entry, double count, boundaries

Goal: MAC-001 — `/Users` (a firmlink) is entered, the data volume is not
counted twice, and the mount boundaries are the expected ones. The `du`
totals are a separate question (C9): the 2026-12-02 run showed that GNU `du`
cannot produce a total on this system.

```sh
nix develop -c cargo build --release -p disk-cli
nix develop -c ./target/release/disk-cli scan /                      # human report: skipped: line
nix develop -c ./target/release/disk-cli scan / --tree --depth 1
nix develop -c ./target/release/disk-cli scan /System/Volumes/Data   # human report
```

Expected (observed 2026-12-02, all met):

- `scan /` skips the out-of-group mounts and the data-volume alias:
  `8 mount boundaries, 1 pseudo filesystems, 0 automounts` (`/dev` is the
  pseudo filesystem; `/System/Volumes/Data` is a boundary through the
  `volume_alias` flag; `/nix` and the `System/Volumes/*` volumes are the
  others).
- The depth-1 tree lists `Users/` and `Applications/` with a non-zero size
  and shows `/nix` as `0 B` (not entered). `/System/Volumes/Data` does not
  appear, so the data volume is not counted a second time.
- The root allocated total is larger than the data-volume total and close to
  the sum of the top-level rows (2026-12-02: 237.4 GiB at the root, 225.9 GiB
  for `/System/Volumes/Data`, top-level rows summing to about 237 GiB).
- `scan /System/Volumes/Data` reports `1 automount` (the `home` autofs) and
  no mount boundaries.

Record: all three reports, the `skipped:` lines, and the depth-1 tree.

**Scenario on FAIL** (`/Users` missing, a top-level row missing, the root not
larger than the data volume, or `/nix` non-zero): record how the policy
changes the picture and the depth-2 tree:

```sh
nix develop -c ./target/release/disk-cli scan / --mounts stay-on-filesystem
nix develop -c ./target/release/disk-cli scan / --mounts cross-all
nix develop -c ./target/release/disk-cli scan / --tree --depth 2
```

Do not try to fix anything on the Mac. Report the numbers.

### C5 — Hard-link identity

Goal: check the reviewer risk in `experiment-tier1.md` — with one `st_dev`
for the whole volume group, can two files on different volumes share
`(st_dev, ino)`? That would make a real file look like a hard-link secondary
and silently drop its bytes.

```sh
# [host] device, inode and link count of a system file, a second system file and the home root
stat -f 'path=%N dev=%d ino=%i nlink=%l' /usr/bin/true /bin/ls "$HOME"

# [host] inodes of multiply-linked files on each side, intersected
comm -12 \
  <(find /usr -type f -links +1 -exec stat -f '%i' {} + 2>/dev/null | sort -u) \
  <(find "$HOME" -type f -links +1 -exec stat -f '%i' {} + 2>/dev/null | sort -u) | head -20

# [host] how large the two candidate sets are
find /usr -type f -links +1 2>/dev/null | wc -l
find "$HOME" -type f -links +1 2>/dev/null | wc -l
```

Expected: an empty intersection, with the candidate counts reported.

Record: the `stat` lines, the intersection, both counts.

**Scenario if the intersection is non-empty:** confirm one candidate pair and
record it; this turns the hypothesis into a confirmed defect:

```sh
# [host] pick the first shared inode I from the intersection above
find /usr -inum <I> -type f 2>/dev/null
find "$HOME" -inum <I> -type f 2>/dev/null
stat -f 'path=%N dev=%d ino=%i nlink=%l' <path-on-/usr> <path-under-$HOME>
```

An empty intersection does **not** prove the inode spaces are separate; say
so in the log.

### C6 — Automount points

Goal: scanning must report automount points and must not trigger them
(SCAN-017). `/System/Volumes/Data/home` is an `autofs` mount on a default Mac.

```sh
# [host] before
mount | grep autofs
nix develop -c ./target/release/disk-cli scan /System/Volumes/Data
# [host] after
mount | grep autofs
```

Expected: the scan reports the automount in `skipped: … automounts` (or
lists it as an automount point), the scan finishes quickly, and the two
`mount` outputs are identical.

Do not run `ls /net` or `ls /home` — that is what triggers the automounter.

Record: both `mount` outputs, the scan totals and its `skipped:` line.

**Scenario on FAIL** (a new mount appeared, or the scan hung): record the new
mount lines and stop the remaining checks — later checks on a triggered
automount would measure the wrong tree.

### C7 — Disk image boundary

Goal: a disk image mounted inside the scan root is a boundary under the
default policy and is entered only with `--mounts cross-all` (SCAN-014).

```sh
# [host]
mkdir -p /private/tmp/da-root/da-mnt
hdiutil create -size 20m -fs APFS -volname DA /private/tmp/disk-analyzer.dmg -quiet
hdiutil attach /private/tmp/disk-analyzer.dmg -mountpoint /private/tmp/da-root/da-mnt -nobrowse -quiet
printf 'marker' > /private/tmp/da-root/da-mnt/marker
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root   # human report: skipped: line
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --tree --depth 3
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --mounts cross-all --tree --depth 3
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --mounts cross-all
# [host] always, even if a scan failed
hdiutil detach /private/tmp/da-root/da-mnt -quiet
rm -f /private/tmp/disk-analyzer.dmg
rmdir /private/tmp/da-root/da-mnt /private/tmp/da-root
```

Expected (observed 2026-12-02, all met): in the first tree `da-mnt` is
listed as an empty mount-point node (`0 files`, no `marker`), and the human
report counts `1 mount boundary`. With `--mounts cross-all`, `da-mnt`
contains `marker` (6 B) and the report counts `0 mount boundaries`. `--tree`
does not print the summary block, hence the separate human runs.

Record: both trees, both `skipped:` lines, and that the detach succeeded.

**Scenario on FAIL** (the image is entered by default, or not entered with
`cross-all`): record both trees plus the mount token of the image:

```sh
# [host]
stat -f 'path=%N dev=%d' /private/tmp/da-root/da-mnt
```

**Cleanup is mandatory**: detach and delete the image before finishing the
run, even if a command failed.

### C8 — Hung mount

Goal: a scan must start and finish when an unreachable network mount is in the
mount table (SCAN-016): `getfsstat`/`statfs` use cached values.

State: **blocked** — needs a Mac with an unresponsive NFS or SMB mount, which
the normal machine does not have. When such a mount is available:

```sh
# [host] a mount whose server no longer answers, mounted under /Volumes/<name>
time nix develop -c ./target/release/disk-cli scan /Volumes
```

Expected: the scan returns without waiting for the network mount; the mount is
counted as a boundary (or as an error), not entered.

Record: the wall time and the `skipped:`/`errors:` lines.

**Scenario on FAIL** (the scan blocks for more than a few seconds): record how
long it blocked and stop it with Ctrl-C; note the filesystem type.

### C9 — `du` agreement on `/` and the data volume

Goal: MAC-001 totals. The 2026-12-02 attempt could not compare: GNU
`du -sx -B1` (coreutils 9.12 from the dev shell) aborted with
`fts_read failed: /System/Volumes/Data/Library: No such file or directory`
and printed no total. Decide whether the abort is specific to GNU `du`, to
`-x`, or to the path, and get at least one comparable total.

```sh
nix develop -c sh -c 'du -sx -B1 /; echo "gnu -x exit=$?"'
nix develop -c sh -c 'du -s -B1 /; echo "gnu exit=$?"'
nix develop -c sh -c 'BLOCKSIZE=512 /usr/bin/du -sx /; echo "bsd -x exit=$?"'
nix develop -c sh -c '/usr/bin/du -sx -k /System/Volumes/Data; echo "bsd data exit=$?"'
nix develop -c sh -c 'ls -ld /System/Volumes/Data/Library; du -sx -B1 /System/Volumes/Data/Library; echo "exit=$?"'
nix develop -c sh -c 'du -sx -B1 /Users; echo "users exit=$?"'
```

Expected: the data-volume total from BSD `du` agrees with the scanner within
the documented deviations; the root total from `du` is **not** a valid
oracle on this OS (see the outcome). `/System/Volumes/Data/Library` exists
(`ls -ld`), so the GNU fts error is a `du` problem, not a missing path.

Record: every command's exit status and total; the full error lines of any
command that aborts.

**Outcome 2026-12-02 (re-run at `ce60065`):**

- GNU `du`, with and without `-x`, still aborts at
  `/System/Volumes/Data/Library` and prints no total. The path exists and
  `du` on it alone works, so the fts failure happens only during a parent
  walk. BSD `/usr/bin/du` walks the same tree fine.
- Data volume: BSD `du -sx` 242 684 265 472 B against the scanner's
  242 690 924 544 B — a difference of 6 659 072 B (0.003%), the expected
  directory/apparent-size deviation. **The data-volume total is verified.**
- Root: BSD `du -sx /` 497 729 828 864 B against the scanner's
  255 072 071 680 B. That is about 2× the data volume plus the system
  volume, because on macOS 26 every member of the volume group shares one
  `st_dev`, so `-x` cannot stop at `/System/Volumes/Data`, and `du` walks
  the data volume twice: once through the firmlink targets (`/Users`, …)
  and once through `/System/Volumes/Data`. The scanner deliberately skips
  the alias (C4). **`du -sx /` is not a comparable oracle on macOS 26; the
  root total rests on the structure check (C4) and on the verified
  data-volume figure.**

**Scenario when every `du` on the data volume aborts at the same path:**
record the path's metadata and whether it is a mount or firmlink, then stop;
do not change code:

```sh
# [host]
stat -f 'path=%N dev=%d ino=%i flags=%f mode=%p' /System/Volumes/Data/Library /Library
mount | grep -i '/System/Volumes/Data'
```

### C10 — Details, settings and filesystem statistics on macOS

Goal: the on-demand `MetadataReader` (T4.5) reports permissions, owner, times,
symlink targets and identity on macOS, the standard config directories are the
Library paths, the APFS space figures keep `reserved` unknown, and the app
marks a real file stale after it changes. Linux unit tests cannot exercise any
of this.

```sh
nix develop -c cargo test -p disk-platform-macos details -- --nocapture
nix develop -c cargo test -p disk-platform-macos config -- --nocapture
nix develop -c cargo test -p disk-platform-macos space -- --nocapture
nix develop -c cargo test -p disk-app --test details_macos -- --nocapture
```

Expected: all green. `details` covers a regular file (mode `0o640`, owner,
group, mtime, birth time, ctime, identity), a symlink target and a missing
path. `config` checks `~/Library/Application Support` and
`~/Library/Caches`. `space` checks the pure `statfs` conversion, including
APFS `reserved = None`. `details_macos` scans a temporary directory with
`MacDirReader`, requests details, then rewrites the file and expects
`DetailsState::stale` with no error.

Record: each binary's test result line and any `assert` output.

**Scenario on FAIL:** rerun the failing binary with `RUST_BACKTRACE=1`, and
for a stale mismatch record the facts of the file:

```sh
# [host] replace <file> with the path printed by the failing test
stat -f 'path=%N dev=%d ino=%i size=%z mtime=%m ctime=%c' <file>
```

Do not change code on the Mac; report the output.

### C11 — GUI macOS specifics (T4.8)

Goal: the TCC banner (MAC-002), package labels (MAC-004), Finder reveal and
the native application menu (MAC-007) in the real GUI. Linux only checks that
the code compiles and that the app layer behaves through fakes; the AppKit
calls and menu installation are untested.

State: **pending** — manual GUI steps, at the commit under test.

```sh
nix develop -c cargo run -p disk-gui
```

1. Without Full Disk Access for the terminal, scan `$HOME/Library/Mail`. Note
   whether the scan finishes, the error count and the banner text; it must
   name `System Settings > Privacy & Security > Full Disk Access` and the
   number of skipped locations. Grant access, restart and rescan; the banner
   must be gone.
2. Scan `/Applications`. `.app` rows must show `Package` in Type and
   `Package: yes` in Details; expanding one still lists its contents. Add
   `mybundle = true` under `[package_extensions]` in
   `~/Library/Application Support/disk-analyzer/settings.toml`, restart and
   scan a `foo.mybundle` directory: `Package`. `app = false` must remove the
   `.app` indicator.
3. Select a file and reveal it from the toolbar, `File > Reveal in Finder`
   (Cmd+Shift+R) and the tree/treemap context menu. Finder must open with the
   item selected; with no selection the toolbar button is disabled and the
   menu item does nothing.
4. Check the menu bar: Disk Analyzer app menu (About, Services, Hide, Hide
   Others, Show All, Quit), File (Open Directory… Cmd+O, Reveal in Finder
   Cmd+Shift+R, Close Window Cmd+W), View (Search Cmd+F). Cmd+O opens the
   chooser, Cmd+F focuses search, Cmd+Q quits, and no action fires twice.

Record: the banner text, one example of each Type label, the Finder result,
the menu item list, and any panic or assertion output.

**Scenario on FAIL:** give the step number and the exact banner/menu text; for
a missing package label include the directory name and the
`[package_extensions]` section of the settings file. Do not change code on
the Mac.

### C12 — Theme and HiDPI (T4.9)

Goal: UX-001 on the only platform with a system appearance and a Retina
display. Linux covers the rendering of both themes (also from a settings file)
and a forced 2x scale under Xvfb; macOS adds the system appearance and the
real Retina backing scale.

State: **pending** — manual GUI steps, at the commit under test.

```sh
nix develop -c cargo run -p disk-gui
```

1. With `theme = "system"` in
   `~/Library/Application Support/disk-analyzer/settings.toml`, switch macOS
   between Light and Dark. The window, its title bar and the popups follow
   without a restart.
2. Choose `Light`, then `Dark` in the toolbar picker: both apply immediately
   and survive a restart (the settings file shows `theme = "light"`/`"dark"`).
3. On the built-in Retina display, tree rows are 16 points and the treemap
   labels are crisp; text has the same apparent size as in a native app. Move
   the window to an external non-Retina display: the logical size stays.
4. No toolbar button, tooltip, header, column title, details row or status
   line shows an empty box or a missing glyph (the history buttons and the
   sort marker are painted triangles on purpose).

Record: the appearance shown in each step, the settings file after step 2 and
any box glyph.

**Scenario on FAIL:** give the step number, the active theme value and the
display arrangement (screen and scale). Do not change code on the Mac.

## Adding a check

- One `C<n>` per question, numbered upwards, never reused.
- Give the exact command, the expected result, and a failure scenario that
  tells the Mac agent what to run next and what to include.
- Mark commands that must run outside the dev shell with `[host]`.
- Destructive commands are not allowed; temporary files go under `/tmp` and
  are removed by the check itself.
