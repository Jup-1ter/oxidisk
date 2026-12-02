# macOS run log

Output of the checks queued in [`pending-checks.md`](pending-checks.md).
Append-only, one section per run, oldest first; the Mac agent writes it and
commits it alone (`test(macos): record the pending-check run <date>`), the
Linux executor reads it. Output is copied as produced — trimmed, never
reworded.

## 2026-12-01 — `75c773a` — macOS 26, Apple Silicon

**Not in the standard format:** this run predates the practice. The developer
ran the commands by hand and pasted the output into a chat; the Linux executor
recorded the conclusions in `plan.md` and in the ADR-0003 observations. Kept
because it is the first run and the baseline for C1–C8.

- `scripts/check.sh` — **FAIL**: `disk-platform-macos` 9 passed, 1 failed
  (`firmlinked_directories_share_the_mount_of_the_system_volume`,
  `left: 16777231, right: 16777231`). `cargo deny` and `nix flake check` did
  not run. The assertion was wrong for this macOS; fixed in `b6d14ab`.
- `cargo test -p disk-platform-macos` — same single failure.
- `probe_firmlink_facts` — passed; every member of the volume group reports
  `st_dev = 0x100000f`, `/` and `/System/Volumes/Data` differ only in the
  `statfs` fsid (`0x1000014` and `0x100000f`). Table in ADR-0003.
- `--ignored` run — **FAIL** on the two fixture-gated tests (variables
  unset); they now skip (`b6d14ab`).
- TCC: pass for `~/Library/Mail` and `~/Library/Safari`; `~/Desktop` was
  listable because the terminal already has the Desktop grant.
- Dataless: pass; the file stayed evicted.
- `cargo test -p disk-cli` — 9 unit + 2 broken-pipe + 14 oracle tests pass.
- `scan $HOME` 181 388 029 952 B allocated in 8.5 s versus `du -s $HOME`
  354 275 576 blocks (181 389 094 912 B at 512 B/block) in 15.1 s.

## 2026-12-02 — `ea362a7` — macOS 26.6.2 (25G83), Mac15,12 (arm64)

Run of the queue as written in `pending-checks.md`, C1 → C8 in order, on the
head of `exp/tier1`. Commands run inside `nix develop` unless marked `[host]`.
Summary: C2, C3, C5, C6, C7 recorded; C1 and C4 FAIL; C8 SKIP (blocked).

### C1 — FAIL
Commands:
  nix develop -c scripts/check.sh
  nix develop -c cargo test -p disk-platform-macos -- --nocapture        (scenario)
  nix develop -c cargo clippy --workspace --all-targets -- -D warnings  (scenario)
Output:
  ==> cargo fmt                  (passed)
  ==> cargo clippy (host)        (passed)
  ==> cargo test                 (all binaries "test result: ok", no FAILED)
  ==> cargo deny
  2026-12-02 11:17:52 [ERROR] failed to reset https://github.com/RustSec/advisory-db: ["-C", "/Users/miroslav/.cargo/advisory-dbs/advisory-db-3157b0e258782691", "reset", "--hard"]
  error: tool 'git' not found
  2026-12-02 11:17:52 [ERROR] failed to fetch advisory database https://github.com/RustSec/advisory-db with cli: failed to fetch latest changes: ["-C", "/Users/miroslav/.cargo/advisory-dbs/advisory-db-3157b0e258782691", "fetch", "--depth=1", "-u", "origin", "+main:main"]
  error: tool 'git' not found
  (scenario) cargo test -p disk-platform-macos: 24 passed; 0 failed; 10 passed, 3 ignored; 0 failed (macos.rs)
  (scenario) cargo clippy ... -D warnings: Finished, exit 0
Facts:
  - `cargo deny` did not run: the advisory-db fetch fails with `tool 'git' not found`.
  - `nix flake check` did not run (it follows `cargo deny` in the script).
  - `nix develop -c sh -c 'xcrun git --version'` → `error: tool 'git' not found`;
    `nix develop -c sh -c 'command -v git'` → `/usr/bin/git` (git 2.50.1, Apple Git-155).
Notes:
  - Not a test failure: every test and both lints pass. The failure is the
    `xcrun` shim from the dev shell (`xcbuild-0.1.1-unstable-2019-11-20-xcrun`),
    which is earlier on `PATH` than `/usr/bin`; cargo-deny runs git through it.
  - The scenario commands were run as written; nothing was changed on the Mac.
  - Stopped at the failing step; continued with C2 per the scenario.

### C2 — PASS
Commands:
  nix develop -c cargo test --workspace -- --ignored --nocapture
Output:
  skipping: set DISK_ANALYZER_DATALESS_FILE=<path> to run this manual test (testing.md §9)
  skipping: set DISK_ANALYZER_TCC_DIR=<path> to run this manual test (testing.md §9)
  test dataless_file_is_flagged_and_not_materialised ... ok
  test tcc_protected_directory_gets_the_privacy_hint ... ok
  test probe_firmlink_facts ... ok
  test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s
  (every other binary: "test result: ok", 0 failed)
Facts:
  - Both fixture-gated tests print the expected skip line.
Notes:
  - The skip lines are printed before the test results (stderr, `--nocapture`).

### C3 — PASS
Commands:
  nix develop -c cargo test -p disk-platform-macos -- --ignored --nocapture probe_firmlink_facts
Output:
  /: st_dev=0x100000f st_ino=2 st_flags=0x100000
  /Users: st_dev=0x100000f st_ino=16875 st_flags=0x100000
  /Applications: st_dev=0x100000f st_ino=24740124 st_flags=0x100000
  /private: st_dev=0x100000f st_ino=24739142 st_flags=0x108000
  /System/Volumes/Data: st_dev=0x100000f st_ino=1152921500311879682 st_flags=0x100000
  /usr: st_dev=0x100000f st_ino=1152921500312571552 st_flags=0x88000
  /nix: st_dev=0x1000013 st_ino=2 st_flags=0x0
  /net: No such file or directory (os error 2)
  "/" "apfs" token=MountToken(16777236) class=Regular
  "/dev" "devfs" token=MountToken(3547658780) class=Pseudo
  "/System/Volumes/VM" "apfs" token=MountToken(16777232) class=Regular
  "/System/Volumes/Preboot" "apfs" token=MountToken(16777233) class=Regular
  "/System/Volumes/Update" "apfs" token=MountToken(16777234) class=Regular
  "/System/Volumes/xarts" "apfs" token=MountToken(16777224) class=Regular
  "/System/Volumes/iSCPreboot" "apfs" token=MountToken(16777221) class=Regular
  "/System/Volumes/Hardware" "apfs" token=MountToken(16777223) class=Regular
  "/System/Volumes/Data" "apfs" token=MountToken(16777236) class=Regular
  "/System/Volumes/Data/home" "autofs" token=MountToken(889192451) class=Automount
  "/nix" "apfs" token=MountToken(16777235) class=Regular
  "/System/Volumes/Update/SFR/mnt1" "apfs" token=MountToken(16777226) class=Regular
  "/System/Volumes/Update/mnt1" "apfs" token=MountToken(16777229) class=Regular
  test probe_firmlink_facts ... ok
Facts:
  - Group `st_dev` is `0x100000f` (16777231). `/usr` = `0x100000f` (same as the group).
  - `/nix` = `0x1000013` (16777235), its own device, not the group's.
  - Mount token of `/nix` = `16777235` (same as 2026-12-01).
  - `/usr` device equals the group's, so it is not separate from it; `/nix` differs.
Notes:
  - The table lists no network mounts; the only non-APFS entries are `devfs`
    and the `autofs` at `/System/Volumes/Data/home`.
  - The ADR's premise that `/usr` keeps its own device is not what this Mac shows:
    `/usr` reports the group's device. Interpretation left to the Linux executor.

### C4 — FAIL
Commands:
  nix develop -c cargo build --release -p disk-cli
  nix develop -c sh -c './target/release/disk-cli scan / && du -sx -B1 /'
  nix develop -c sh -c './target/release/disk-cli scan /System/Volumes/Data && du -sx -B1 /System/Volumes/Data'
  nix develop -c ./target/release/disk-cli scan / --tree --depth 1
Output:
  (build) Finished `release` profile
  Scanned /
    files:          1737024
    apparent size:  732.3 GiB (786328539282 bytes) (lower bound)
    allocated size: 237.4 GiB (255012089856 bytes) (lower bound)
    hard links:     46971 secondary names, 3322405747 apparent / 3105648640 allocated bytes counted once, 0 names with links outside the scan
    skipped:        8 mount boundaries, 1 pseudo filesystems, 0 automounts, 0 excluded
    errors:         11278 (permission_denied 266, broken_symlink 11012)
    completeness:   incomplete (totals are lower bounds)
    elapsed:        11.692 s
  du: cannot read directory '/usr/sbin/authserver': Permission denied
  ... (81 lines of "cannot read/access" and Permission denied / Operation not permitted, trimmed)
  du: fts_read failed: /System/Volumes/Data/Library: No such file or directory
  (exit 1, no total line printed)

  Scanned /System/Volumes/Data
    files:          1421616
    apparent size:  714.3 GiB (767050554730 bytes) (lower bound)
    allocated size: 225.9 GiB (242629107712 bytes) (lower bound)
    skipped:        0 mount boundaries, 0 pseudo filesystems, 1 automounts, 0 excluded
    errors:         8212 (permission_denied 207, io 1, broken_symlink 8004)
    completeness:   incomplete (totals are lower bounds)
    elapsed:        11.057 s
  du: fts_read failed: /System/Volumes/Data/Library: No such file or directory
  (exit 1, no total line printed)

  / 237.4 GiB+  732.3 GiB  1737013 files  357626 dirs [incomplete]
    Users/        173.0 GiB  625.7 GiB  776595 files   82966 dirs [incomplete]
    Applications/  22.7 GiB   24.9 GiB  279022 files   27931 dirs
    System/        18.8 GiB   24.6 GiB  321144 files  189370 dirs [incomplete]
    Library/       12.4 GiB+  16.1 GiB  173881 files   38099 dirs [incomplete]
    private/        5.5 GiB+  35.4 GiB   67749 files    7912 dirs [incomplete]
    opt/            4.1 GiB    3.9 GiB   96471 files   10147 dirs
    usr/          751.4 MiB    1.4 GiB   22033 files    1193 dirs [incomplete]
    ... (remaining depth-1 entries: bin/, sbin/, nix/ 0 B, dev/ 0 B, Volumes/ 0 B, ...)
Facts:
  - `scan /` allocated 255 012 089 856 B (237.4 GiB); `scan /System/Volumes/Data` 242 629 107 712 B (225.9 GiB).
  - `du -sx -B1` produced no total for either path: GNU du (coreutils 9.12 from the dev shell) exits 1.
  - The `skipped:` line of `scan /` is `8 mount boundaries, 1 pseudo filesystems, 0 automounts`; of the data scan, `0 mount boundaries, 0 pseudo filesystems, 1 automounts`.
  - Depth-1 tree: `Users/` 173.0 GiB and `Applications/` 22.7 GiB allocated, non-zero; `/nix/` 0 B.
Notes:
  - The check cannot be completed: no `du` figure to compare, so the
    "within the documented deviations" condition is not evaluated.
  - The `du` abort is the cause; the scan itself returned normally in ~11 s.
    `fts_read failed: /System/Volumes/Data/Library` is reported by `du`, not by
    the scanner.
  - No double count is visible in these numbers: the root total is not smaller
    than the data-volume total, and `Users/` appears once in the depth-1 tree.
  - The scenario triggers (allocated differs by more than 1%, `/Users` missing,
    double count) were not met, so the scenario's extra commands were not run.
    The failing condition (`du` gives no total) has no scenario written for it.
    The `du` flags in this check may need revisiting; not changed on the Mac.

### C5 — PASS
Commands:
  stat -f 'path=%N dev=%d ino=%i nlink=%l' /usr/bin/true /bin/ls "$HOME"
  comm -12 <(find /usr -type f -links +1 -exec stat -f '%i' {} + | sort -u) <(find "$HOME" -type f -links +1 -exec stat -f '%i' {} + | sort -u) | head -20
  find /usr -type f -links +1 | wc -l
  find "$HOME" -type f -links +1 | wc -l
Output:
  path=/usr/bin/true dev=16777231 ino=1152921500312572976 nlink=1
  path=/bin/ls dev=16777231 ino=1152921500312571391 nlink=1
  path=/Users/miroslav dev=16777231 ino=264223 nlink=71
  (intersection: empty)
      4637
     20978
Facts:
  - Intersection of multiply-linked inodes under `/usr` and `$HOME`: empty.
  - Candidate counts: `/usr` 4637 files with nlink > 1; `$HOME` 20978.
  - `dev` of `/usr/bin/true`, `/bin/ls` and `$HOME` = 16777231 (`0x100000f`), the group device.
Notes:
  - An empty intersection does not prove the inode spaces are separate
    (pending-checks.md, C5). Not confirmed as a defect.

### C6 — PASS
Commands:
  mount | grep autofs
  nix develop -c ./target/release/disk-cli scan /System/Volumes/Data
  mount | grep autofs
Output:
  map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)   (before)
  files:          1421671
  allocated size: 225.9 GiB (242620366848 bytes) (lower bound)
  skipped:        0 mount boundaries, 0 pseudo filesystems, 1 automounts, 0 excluded
  errors:         8211 (permission_denied 207, broken_symlink 8004)
  elapsed:        9.328 s
  map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)   (after)
Facts:
  - `mount | grep autofs` identical before and after: one line, `/System/Volumes/Data/home`.
  - Scan wall time 9 s; the automount is reported in `skipped:` as `1 automounts`.
Notes:
  - `ls /net` and `ls /home` were not run.
  - The file count differs from C4's data-volume scan (1421616 vs 1421671) and
    so does the error count; the tree is changing during the run. Totals are lower bounds.

### C7 — PASS (behaviour); two expected-text deviations
Commands:
  mkdir -p /private/tmp/da-root/da-mnt
  hdiutil create -size 20m -fs APFS -volname DA /private/tmp/disk-analyzer.dmg -quiet
  hdiutil attach /private/tmp/disk-analyzer.dmg -mountpoint /private/tmp/da-root/da-mnt -nobrowse -quiet
  printf 'marker' > /private/tmp/da-root/da-mnt/marker
  nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --tree --depth 3
  nix develop -c ./target/release/disk-cli scan /private/tmp/da-root --mounts cross-all --tree --depth 3
  hdiutil detach /private/tmp/da-root/da-mnt -quiet
  rm -f /private/tmp/disk-analyzer.dmg
  rmdir /private/tmp/da-root/da-mnt /private/tmp/da-root
Output:
  (default policy)
  /private/tmp/da-root  0 B  96 B  0 files  1 dirs
    da-mnt/  0 B  0 B  0 files  0 dirs
  (--mounts cross-all)
  /private/tmp/da-root  4.0 KiB  198 B  1 files  2 dirs  age: < 1 day 100%
    da-mnt/  4.0 KiB  102 B  1 files  1 dirs  age: < 1 day 100%
      marker  4.0 KiB  6 B  1 files  0 dirs  age: < 1 day
  (all create/attach/scan/detach exit 0)
Facts:
  - Default policy: the image's contents are not entered (`marker` absent, `da-mnt` has 0 files).
  - `--mounts cross-all`: the image is entered; `marker` (6 B) appears with the volume's own size (`da-mnt/` 4.0 KiB allocated).
  - Detach succeeded; `disk-analyzer.dmg` removed; `/private/tmp/da-root` removed; `hdiutil info` shows no `disk-analyzer` image.
Notes:
  - Expected text said `da-mnt` is absent from the first tree. It is present as
    an empty mount-point node; the behaviour (not entered) is what the check tests.
  - `skipped:` lines were not printed: `--tree` mode did not print the summary
    block, so the boundary count could not be recorded for either scan. The
    expected `skipped:` count is therefore not verified.
  - Scenario not triggered (the image was not entered by default and was entered with `cross-all`).

### C8 — SKIP (blocked)
Commands: none run.
Output: none.
Facts:
  - The C3 mount table has no NFS, SMB, AFP or WebDAV mount, so no unresponsive network mount is present.
Notes:
  - Blocked as documented in pending-checks.md: needs a Mac with an unresponsive network mount.

## Template (copy for each new run)

```text
## <YYYY-MM-DD> — <commit> — <macOS version>, <Mac model>

### C<n> — PASS|FAIL|SKIP
Commands:
  <the commands as run>
Output:
  <fenced text block, relevant lines>
Facts:
  <the values the check asked for>
Notes:
  <free text, separated from the output>
```
