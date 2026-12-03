# Architecture Decision Records

One file per significant decision: `NNNN-short-title.md`. A decision is changed by a new ADR that supersedes the old one. The Decision section of an accepted ADR is not rewritten; facts that arrive later are added as dated `Amendment` notes at the end, and the Status line may carry a short qualifier. A `proposed` ADR binds nobody: agents do not build on it unless a card says so. ADRs accepted from now on record who decided (`Decided by`).

Status values: `proposed` → `accepted` | `rejected` | `superseded by NNNN`.

## Index

"Leaning" is a starting hypothesis to be confirmed or rejected by evidence, not a decision.

| # | Decision | Needed by | Leaning / notes |
|---|---|---|---|
| 0001 | Project license | M0 | **Accepted:** `MIT OR Apache-2.0` ([0001](0001-license.md)). |
| 0002 | Scan concurrency model | M1 | **Accepted:** dedicated rayon pool, task per directory ([0002](0002-scan-concurrency.md)). |
| 0003 | Mount and filesystem boundary detection | M1 | **Accepted** (Linux part implemented and oracle-checked since M1; macOS amendment accepted by the developer 2026-12-01; macOS frozen, ADR-0016): `statx` mount id + mountinfo ([0003](0003-mount-boundaries.md)). |
| 0004 | Name and path representation | M1 | **Accepted:** `OsString` at edges, encoded-bytes arena inside ([0004](0004-names-and-paths.md)). |
| 0005 | Snapshot layout and metric semantics | M2 | **Accepted:** compact preorder `Snapshot` in `disk-core`, 56-byte record, dir own size counted, own sizes derived ([0005](0005-snapshot-layout.md)). |
| 0006 | Hard-link attribution | M1 | **Accepted:** smallest path canonical, finalize-time dedup in M1 ([0006](0006-hard-link-attribution.md)). |
| 0007 | Age model | M2 | **Accepted:** mtime, 9 fixed buckets + unknown, additive `AgeHist` with exact weighted sum ([0007](0007-age-model.md)). |
| 0008 | GUI framework | M0 | **Accepted:** egui/eframe; Slint runner-up ([0008](0008-gui-framework.md)). Real-hardware run on a Linux desktop is gate G4; the Mac run is suspended (ADR-0016). |
| 0009 | Trash backend | M5 | **Accepted (Linux), proposed (macOS):** in-house freedesktop (rename only, never copy); `NSFileManager` via `objc2`; the macOS part is deferred, ADR-0016 ([0009](0009-trash-backend.md)). |
| 0010 | Safe recursive removal | M5 | **Accepted:** one `rustix` implementation in `disk-platform-unix`, `O_NOFOLLOW` anchored walk, `st_dev` fence, stop at first failure ([0010](0010-safe-removal.md)). |
| 0011 | Managed region detection | M5 | **Accepted:** data in `disk-core`, built-in sets per platform, user additions ([0011](0011-managed-regions.md)). |
| 0012 | Persistence format | M8 | **Accepted:** `disk-persist`, header + zstd(postcard DTO), validated load; JSON/CSV export ([0012](0012-persistence-format.md)). |
| 0013 | Catalog rule format | M7 | **Accepted:** TOML rules in `disk-catalog`, snapshot-only matching, argv hand-off without shell ([0013](0013-catalog-rule-format.md)). |
| 0014 | macOS directory enumeration | M1 | **Proposed:** `readdir` + `fstatat`; `getattrlistbulk` only if the Mac benchmark fails PERF-001; deferred, ADR-0016 ([0014](0014-macos-enumeration.md)). |
| 0016 | Linux-first MVP; macOS suspended | M4+ | **Accepted:** macOS frozen (compile-only), no destructive path on macOS, MVP = M4 + Nix package ([0016](0016-linux-first-mvp.md)). |
| 0015 | Application layer and GUI wiring | M4 | **Accepted:** `App` on the UI thread, `handle`/`poll`, threads + mpsc + waker, path-keyed selection, injected `Platform` ([0015](0015-app-architecture.md)). |

## Template

```markdown
# NNNN — Title

- Status: proposed
- Decided by: - (set when accepted: who and when)
- Date: YYYY-MM-DD
- Requirements: SCAN-014, ...
- Supersedes / superseded by: -

## Context
What forces the decision. Facts only; mark unverified claims.

## Options
| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|

## Decision
What we do and why.

## Consequences
What becomes easier, what becomes harder, what must be tested.

## Verification
How the decision was checked (experiments, fixtures, benchmarks, sources).
```
