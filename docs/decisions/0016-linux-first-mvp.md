# 0016 — Linux-first MVP; macOS suspended

- Status: accepted
- Decided by: developer (request of 2026-12-03)
- Date: 2026-12-03
- Requirements: PLAT-001 (amended), PLAT-006, MAC-001…008 (deferred)
- Supersedes / superseded by: amends spec PLAT-001; supersedes no ADR

## Context

PLAT-001 made Linux and macOS equal base platforms: every milestone exit had to pass on both. Without CI that meant manual runs on a Mac, a Mac-agent protocol, a check queue and a run log (`docs/macos/`), and the Linux work stopped at each gate to wait for them. M1–M4 were implemented that way; M4 is complete on Linux and its macOS checks (C10–C12) were still pending on 2026-12-02. M5 deletes user data, and the review of 2026-12-02 found that `FileId.volume` as `st_dev` does not identify the volume on macOS (ADR-0005 item 10). The developer wants a Linux MVP first.

## Options

| Option | Pros | Cons | Cost of changing later |
|---|---|---|---|
| A. Keep two base platforms | Both platforms stay verified | Every gate waits for the Mac; the MVP slips | none |
| B. Suspend macOS work, keep the code compiling | The MVP is not gated by the Mac; macOS code does not rot silently | macOS behavior drifts from what was verified; some design choices are made Linux-first | Low: resume by ADR, re-run C1…C12 |
| C. Remove macOS code | Smallest tree | Throws away verified work; PLAT-005-style portability is lost | High |

## Decision

Option B.

1. **Target.** Linux (FHS and NixOS) is the only platform whose exit criteria are verified. The MVP (release 0.1) is M4 closed on Linux plus the Nix package and desktop entry (T9.1); M5 follows as 0.2.
2. **Frozen, not removed.** `disk-platform-macos` and the macOS parts of the other crates stay. They must keep compiling: the darwin cross clippy in `scripts/check.sh` stays on. No macOS features, tests, cards or verification steps are added; no macOS behavior is reported as verified.
3. **No destructive path on macOS.** The macOS composition root provides no `Remover` and no trash backend; the cleanup UI is hidden there (PLAT-004). This is what makes it safe to build M5 without the macOS volume identity.
4. **Layers stay portable.** PLAT-002 still holds: ports are not shaped around Linux-only facts. Where a Linux-only choice is made, the card says so.
5. **Spec.** PLAT-001 is amended to say this; spec §3.1 (MAC-001…008) is deferred and not scheduled by any milestone.
6. **Deferred items:** the macOS trash backend (ADR-0009), macOS volume identity for `FileId` (ADR-0005 item 10), macOS managed regions (ADR-0011), macOS enumeration performance (ADR-0014), the `.app` bundle (M9).
7. **Resume** by a new ADR that supersedes this one; the procedure is in `docs/macos/README.md`.

## Consequences

- Linux work no longer stops at gates for Mac runs; gates that remain are G3, G4 (Linux hardware), G5 (`docs/coordinator.md` §6).
- Risk: macOS code that compiles but is wrong. Mitigated by point 3 for deletion; for the rest it is accepted until resume. The cross clippy catches API and `cfg` breakage, not behavior.
- Historical verification material moved to `docs/macos/`; the manual-check text left `docs/testing.md` §9.

## Verification

Nothing to measure. `scripts/check.sh` must stay green including the darwin cross clippy; `scripts/check-docs.sh` keeps the links inside `docs/macos/` from breaking.
