# Architecture Decision Records

One file per significant decision: `NNNN-short-title.md`. A decision is changed by a new ADR that supersedes the old one; accepted ADRs are not rewritten.

Status values: `proposed` → `accepted` | `rejected` | `superseded by NNNN`.

## Index

"Leaning" is a starting hypothesis to be confirmed or rejected by evidence, not a decision.

| # | Decision | Needed by | Leaning / notes |
|---|---|---|---|
| 0001 | Project license | M0 | **Accepted:** `MIT OR Apache-2.0` ([0001](0001-license.md)). |
| 0002 | Scan concurrency model | M1 | **Accepted:** dedicated rayon pool, task per directory ([0002](0002-scan-concurrency.md)). |
| 0003 | Mount and filesystem boundary detection | M1 | Linux: `statx` mount id (kernel ≥ 5.8) + mountinfo; verify Btrfs subvolumes and bind mounts. macOS: `st_dev` + `getfsstat`, firmlinks, autofs; verify on the Mac. |
| 0004 | Name and path representation | M1 | **Accepted:** `OsString` at edges, encoded-bytes arena inside ([0004](0004-names-and-paths.md)). |
| 0005 | Snapshot layout and metric semantics | M2 | Preorder arena (architecture §4); decide directory own sizes, `self` vs `total`, counter widths. |
| 0006 | Hard-link attribution | M1 | **Accepted:** smallest path canonical, finalize-time dedup in M1 ([0006](0006-hard-link-attribution.md)). |
| 0007 | Age model | M2 | Fixed-bucket histogram per directory; mtime default. |
| 0008 | GUI framework | M0 | **Proposed:** egui/eframe; Slint runner-up ([0008](0008-gui-framework.md)). Needs developer runs on Linux desktop and Mac. |
| 0009 | Trash backend | M5 | Linux: in-house freedesktop vs crate. macOS: system API via `objc2`, never Finder scripting. Per-path probe either way. |
| 0010 | Safe recursive removal | M5 | Directory-relative POSIX operations shared by Linux and macOS; must also satisfy "do not cross mounts". |
| 0011 | Managed region detection | M5 | Built-in prefixes per platform first (incl. SIP paths, Homebrew prefix); data-driven later. |
| 0012 | Persistence format | M8 | Versioned; decide after the snapshot layout is stable. |
| 0013 | Catalog rule format | M7 | Declarative text format; matching on snapshot only. |
| 0014 | macOS directory enumeration | M1 | `readdir` + `fstatat` first; `getattrlistbulk` if benchmarks justify it. |

## Template

```markdown
# NNNN — Title

- Status: proposed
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
