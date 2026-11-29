# 0004 — Name and path representation

- Status: accepted
- Date: 2026-11-29
- Requirements: PLAT-003, FIND-001, MEM-001
- Supersedes / superseded by: -

## Context

Linux file names are arbitrary bytes except `/` and NUL; they need not be UTF-8. macOS (APFS) names are UTF-8 but may be in any Unicode normalization form. A 1M-node snapshot must stay within ~150 MB (MEM-001), so per-node `OsString` allocations are too expensive.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| `OsString` at API edges, raw bytes in an arena inside the snapshot | Lossless; one allocation for all names; portable through `OsStr` conversion at the edge | Byte ↔ `OsStr` conversion is platform-specific | Medium (snapshot format) |
| `String` everywhere (lossy) | Simple | Loses non-UTF-8 names; cannot address such files for deletion | High |
| `OsString` per node | Simple | ~24 bytes + heap per node | Medium |

## Decision

- Ports and public APIs use `OsString`/`OsStr`/`PathBuf`/`Path`.
- Inside scanner results and the snapshot, names are stored as bytes in a single arena (`Vec<u8>`, `(offset, len)` per node). The arena stores the output of `OsStr::as_encoded_bytes()`. Reading a name back as `&OsStr` goes through one audited helper in `disk-core` that calls `OsStr::from_encoded_bytes_unchecked`. This is sound because every arena slice is a whole name that came from `as_encoded_bytes` in the same process. Safe alternatives either use `std::os::unix::ffi::OsStrExt` (a Unix-ism in `disk-core`, PLAT-002) or rely on an unstable API (`OsStr::slice_encoded_bytes`).
- Display converts with `to_string_lossy` and sets an indicator when the name was not valid UTF-8 (PLAT-003).
- Search normalizes both pattern and names to NFC and case-folds for comparison only (FIND-001); stored bytes are never changed.

## Consequences

- Exception to "no `unsafe` outside platform crates" for one function in `disk-core` (`names::os_str_from_arena`). Alternative without `unsafe`: store names only for the current platform via `std::os::unix::ffi::OsStrExt`, which would put a Unix-ism into `disk-core` (PLAT-002). The exception is the cheaper violation; it is reviewed like platform `unsafe`. AGENTS.md is updated accordingly.
- Path reconstruction walks the parent chain; paths are built on demand, not stored.
- Persisted snapshots (ADR-0012) must record the platform encoding, because encoded bytes are only meaningful on the platform that produced them.

## Verification

Unit tests round-trip non-UTF-8 names on Linux and decomposed/precomposed Unicode names on both platforms.
