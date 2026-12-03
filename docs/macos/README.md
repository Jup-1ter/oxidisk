# macOS (suspended)

Development for macOS is paused (ADR-0016, 2026-12-03) so that a Linux MVP can ship first. Nothing here is a task for the coordinator until the developer says "resume macOS".

## What exists

| File | Content |
|---|---|
| [pending-checks.md](pending-checks.md) | The queue of manual Mac checks (C1…C12) and the Linux ↔ Mac-agent protocol; frozen as of 2026-12-02 |
| [run-log.md](run-log.md) | Append-only results of the Mac runs up to 2026-12-02 (macOS 26, Apple Silicon) |
| [verification.md](verification.md) | The manual verification procedure that used to be `testing.md` §9 |

Code that stays: `crates/disk-platform-macos`, the macOS parts of `disk-platform-unix`, `disk-app` and `disk-gui` (package indicator, Full Disk Access notice, menu). It must keep compiling: `scripts/check.sh` runs `cargo clippy --target aarch64-apple-darwin`. It has **not** been verified past the Mac runs recorded in the log.

## Rules while suspended

- No macOS features, tests, cards or verification steps; no macOS behavior is ever reported as verified.
- A port change in `disk-core` may force a minimal change in `disk-platform-macos` to keep it compiling. Nothing more.
- No destructive code path may be reachable in a macOS build: the macOS composition root provides no `Remover` and no trash backend. Cleanup (M5) is Linux only.
- Deferred and not scheduled: MAC-001…008 (spec §3.1), the macOS trash backend (ADR-0009), the macOS volume identity for `FileId` (ADR-0005 item 10), macOS managed regions (ADR-0011), macOS enumeration performance (ADR-0014), the `.app` bundle (M9).

## How to resume

1. The developer decides and records it in a new ADR that supersedes ADR-0016.
2. Add macOS cards to `docs/tasks.md`: at least the `FileId` volume identity (`statfs` fsid) before any macOS `Remover`, the trash backend, managed regions, and a re-run of C1…C12 on the current `main`.
3. Move the manual steps back into one place (they are duplicated between `verification.md` and `pending-checks.md`: C11 and C12 repeat §9.3 and §9.4) and restore the `[m]`-style distinction between "implemented" and "verified on a Mac" in `docs/plan.md`.
4. Re-verify every macOS fact in the ADRs before relying on it: they were recalled from memory unless marked as verified.
