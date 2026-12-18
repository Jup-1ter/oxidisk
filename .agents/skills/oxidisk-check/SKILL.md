---
name: Oxidisk Check
description: Run this repository's checks in the pinned Nix dev shell and read the verdict from the script's own last line. Use before committing, or when asked whether the project is green.
---

# Oxidisk Check

`AGENTS.md` holds the project rules; this skill only turns them into a repeatable
check workflow. Do not weaken lints, skip checks or switch toolchains to make a
run pass.

## Workflow

1. Pick the scope:
   - Every commit: `nix develop -c scripts/check.sh --quick` (fmt, clippy for the
     host and for the darwin cross-target, tests, doc checks).
   - The last commit of a milestone: `nix develop -c scripts/check.sh` (adds
     `cargo deny` and `nix flake check`).
2. Run the command to completion. Long runs go to the background; never poll with
   `while pgrep -f …` loops, the loop matches itself.
3. Read the verdict from the script's own last line: `All checks passed`, or the
   error it prints. Do not infer success from a wrapper's exit status.
4. On failure, fix the cause inside the task's scope. Do not suppress a lint
   without `#[expect(<lint>, reason = "…")]` and a concrete reason.
5. A red check is never committed. If a step fails three times the same way, stop
   and report the output instead of trying variations.

## Toolchain rules

- The toolchain is pinned by the repository. Never use `rustup`, `cargo install`
  or `nix profile`.
- For a one-off tool use `nix shell nixpkgs#<pkg> -c <cmd>`.
- Changes that touch scanning, the snapshot or the treemap layout also need
  `cargo bench -p <crate>`; record the number and `/proc/loadavg` next to the
  previous one in `docs/measurements.md`.

## Report

End with the exact command that ran and its verdict line, for example:

```text
nix develop -c scripts/check.sh --quick
All checks passed
```