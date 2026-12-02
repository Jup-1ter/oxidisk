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
