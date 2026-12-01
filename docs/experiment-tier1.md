# Experiment log — `exp/tier1` (playbook T1.x, M2)

Maintained by the executing agent for the later full verification of this
experiment. It records decisions, deviations from the literal card text and
what is still unverified. Requirement IDs refer to [spec.md](spec.md).

- Branch: `exp/tier1`, based on `main` at `a0f0333` (2026-11-29).
- Executor: DeepSeek V4.1 Flash Free, Linux x86_64 sandbox, 2026-12-01.
- Nothing here is a substitute for the manual macOS run; no macOS behaviour is
  marked verified.

## Decisions and deviations

| Date | Card | Decision | Why |
|---|---|---|---|
| 2026-12-01 | T1.1 | `ScanSummary::elapsed` is taken in `scan` right after `finalize` returns; `finalize` no longer receives a duration. | Card text. The CLI already read `summary.elapsed`, so no CLI change was needed (card assumed a wall clock in `disk-cli`). |
| 2026-12-01 | T1.2 | JSON is serialized to memory before stdout is written; `ErrorKind::BrokenPipe` → exit 0, no stderr. | Keeps serializer errors distinct from I/O errors, so only real pipes are silenced. |
| 2026-12-01 | T1.3 | No `du_args()` per OS. | `testing.md` §3 mandates GNU coreutils `du` from the dev shell on both platforms; the flake dev shell provides it. The tests skip if `du` is not GNU. |
| 2026-12-01 | T1.3 | macOS oracle compiles; non-UTF-8 name, FIFO (`rustix` has no `mknodat` on apple) and SIGINT test (`/proc`) are `cfg(target_os = "linux")`. | `testing.md` §3: those cases are Linux-only/APFS-incompatible. |
| 2026-12-01 | G2 | Developer item 1 accepted; macOS runs (item 2/§9 checks) deferred; **ADR-0003 amendment accepted**; `plan.md` macOS-check line deferred with item 2. | Developer instruction 2026-12-01. Work continues per playbook §4 ("may continue while waiting"). |

## Gate G2 status

- Linux side: `scripts/check.sh --quick` green, `cargo deny check` green,
  cross clippy for `aarch64-apple-darwin` green at commit `65d8bc9`.
- Mac side: **pending** (deferred by the developer). Checklist:
  1. `nix develop -c scripts/check.sh` (full, includes `nix flake check`).
  2. `nix develop -c cargo test --workspace -- --ignored`.
  3. `nix develop -c cargo test -p disk-cli` (testing.md §9.2 oracle).
  4. testing.md §9.1 manual items (firmlink probe, TCC, dataless, scan `/`,
     automount, disk image, hung mounts).
  5. PERF-001 vs `du -s` on a warm home directory (ADR-0014).
  6. Record `macOS check:` in `plan.md` and the ADR-0003 verification result.

## Card log

| Card | Commit | Result |
|---|---|---|
| T1.1 | `a86507d` | elapsed covers finalize; `disk-scan` 50 tests green. |
| T1.2 | `94c8432` | closed stdout exits 0 silently; `disk-cli` 18 tests green. |
| T1.3 | `65d8bc9` | macOS reader wired; oracle compiles cross-target; macOS run pending. |
| T1.4 | same docs commit as the G2 record | reminder added to `plan.md` open items; default unchanged. |

## Full-verification checklist

- [ ] `git log main..exp/tier1` matches the card order, one commit per card
      (plus docs/gate commits).
- [ ] Each commit's `scripts/check.sh --quick` is green (logs in the report).
- [ ] Milestone exit: full `scripts/check.sh` on Linux.
- [ ] macOS run (G2 checklist above) and `macOS check:` lines in `plan.md`.
- [ ] `docs/plan.md` status matches the actual state.
