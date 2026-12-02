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

**Commit under test:** the head of `exp/tier1` when the run starts. Code is unchanged since `4fd431b`; every later commit is documentation.
**State:** C1–C8 pending; C8 blocked (needs an unresponsive network mount).

| ID | Check | Requirements | State |
|---|---|---|---|
| C1 | Full check suite on the Mac | all | pending |
| C2 | `--ignored` run skips the fixture tests | test harness | pending |
| C3 | Device and fsid facts of the volume group | MAC-001 | pending |
| C4 | Scan `/` against `du -sx /` | MAC-001, PERF-001 | pending |
| C5 | Hard-link identity across the volume group | METR-010, METR-011 | pending |
| C6 | Automount points are not triggered | SCAN-017 | pending |
| C7 | Disk image is a mount boundary | SCAN-014 | pending |
| C8 | Hung mount does not block the scan | SCAN-016 | blocked |

### C1 — Full check suite

Goal: the suite passes on macOS at the commit under test, including `cargo
deny` and `nix flake check`, which the 2026-12-01 run never reached.

```sh
nix develop -c scripts/check.sh
```

Expected: the last line is `All checks passed`.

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

### C4 — Scan `/` against `du`

Goal: MAC-001 — `/Users` (a firmlink) is entered, the data volume is not
counted twice, and the totals agree with `du -x` within the documented
deviations (testing.md §3).

```sh
nix develop -c cargo build --release -p disk-cli
nix develop -c sh -c './target/release/disk-cli scan / && du -sx -B1 /'
nix develop -c sh -c './target/release/disk-cli scan /System/Volumes/Data && du -sx -B1 /System/Volumes/Data'
nix develop -c ./target/release/disk-cli scan / --tree --depth 1
```

Expected: two scan totals and two `du` figures; `scan /` and `du -sx -B1 /`
allocated match within the documented deviations. `skipped:` lists the
mount boundaries the root does not enter (`/nix`, `/System/Volumes/VM`,
`Preboot`, `Update`, …). The depth-1 tree lists `/Users` and
`/Applications` with a non-zero size; `/System/Volumes/Data` must not add a
second copy of them.

Record: both commands' full output (they are short), and the `skipped:` line
of each scan.

**Scenario on FAIL** (allocated differs by more than 1%, `/Users` missing,
or a double count): record how the policy changes the picture, and include
the depth-1 tree:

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
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --tree --depth 3
nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --mounts cross-all --tree --depth 3
# [host] always, even if a scan failed
hdiutil detach /private/tmp/da-root/da-mnt -quiet
rm -f /private/tmp/disk-analyzer.dmg
rmdir /private/tmp/da-root/da-mnt /private/tmp/da-root
```

Expected: `da-mnt` is absent from the first tree and its `skipped:` line
counts one more mount boundary; it appears in the second tree containing
`marker`, with the volume's own size.

Record: both trees (they are short), both `skipped:` lines, and that the
detach succeeded.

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

## Adding a check

- One `C<n>` per question, numbered upwards, never reused.
- Give the exact command, the expected result, and a failure scenario that
  tells the Mac agent what to run next and what to include.
- Mark commands that must run outside the dev shell with `[host]`.
- Destructive commands are not allowed; temporary files go under `/tmp` and
  are removed by the check itself.
