# 0001 — Project license

- Status: accepted
- Date: 2026-11-29
- Requirements: LIC-001, LIC-003
- Supersedes / superseded by: -

## Context

The project is open source (LIC-001). The license constrains which dependencies and which GUI framework may be used (LIC-003), so it must be fixed before ADR-0008.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| `MIT OR Apache-2.0` | Rust ecosystem default; compatible with nearly all crates; Apache-2.0 adds a patent grant | Allows closed derivatives | Low while there is one author; grows with each contributor |
| `GPL-3.0-or-later` | Derivatives stay open; compatible with GPL-licensed frameworks | Excludes some dependencies; less common in Rust | Same |
| `MPL-2.0` | File-level copyleft | Less familiar; mixed obligations | Same |

## Decision

`MIT OR Apache-2.0`, chosen by the project owner. SPDX expression: `MIT OR Apache-2.0`.

## Consequences

- Workspace `Cargo.toml` sets `license = "MIT OR Apache-2.0"`; `LICENSE-MIT` and `LICENSE-APACHE` are added with the workspace.
- Dependencies must be compatible with distribution under both licenses: permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode) are allowed; copyleft dependencies need an ADR. Enforced by `cargo-deny` (`deny.toml`).
- GUI framework (ADR-0008): Slint's licensing (GPL, royalty-free, commercial) must be checked against this choice during the spike. Unverified at the time of writing.

## Verification

Owner decision; no technical verification needed. The dependency check is verified once `cargo-deny` runs in `scripts/check.sh`.
