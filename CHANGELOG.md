# Changelog

## 0.1.0 — 2026-12-18

First release. Linux only.

- Parallel scanner with hard-link attribution, mount policy and completeness reporting.
- Treemap and Tree View with shared selection, search, filters, details, statistics and catalog.
- Mark-and-review cleanup (Move to Trash, permanent delete) with guards, identity re-check and partial rescan.
- Marking several items at once (`Space`, selection bar, context menu).
- Marks are reconciled with every new scan and never silently move to another entry.
- Saved scans in the `.oxscn` format, CSV and JSON export, snapshot comparison.
- The snapshot stores a file identity for every entry, so any item can be re-verified before removal.
- Renamed from "Disk Analyzer": binary, package and settings directory are `oxidisk`.
