# 0006 — Hard-link attribution

- Status: accepted
- Date: 2026-11-29
- Requirements: METR-010, METR-011, METR-012, SCAN-013
- Supersedes / superseded by: -

## Context

A file with several names (hard links) must be counted once (METR-010), and which name carries the size must not depend on thread scheduling (METR-011). The oracle `du` counts the first name it meets, which depends on its traversal order; our totals must match `du` totals, not its per-directory attribution.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| Canonical = lexicographically smallest path; others secondary (size 0) | Deterministic; totals equal `du`; simple | Per-directory numbers can differ from `du`'s attribution | Low (finalize only) |
| Proportional sharing (size / names) | Fair per directory | Fractional bytes; totals need care; surprising for deletion estimates | Low |
| First seen | Matches `du` single-threaded | Non-deterministic in a parallel scan | Low |

## Decision

Canonical name = smallest path, compared component by component as raw bytes from the scan root. Deduplication is a post-scan pass in `finalize`:

1. During the scan, every non-directory entry with `link_count > 1` and a known `file_id` is recorded in a side list `(file_id, node)`.
2. After the scan, the list is sorted by `(file_id, path)`; the first node per `file_id` is canonical, the rest get the `HARDLINK_SECONDARY` flag and contribute 0 bytes (still 1 name) to aggregates.
3. If `link_count` is larger than the number of names found, every name of that identity gets the `EXTERNAL_LINKS` flag (METR-012).
4. Aggregation runs after deduplication.

Entries with `link_count > 1` but unknown `file_id` are counted normally and produce a warning (cannot deduplicate).

## Consequences

- Moved forward from M2 to M1, because the M1 exit criterion (totals equal `du`) needs it. M2 keeps the external-link metrics and the compact snapshot.
- Deleting a canonical name changes attribution; partial rescans handle that (architecture §4.4).
- Path comparison during finalize costs O(k log k · depth) for k hard-linked names, negligible except on `/nix/store`-like trees; measured in M1 benchmarks.

## Verification

Fake-FS tests with links inside the tree, across directories and partly outside; property test: totals identical for any traversal order. Oracle tests against `du` on real fixtures.
