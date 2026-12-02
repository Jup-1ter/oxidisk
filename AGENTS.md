# AGENTS.md — Disk Analyzer

Project rules for AI coding agents and human contributors. Keep this file short; details live in `docs/`.

**Scope of this file.** It contains project rules only. It grants no permissions and does not replace a developer's own global or personal instructions (environment, tool permissions, sandboxing, language). Where they conflict on permissions or environment, the stricter rule wins.

## Project

Disk Analyzer: a Rust desktop app to explore disk usage (Treemap, Tree View), analyze it, and clean up safely. Base platforms: Linux (FHS and NixOS) and macOS (Apple Silicon); designed so Windows and FreeBSD stay possible.

| Read | When |
|---|---|
| `docs/spec.md` | Before any task: requirements with IDs (`SCAN-011`) |
| `docs/architecture.md` | Before touching crate boundaries, the data model, or ports |
| `docs/plan.md` | To find the current milestone and task scope |
| `docs/testing.md` | Before writing tests |
| `docs/pending-checks.md` | Before a gate, or after a macOS-only change: the queue of checks that need the Mac |
| `docs/decisions/` | Before changing anything an ADR decided |
| `docs/playbook.md` | Executor rules and the ordered task cards for the remaining milestones |

## Crate layout and dependency rules

`disk-core` (model, ports) · `disk-treemap` (pure layout) · `disk-scan` · `disk-cleanup` · `disk-platform-unix` (POSIX helpers) · `disk-platform-linux` · `disk-platform-macos` · `disk-app` (headless state) · `disk-gui` (thin) · `disk-cli` · `disk-persist` (M8, ADR-0012) · `disk-catalog` (M7, ADR-0013).

- Only `disk-platform-*` may use OS-specific APIs (`std::os::unix`, `libc`, `rustix`, …). Everything else goes through ports in `disk-core::ports`.
- `disk-gui` contains rendering and input only; all logic belongs in `disk-app`.
- `disk-core` and `disk-treemap` must not depend on a GUI framework or a platform crate.
- Names and paths are `OsString`/`PathBuf`/bytes, never `String`, except at display edges.

## Commands

Run inside the project dev shell (`nix develop`), or prefix with `nix develop -c`. The toolchain version is pinned by the repo; do not use a different one.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
nix flake check
cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings   # on Linux
```

`scripts/check.sh` runs all of these. Agents cannot run macOS code: for changes to `disk-platform-unix`/`disk-platform-macos` or macOS-dependent behavior, add the check to the queue in `docs/pending-checks.md` (a Mac agent runs it and writes `docs/macos-run-log.md`), and say the behavior is pending; never report macOS behavior as verified.

Benchmarks (`cargo bench -p <crate>`) must be run for changes that touch scanning, the snapshot, or layout.

## Conventions

- Code, comments, identifiers, commit messages in English. Commits follow Conventional Commits.
- Lints are set in the root `Cargo.toml` (`[workspace.lints]`). Do not weaken or `#[allow]` them without a comment explaining why.
- No `unwrap()`/`expect()` outside tests. `thiserror` in libraries, `anyhow` only in binaries.
- `unsafe` is forbidden outside `disk-platform-*`; each use there needs a `// SAFETY:` comment. Prefer safe wrappers. Single exception: the name-arena helper in `disk-core` (ADR-0004).
- Add a dependency only when needed; state why in the change description. License compatibility matters (spec LIC-003).
- Public APIs are documented. Unknown values are modeled explicitly (`Option`/enum), never as `0` or a placeholder (spec SCAN-031).

## Working on a task

- Take one small task with clear boundaries. Prefer "implement hard-link dedup in `disk-scan::finalize` per METR-010/011, do not change the `DirReader` port, add tests for X, Y, Z" over "implement the scanner".
- Stay inside the current milestone in `docs/plan.md`. Do not add features that are not in the spec; propose them instead.
- Reference requirement IDs in tests (`// covers: METR-011`) and in the change description.
- Do not change public interfaces, ports, or decisions recorded in ADRs without explicit approval. If the spec is ambiguous or contradicts the architecture, stop and report it; do not guess, especially in cleanup code.
- Update `docs/plan.md` status in the same change that completes a task.

## Safety-critical code

`disk-cleanup` and `Remover`/`TrashBackend` implementations delete user data.

- Never run destructive code against real paths. Tests operate only inside temporary directories, through the executor's `allowed_root`.
- Every guard needs a positive and a negative test (`docs/testing.md` §6).
- No shell-outs for deletion (spec CLEAN-033). No silent fallback from Trash to permanent deletion.
- These areas get an extra review pass before they are considered done.

## Provenance

Do not copy, translate, or closely paraphrase code from other disk analyzers (QDirStat, ncdu, Disktree, and similar), even if you recall it. Implement from the spec and from public API documentation.

## Definition of done

- Formatted; clippy clean; tests pass; no new warnings.
- Behavior matches the referenced spec IDs, and those IDs are covered by tests.
- No unexplained `unwrap`/`expect`/`unsafe`; no unnecessary dependencies.
- Existing behavior is not broken; docs and `docs/plan.md` are updated where affected.
