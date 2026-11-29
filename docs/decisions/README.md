# Architecture Decision Records

One file per significant decision: `NNNN-short-title.md`. A decision is changed by a new ADR that supersedes the old one; accepted ADRs are not rewritten.

Status values: `proposed` → `accepted` | `rejected` | `superseded by NNNN`.

## Index

"Leaning" is a starting hypothesis to be confirmed or rejected by evidence, not a decision.

| # | Decision | Needed by | Leaning / notes |
|---|---|---|---|
| 0001 | Project license | M0 | Open source, not yet chosen. Constrains GUI framework and dependencies (LIC-003). |
| 0002 | Scan concurrency model | M1 | OS threads / rayon over a directory queue; no async runtime needed. |
| 0003 | Mount and filesystem boundary detection | M1 | `statx` mount id (kernel ≥ 5.8) + mountinfo; verify Btrfs subvolumes and bind mounts with fixtures. |
| 0004 | Name and path representation | M1 | `OsString`/`PathBuf` at API edges; byte arena in the snapshot. |
| 0005 | Snapshot layout and metric semantics | M2 | Preorder arena (architecture §4); decide directory own sizes, `self` vs `total`, counter widths. |
| 0006 | Hard-link attribution | M1 | Smallest path as canonical, finalize-time dedup. Alternatives: proportional sharing, first-seen. |
| 0007 | Age model | M2 | Fixed-bucket histogram per directory; mtime default. |
| 0008 | GUI framework | M0 | Decided by spike (architecture §10). |
| 0009 | Trash backend | M5 | In-house freedesktop implementation vs crate; per-path probe either way. |
| 0010 | Safe recursive removal | M5 | Directory-relative operations; must also satisfy "do not cross mounts". |
| 0011 | Managed region detection | M5 | Built-in prefixes first; data-driven later. |
| 0012 | Persistence format | M8 | Versioned; decide after the snapshot layout is stable. |
| 0013 | Catalog rule format | M7 | Declarative text format; matching on snapshot only. |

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
