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

## 2026-12-02 — `ce60065` — macOS 26.6.2 (25G83), Mac15,12 (arm64)

Pending checks re-run from the queue: C1 (after the `pkgs.git` fix) and C9.
C2–C7 were not re-run in this pass; C8 stays blocked (no unresponsive network
mount on this Mac).

### C1 — PASS
Commands:
  nix develop -c scripts/check.sh   (exit 0)
Output:
```text
derivation evaluated to /nix/store/zf59r7i068pcx7jh0vv9wlgqv25hrly2-nix-shell.drv
checking derivation devShells.aarch64-darwin.spike...
evaluation warning: stdenv.isLinux is deprecated, use stdenv.hostPlatform.isLinux instead
derivation evaluated to /nix/store/b2vgj0q3r3l7s8mpm6m67lnwklxh1265-nix-shell.drv
checking flake output 'formatter'...
checking derivation formatter.aarch64-darwin...
derivation evaluated to /nix/store/w1za27zvymf3wwhaz8nwcpvxlm8qga4g-nixfmt-1.5.0.drv
running 2 flake checks...
building '/nix/store/cwdamgh928jbhf1kv8q20hg93sfqfxxg-cargo-fmt-check.drv'...
building '/nix/store/a1fwskp0r1a5h4if45mjflf0ygia9kmq-nixfmt-check.drv'...
all checks passed!
warning: The check omitted these incompatible systems: x86_64-linux
Use '--all-systems' to check all.

All checks passed on Darwin arm64.
```
Facts:
  - `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo test --workspace --locked`: passed (21 `test result: ok` lines, 0 `FAILED`).
  - `cargo deny --locked check`: `advisories ok, bans ok, licenses ok, sources ok`.
  - `nix flake check`: `all checks passed!` (2 flake checks).
Notes:
  - The ea362a7 failure (`git` missing, `xcrun` shim) does not recur: `cargo deny`
    refreshed the advisory database in this run.
  - The check text expects the last line to be `All checks passed`. The script
    prints `All checks passed on Darwin arm64.`; the substance matches, the
    expectation text is slightly off.
  - `cargo deny` printed three `license-not-encountered` warnings (unmatched
    allowances for BSD-2-Clause, BSD-3-Clause, ISC in `deny.toml` lines 13–15).
    Not a failure; not changed.

### C9 — PASS (data volume); root total not comparable
Commands:
  nix develop -c sh -c 'du -sx -B1 /; echo "gnu -x exit=$?"'
  nix develop -c sh -c 'du -s -B1 /; echo "gnu exit=$?"'
  nix develop -c sh -c 'BLOCKSIZE=512 /usr/bin/du -sx /; echo "bsd -x exit=$?"'
  nix develop -c sh -c '/usr/bin/du -sx -k /System/Volumes/Data; echo "bsd data exit=$?"'
  nix develop -c sh -c 'ls -ld /System/Volumes/Data/Library; du -sx -B1 /System/Volumes/Data/Library; echo "exit=$?"'
  nix develop -c sh -c 'du -sx -B1 /Users; echo "users exit=$?"'
  # extra, outside the check (to confirm units and compare with the scanner):
  /usr/bin/du -sx -k /
  df -k / /System/Volumes/Data
  stat -f 'path=%N dev=%d ino=%i' / /System/Volumes/Data /Users /System/Volumes/Data/Users /nix /usr
  nix develop -c cargo build --release -p disk-cli
  ./target/release/disk-cli scan /        (human report, via nix develop -c)
  ./target/release/disk-cli scan /System/Volumes/Data
Output:
```text
du: fts_read failed: /System/Volumes/Data/Library: No such file or directory
gnu -x exit=1                      (no total printed)
du: fts_read failed: /System/Volumes/Data/Library: No such file or directory
gnu exit=1                         (no total printed)
972128572	/                      (BLOCKSIZE=512; bsd -x exit=1)
236996353	/System/Volumes/Data   (-k; bsd data exit=1)
drwxr-xr-x 68 root wheel 2176 Sep  3 21:01 /System/Volumes/Data/Library
13317009408	/System/Volumes/Data/Library   (exit=1)
185837166592	/Users                  (users exit=0)
486081994	/   (/usr/bin/du -sx -k /: unit check, same value as 972128572 × 512 B)
Filesystem     1024-blocks      Used Available Capacity
/dev/disk3s1s1   482797652  16227076 194190556  8%   /
/dev/disk3s5     482797652 245313420 194190556 56%   /System/Volumes/Data
/      dev=16777231 ino=2
/System/Volumes/Data  dev=16777231
/Users dev=16777231    /System/Volumes/Data/Users dev=16777231
/nix   dev=16777235
/usr   dev=16777231
scan /                 : allocated size 237.5 GiB (255072071680 bytes), 8 mount boundaries, 1 pseudo filesystems, 0 automounts
scan /System/Volumes/Data: allocated size 226.0 GiB (242690924544 bytes), 0 mount boundaries, 1 automounts
```
Facts:
  - GNU `du` (coreutils from the dev shell) aborts on both the `/` and the
    `/System/Volumes/Data` walk with `fts_read failed: /System/Volumes/Data/Library:
    No such file or directory`, and prints no total. Both exit 1.
  - `/System/Volumes/Data/Library` exists (`ls -ld`), and `du` on that path alone
    completes (13 317 009 408 B). The fts error only occurs when the path is reached
    from a parent walk. BSD `/usr/bin/du` walks the same tree without the fts error.
  - Data volume: BSD `du -sx` = 242 684 265 472 B; scanner = 242 690 924 544 B
    (difference 6.7 MB, about 0.003%). Agreement.
  - Root: BSD `du -sx /` = 497 729 828 864 B (486 081 994 KiB); scanner = 255 072 071 680 B.
    About 1.95× the scanner, and about 2× the data volume's `df` usage (245 313 420 KiB).
    Not comparable. The root, `/System/Volumes/Data`, `/Users` and `/usr` all report
    `st_dev` 16777231 (0x100000f), so `-x` cannot stop at the data volume and the data
    volume is counted again through the root tree. This is a hypothesis from the device
    equality, not a per-subtree measurement.
  - `/Users` BSD total: 185 837 166 592 B (the scanner's `/Users` was not measured separately).
Notes:
  - The check expects the root and data-volume commands to print a total. Only the BSD
    commands print one; the GNU commands print none.
  - The scenario ("every `du` on the data volume aborts at the same path") was not
    triggered: BSD `du` completes on the data volume. The `stat`/`mount` scenario
    commands were not run.
  - `du -sx /` is not a valid reference for the root total on this system (shared
    `st_dev` across the volume group). The scanner's root total (237.5 GiB) is therefore
    still unverified against an independent tool; the data-volume total is verified.
  - All commands were read-only. The release build of `disk-cli` was produced under `target/`.

## 2026-12-02 — `67c86cd` — macOS 26.6.2 (25G83), Mac15,12 (arm64)

Full queue re-run from `docs/pending-checks.md` at `67c86cd`. Code is unchanged
since `ce60065` (the diff between them is documentation only). C8 stays blocked:
no unresponsive network mount on this Mac. Every check was run in order and none
failed, so no scenario was triggered.

### C1 — PASS
Commands:
  nix develop -c scripts/check.sh   (exit 0)
Output:
  ==> cargo deny
  warning[license-not-encountered]: license was not encountered   (x3, BSD-2-Clause, BSD-3-Clause, ISC)
  advisories ok, bans ok, licenses ok, sources ok
  running 1 flake checks...
  all checks passed!
  All checks passed on Darwin arm64.
Facts:
  cargo fmt, clippy (host), cargo test --workspace, cargo deny, nix flake check: all pass.
Notes:
  The three `license-not-encountered` lines are the same warnings as before, not failures.

### C2 — PASS
Commands:
  nix develop -c cargo test --workspace -- --ignored --nocapture   (exit 0)
Output:
  skipping: set DISK_ANALYZER_DATALESS_FILE=<path> to run this manual test (testing.md §9)
  skipping: set DISK_ANALYZER_TCC_DIR=<path> to run this manual test (testing.md §9)
  test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out   (disk-platform-macos, tests/macos.rs)
Facts:
  Both fixture-gated tests skip with the expected message; no failures in any binary.
Notes:
  —

### C3 — PASS
Commands:
  nix develop -c cargo test -p disk-platform-macos -- --ignored --nocapture probe_firmlink_facts   (exit 0)
Output:
  /: st_dev=0x100000f st_ino=2 st_flags=0x100000
  /Users: st_dev=0x100000f st_ino=16875 st_flags=0x100000
  /System/Volumes/Data: st_dev=0x100000f st_ino=1152921500311879682 st_flags=0x100000
  /usr: st_dev=0x100000f st_ino=1152921500312571552 st_flags=0x88000
  /nix: st_dev=0x1000013 st_ino=2 st_flags=0x0
  "/" "apfs" token=MountToken(16777236) class=Regular
  "/System/Volumes/Data" "apfs" token=MountToken(16777236) class=Regular
  "/System/Volumes/Data/home" "autofs" token=MountToken(889192451) class=Automount
  "/nix" "apfs" token=MountToken(16777235) class=Regular
  (the probe prints 13 mount rows in total; the rows not shown are the other system volumes, all `apfs`/`Regular`)
Facts:
  - `st_dev` of `/usr`: 0x100000f (same as the group).
  - `st_dev` of `/nix`: 0x1000013 (differs from the group's 0x100000f).
  - mount token of `/nix`: 16777235 (same as 2026-12-01).
  - `/usr` shares the group's device; `/nix` does not.
Notes:
  `/usr` and `/nix` are reported by `stat -f %d` as 16777231 and 16777235 respectively.
  The table printed by the probe was trimmed to the rows that matter for the facts above.

### C4 — PASS
Commands:
  nix develop -c ./target/release/disk-cli scan /                     (exit 0)
  nix develop -c ./target/release/disk-cli scan / --tree --depth 1    (exit 0)
  nix develop -c ./target/release/disk-cli scan /System/Volumes/Data  (exit 0)
Output:
  scan /:
    allocated size: 236.4 GiB (253839360000 bytes) (lower bound)
    skipped:        8 mount boundaries, 1 pseudo filesystems, 0 automounts, 0 excluded
    errors:         11276 (permission_denied 266, io 1, broken_symlink 11009)
    completeness:   incomplete (totals are lower bounds)
  scan / --tree --depth 1:
    /  236.4 GiB+  735.7 GiB  ...
    Users/  172.2 GiB  625.5 GiB
    Applications/  22.2 GiB  24.4 GiB
    System/  18.8 GiB  24.6 GiB
    Library/  12.3 GiB+  16.1 GiB
    private/  5.6 GiB+  39.5 GiB
    opt/  4.1 GiB  3.9 GiB
    usr/  751.4 MiB  1.4 GiB
    ... nix/  0 B  0 B  0 files  0 dirs
  scan /System/Volumes/Data:
    allocated size: 224.8 GiB (241455632384 bytes) (lower bound)
    skipped:        0 mount boundaries, 0 pseudo filesystems, 1 automounts, 0 excluded
Facts:
  - `skipped:` on `scan /`: 8 mount boundaries, 1 pseudo filesystems, 0 automounts.
  - `Users/` and `Applications/` present with non-zero size; `/nix` 0 B (not entered).
  - `/System/Volumes/Data` does not appear as a depth-1 row.
  - root allocated 236.4 GiB > data volume 224.8 GiB; top-level rows sum to about 236 GiB.
  - data volume: `1 automounts`, no mount boundaries.
Notes:
  The totals differ slightly from 2026-12-02 at `ce60065` (root 237.4 GiB, data 225.9 GiB
  there); the structure checks are the same. The root scan also reports 11 009 broken
  symlinks, which the check does not cover.

### C5 — PASS (no collision seen; not a proof)
Commands:
  stat -f 'path=%N dev=%d ino=%i nlink=%l' /usr/bin/true /bin/ls "$HOME"
  comm -12 <(find /usr -type f -links +1 -exec stat -f '%i' {} + | sort -u) \
           <(find "$HOME" -type f -links +1 -exec stat -f '%i' {} + | sort -u) | head -20
  find /usr -type f -links +1 | wc -l ; find "$HOME" -type f -links +1 | wc -l
Output:
  path=/usr/bin/true dev=16777231 ino=1152921500312572976 nlink=1
  path=/bin/ls dev=16777231 ino=1152921500312571391 nlink=1
  path=/Users/miroslav dev=16777231 ino=264223 nlink=71
  (intersection: empty)
Facts:
  - intersection: empty.
  - multiply-linked candidates: /usr 4637; $HOME 21126.
Notes:
  An empty intersection does not prove that the inode spaces are separate (C5 says so).
  Each `stat` line shows `dev=16777231`, so the shared group device is confirmed again.

### C6 — PASS
Commands:
  mount | grep autofs                                                  (before)
  nix develop -c ./target/release/disk-cli scan /System/Volumes/Data   (exit 0)
  mount | grep autofs                                                  (after)
Output:
  before: map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
  after:  map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
  skipped:  0 mount boundaries, 0 pseudo filesystems, 1 automounts, 0 excluded
  elapsed:  11.488 s
Facts:
  The two `mount` outputs are identical. The scan reports the automount and does not trigger it.
Notes:
  `ls /net` and `ls /home` were not run. The scan took 11.5 s over about 1.4 M files,
  not a hang. "Finishes quickly" in the check is not a defined threshold.

### C7 — PASS
Commands:
  mkdir -p /private/tmp/da-root/da-mnt
  hdiutil create -size 20m -fs APFS -volname DA /private/tmp/disk-analyzer.dmg -quiet
  hdiutil attach /private/tmp/disk-analyzer.dmg -mountpoint /private/tmp/da-root/da-mnt -nobrowse -quiet
  printf 'marker' > /private/tmp/da-root/da-mnt/marker
  disk-cli scan /private/tmp/da-root                                  (default)
  disk-cli scan /private/tmp/da-root --tree --depth 3
  disk-cli scan /private/tmp/da-root --mounts cross-all --tree --depth 3
  disk-cli scan /private/tmp/da-root --mounts cross-all
  hdiutil detach /private/tmp/da-root/da-mnt -quiet ; rm -f /private/tmp/disk-analyzer.dmg ; rmdir …
Output:
  default:       skipped:  1 mount boundaries, 0 pseudo filesystems, 0 automounts, 0 excluded
                 /private/tmp/da-root  0 B  96 B  0 files  1 dirs
                   da-mnt/  0 B  0 B  0 files  0 dirs
  cross-all tree: da-mnt/  4.0 KiB  102 B  1 files  1 dirs
                   marker  4.0 KiB  6 B  1 files  0 dirs
  cross-all:     skipped:  0 mount boundaries, 0 pseudo filesystems, 0 automounts, 0 excluded
Facts:
  - default: `da-mnt` is an empty mount-point node, 1 mount boundary.
  - `--mounts cross-all`: `da-mnt` contains `marker` (6 B), 0 mount boundaries.
Notes:
  Detach succeeded; mount count for `da-mnt` afterwards is 0. The DMG and the temporary
  directories were removed. Nothing was left under /private/tmp.

### C8 — SKIP (blocked)
Commands: not run.
Notes:
  No unresponsive NFS/SMB mount on this Mac; the check cannot be run here.

### C9 — PASS (data volume); root total not comparable
Commands:
  nix develop -c sh -c 'du -sx -B1 /; echo "gnu -x exit=$?"'
  nix develop -c sh -c 'du -s -B1 /; echo "gnu exit=$?"'
  nix develop -c sh -c 'BLOCKSIZE=512 /usr/bin/du -sx /; echo "bsd -x exit=$?"'
  nix develop -c sh -c '/usr/bin/du -sx -k /System/Volumes/Data; echo "bsd data exit=$?"'
  nix develop -c sh -c 'ls -ld /System/Volumes/Data/Library; du -sx -B1 /System/Volumes/Data/Library; echo "exit=$?"'
  nix develop -c sh -c 'du -sx -B1 /Users; echo "users exit=$?"'
Output:
  gnu -x exit=1:   du: fts_read failed: /System/Volumes/Data/Library: No such file or directory   (no total)
  gnu exit=1:      du: fts_read failed: /System/Volumes/Data/Library: No such file or directory   (no total)
  bsd -x exit=1:   967333884  /   (BLOCKSIZE=512; permission_denied on /private/var/backups, /private/var/agentx)
  bsd data exit=1: 235790637  /System/Volumes/Data   (KiB; permission_denied on /private/var/agentx, .DocumentRevisions-V100)
  Library: ls -ld ok; du -sx -B1 = 13313835008; exit=1 (permission_denied on Caches/com.apple.* only)
  /Users: 185044885504; exit=0
Facts:
  - GNU `du` (with or without `-x`) aborts at `/System/Volumes/Data/Library` and prints no total.
  - Data volume, BSD `du -sx`: 235 790 637 KiB = 241 450 892 288 B; scanner allocated 241 455 632 384 B.
    Difference 4 740 096 B (about 0.002%): agreement within the documented deviations.
  - Root, BSD `du -sx /`: 967 333 884 × 512 = 495 274 948 608 B; scanner 253 839 360 000 B allocated.
    Not comparable (shared `st_dev`), as before.
  - `/Users`, BSD `du`: 185 044 885 504 B (about 172.3 GiB); scanner `Users/` shows 172.2 GiB (display rounding).
Notes:
  The BSD `du` runs exit 1 only because of permission-denied entries; they still print a total.
  The check's expected exit codes do not account for this. The `stat`/`mount` scenario was not
  triggered (BSD `du` completes on the data volume, the GNU failure occurs only in the full walk).
  All commands were read-only.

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
