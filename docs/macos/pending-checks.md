# Pending checks (Mac) — SUSPENDED

> **Suspended by ADR-0016 (2026-12-03).** Nothing is queued or run while macOS development is paused; the state below is frozen as of 2026-12-02. See [README.md](README.md) for how to resume.

Queue of checks that cannot be run on Linux: real macOS behavior, APFS, TCC,
dataless files, mount boundaries, and anything that needs a privileged or
physical machine. Two files carry the whole protocol; no instruction lives
only in a chat message:

- **this file** — instructions, owned by the Linux coordinator;
- [`run-log.md`](run-log.md) — results, written by the Mac agent.

## Roles

- **Linux coordinator** (agent on the Linux host): adds checks before a gate,
  keeps the `C<n>` ids stable, names the commit to test, and marks a check
  done by pointing at its result section. It cannot run the checks.
- **Mac agent** (agent on the developer's Mac): checks out the named commit,
  runs every `pending` check in order, appends the results to
  `docs/macos/run-log.md`, and commits that file alone. It does not edit this
  file, does not push, and does not run commands that are not listed here —
  the only exception is the failure scenario written under a check.

## Protocol

1. Before a gate, the Linux coordinator adds the checks with their exact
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
5. The Linux coordinator reads the log, updates the `macOS check:` lines in
   `plan.md`, the affected ADR verification notes, and the state in this
   file.

## Result file format

`docs/macos/run-log.md` is append-only, oldest run first:

```text
## <YYYY-MM-DD> — <commit> — <macOS version>, <Mac model>
### C<n> — PASS|FAIL|SKIP
Commands: (as run)
Output:   (fenced text block, trimmed)
Facts:    (the values the check asked for)
Notes:    (free text, separated from the output)
```

## Queue

**Commit under test:** the head of `main` when the run starts; the M4 code is `9e78447` and only documentation follows it. The Mac agent
checks out that head and records the hash it ran in the log.
**Last run:** 2026-12-02 at `ce60065`, macOS 26.6.2, Mac15,12 — see `run-log.md`.
**State:** C1 and C2 must be re-run because the code changed since `ce60065`
(T4.1–T4.9 add `disk-app`/`disk-gui`, new dependencies and tests); C8 is
blocked (needs an unresponsive network mount); C10–C12 are pending. C3–C7 and
C9 passed on 2026-12-02 and are no longer queued: their results are in the
log, their facts in `plan.md` and the ADRs.

| ID | Check | Requirements | State |
|---|---|---|---|
| C1 | Full check suite on the Mac | all | pending (re-run at the commit under test) |
| C2 | `--ignored` run skips the fixture tests | test harness | pending (re-run at the commit under test) |
| C8 | Hung mount does not block the scan | SCAN-016 | blocked |
| C10 | Metadata reader, config dirs and the stale flow | INFO-001, INFO-002, REL-003, CFG-001, FS-001 | pending |
| C11 | TCC banner, package labels, Finder reveal, app menu | MAC-002, MAC-004, MAC-007 | pending |
| C12 | Theme and HiDPI | UX-001 | pending |

### C1 — Full check suite

Goal: the suite passes on macOS at the commit under test, including `cargo
deny` and `nix flake check`, which the 2026-12-01 run never reached.

**State 2026-12-02:** PASS at `ce60065`; the first attempt failed because the
dev shell's `xcrun` did not find `git` for `cargo deny`, and the run still
prints three `license-not-encountered` warnings from `deny.toml` (not
failures). Both are recorded in `run-log.md`. Re-run at the commit under
test.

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
