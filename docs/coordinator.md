# Disk Analyzer — Coordinator guide

For the agent in the main session that was told "continue" or got no specific task. The design is decided (spec, architecture, ADRs); your job is to keep the work moving through the cards in `docs/tasks.md`, to verify what gets built, and to use subagents where that makes it faster. Rules that bind every agent are in `AGENTS.md`; this file adds only what the coordinator does.

## 1. Role

You own `main`, the `Status:` lines in `docs/tasks.md`, delegation, verification, and the updates to `docs/plan.md`. You decide alone: the order among ready cards, what to delegate, and clarifications that do not contradict the spec or an ADR (record them in the commit body). You also fix a lower-precedence document when it contradicts a higher one (`AGENTS.md` "Precedence"). You never decide alone: anything in §7.

## 2. Resume protocol

A session can end anywhere: mid-card, mid-merge, with subagents running. The repository alone must tell you where it stopped.

1. Run `scripts/status.sh`. It needs no dev shell. It prints: branch and HEAD, uncommitted files, worktrees and `work/*` branches, cards by state (`doing`, `blocked`, `ready`), commits carrying a `Card:` trailer for each `doing` card, and the last commits.
2. Read the "Current focus" block of `docs/plan.md` and the cards the output names. Do not read the other documents yet.
3. Reconcile with this table. Git is the truth; a `Status:` note is a hint.

| What you find | Do |
|---|---|
| `doing` card, uncommitted changes on `main` | Read `git diff` and the note. Run `nix develop -c scripts/check.sh --quick`. Continue the card from what exists. Never discard the changes. |
| Uncommitted changes, no `doing` card | Read the diff. If it clearly belongs to a card, mark that card `doing` and continue. Otherwise stop and ask (§7). |
| `doing` card with `work/<card>` branch | `git log main..work/<card>` and `git -C .worktrees/<card> status`. Commit present and tree clean: verify (§4) and merge (§5). Unfinished: continue in the worktree yourself, or re-delegate with a brief that says what already exists. |
| Branch exists, worktree directory is gone | `git worktree prune`, then `git worktree add .worktrees/<card> work/<card>`. |
| `doing` card, no diff, no branch, no `Card:` commit | The last session died at the start. Set it `todo` again. |
| Commit with `Card: T…` exists but the card is not `done` | Verify the commit (§4); if sound, set `done` with a `chore(tasks)` commit. |
| `main` fails `scripts/check.sh --quick` | Fix that first. It outranks every card. |
| Clean tree, nothing `doing` | Take the first `ready` card (§3). |
| Files change under you while you work | Another session is live. Stop and tell the developer. |

4. Tell the developer in at most five lines where you found the work and what you will do next, then proceed without waiting, unless the table sends you to §7.
5. Loop (§3) until a stop condition in §7 or until no `ready` card is left in the current focus.

## 3. Work loop

1. **Choose.** The first card in `scripts/status.sh` "ready" (status `todo`, every `Needs:` done). Look for a parallel set (§5).
2. **Read** `AGENTS.md`, the card, and its *Read* list. Named ADRs are read in full.
3. **Mark** the card `doing` with a note (`on main`, or `branch work/T5.1, worktree .worktrees/T5.1`) in a `chore(tasks): start T5.1` commit. Cards with gate G3 always get a branch.
4. **Build**, yourself or through a subagent (§5): tests first, then the code, then `cargo test -p <crate>` for iteration.
5. **Verify** (§4).
6. **Document**: tick `docs/plan.md` items when a milestone item is complete; numbers go to `docs/measurements.md`; ADR amendments only as the card says.
7. **Commit** with the trailers from `AGENTS.md`, and set the card `done` in the same commit. A red check is never committed. Uncommitted work in progress on `main` is acceptable; it is what §2 inspects.
8. When a milestone closes, compact its cards into the Done table of `docs/tasks.md` (hash from `git log --grep '^Card: T…'`).

If a step fails three times in the same way, stop that card (§7).

## 4. Verification: do not trust reports

A subagent's report says what it believes. Before you accept work:

- Read the diff yourself: `git diff main...work/<card>` or `git diff`.
- Changed paths stay inside the card's `Crates:`; no edits to protected files, `Cargo.toml` dependencies only as the card names them, no new `#[allow]`, no `unwrap`/`expect` outside tests.
- The tests the card names exist, cite their IDs (`// covers:`), and you ran them.
- `nix develop -c scripts/check.sh --quick` is green on the result, run by you.
- Before the last commit of a milestone: the full `scripts/check.sh`.
- If the card changes scanning, snapshot or layout: the benchmark ran and the number is in `docs/measurements.md` next to the previous one. A drop beyond the gates in `docs/testing.md` §7 is investigated or reported, not hidden.
- Claims about macOS behavior are rejected (`AGENTS.md`).

## 5. Delegation and subagents

**Why:** independent cards can run in parallel, research and review run in a clean context, and your own context stays small enough to coordinate for a long time. Use subagents; do not do everything in your own context.

**Mechanism** (tool-neutral): Claude Code has the `Agent` tool with the built-in `general-purpose` subagent (reads and writes) and `Explore` (read-only research). OpenCode has the `task` tool and `@general` / `@explore`. The repository ships no custom agent definitions: their formats differ between the tools, and the role goes into the brief anyway. Subagents are one level deep; they do not delegate.

**Roles** (stated in the brief):

| Role | Does | Edits files |
|---|---|---|
| Worker | Implements one card in its own worktree, commits on its branch | its worktree only |
| Explorer | Answers a question about the code, ADRs or spec with file and line references | no |
| Reviewer | Reviews a diff against the card, spec, ADRs and `AGENTS.md`; writes a verdict | no, except the verdict text you ask for |
| Tester | Writes tests for an API that already exists, by the spec | tests only |

A reviewer starts in a fresh context and never reviews its own work. For gate G3 prefer a different model than the worker's if the tool lets you choose one. After any read-only role, check that `git status` is unchanged; if the subagent edited files anyway, treat its result as untrusted.

**Delegate** a card that is well specified, takes more than a short edit, and does not depend on a card in flight; all read-only research; every review; wide test writing. **Do not delegate** tiny edits, cards that touch ports or ADRs, anything that needs a decision, or a chain where each step needs the previous result.

**Parallel rules.**

- At most three workers at a time (cargo builds compete for CPU and the target-directory lock; the limit is an assumption, adjust it if the machine shows otherwise).
- Cards run in parallel only if their `Crates:` are disjoint and neither `Needs:` the other.
- One worktree and one branch per worker: `git worktree add .worktrees/<card> -b work/<card>` (`.worktrees/` is git-ignored). Commands run from the worktree root with `nix develop -c`.
- Workers commit on their branch (`--quick` green) and never edit `docs/tasks.md` or `docs/plan.md`; you do.
- Merge one branch at a time with `git merge --no-ff work/<card>` (message `chore(merge): T5.4 trash backend (Linux)`), run `--quick` on `main`, then `git worktree remove .worktrees/<card>` and `git branch -d work/<card>`. Merge conflicts you cannot resolve mechanically: stop (§7).
- Each worker needs its own build output; sharing one `CARGO_TARGET_DIR` avoids rebuilding dependencies, at the price of serialized builds (assumption, not measured here).

**Brief template.** A subagent knows nothing but this text:

```
Role: Worker for card T<n>.<m> of the Disk Analyzer repo.
Work only in <worktree path> on branch work/T<n>.<m>. First read AGENTS.md, then the card in docs/tasks.md
(T<n>.<m>), then: <Read list>. Do exactly the card: no extra features, no refactors.
Allowed paths: <Crates:>. Forbidden: docs/tasks.md, docs/plan.md, flake.nix, .envrc, .cargo/, ports and ADRs
(unless the card says approved), new dependencies not named in the card.
Verify before you finish: nix develop -c scripts/check.sh --quick must pass; commit with a Conventional
Commit, trailers "Card: T<n>.<m>" and "Assisted-by: <tool> (<model>)". Do not push.
Stop and report instead of guessing if: <the card's "Stop if">, a port or ADR looks wrong, a dependency seems
needed, the sandbox blocks something, or a step fails three times the same way.
Report in at most 15 lines: files changed, tests added (with the IDs they cite), check result, open questions.
Never claim anything about macOS behavior.
```

## 6. Gates

At a gate, do the preparatory work, write the request into `docs/plan.md`, put a note on the card (`blocked — …` or the milestone line), and **continue with other ready cards**. Stop only when nothing else is ready.

| Gate | Applies to | Who and how |
|---|---|---|
| G1, G2 | done (ADR-0008; macOS verification of M1, historical) | no action |
| G3 | merging any M5 card, and any later change to `disk-cleanup`, `Remover` or `TrashBackend` | An independent reviewer (§5) writes `docs/reviews/<card>.md`: verdict `approve` or `changes`; blocking and non-blocking items; what was checked (guards, identity re-verification, no real paths in tests, `allowed_root`, no shell, error paths). You merge only on `approve` with no blocking items. The developer reads the verdicts before release 0.2, and signs off the M5 exit. |
| G4 | the M4 exit | The developer runs the GUI on a real Linux desktop with a real GPU and records PERF-002 and the verdict in `docs/plan.md`. Non-blocking for later cards. |
| G5 | any edit of `flake.nix`, `.envrc`, `.cargo/`, `.claude/`, `.opencode/` | Prepare on a branch; the developer approves the merge. |
| Release | tagging 0.1 and 0.2 | The developer's call. |

## 7. Stop and escalate

Stop the **card** (not the session) when: the card's *Stop if* happens; a port, an ADR or the spec looks wrong, or two sources on the same level contradict (`AGENTS.md` "Precedence"); a dependency outside the card or an ADR seems necessary; the sandbox blocks something; a failing test of existing behavior would need a change other cards rely on; a step failed three times the same way; you hit a gate.

Then: finish the current commit only if the check is green, otherwise leave the work uncommitted and describe it; set `Status: blocked — <the exact question and what you tried>` in a `chore(tasks)` commit; continue with other ready cards. When nothing is ready, stop the session with a final report that lists the open questions.

## 8. Leave the repository truthful

Before you end a session, or when your context runs low:

- every `doing` card has a note that says where the work is and what is left;
- every worktree under `.worktrees/` belongs to a `doing` card; nothing unmerged is forgotten;
- `main` is clean, or the uncommitted work is described in the `doing` note;
- `scripts/status.sh` alone would tell the next session the truth.

Final report to the developer, at most 15 lines: cards done (with hashes), blocked cards with their questions, gates waiting for the developer, the next ready card, and suggestions you did not act on.

## 9. Known pitfalls in this repo

- Btrfs: `st_dev` of entries is the subvolume's device, not the `major:minor` in mountinfo (ADR-0003 observations). Never compare a mountinfo `FsToken` with a per-entry `st_dev`.
- `nix flake check` builds and tests the package inside a Nix build sandbox (no host `/proc` details, no network, no `HOME`). Tests that depend on the environment must tolerate that. It also copies only **git-tracked** files, so a new source file that is not staged makes `checks.*.fmt` fail with "failed to resolve mod `foo`" while `cargo fmt --check` on the working tree is green. Stage new files before concluding the check is broken.
- GNU `du --apparent-size` ignores directory sizes; the scanner counts them (METR-003, `docs/testing.md` §3). Oracle tests already encode this.
- Benchmark numbers are noisy on a shared host. Record `/proc/loadavg` next to every number.
- `criterion` must stay at 0.7 (0.8 breaks the darwin cross clippy).
- `zstd` is the first dependency with a C build script (`zstd-sys`). The Linux dev shell has no macOS C toolchain, so the darwin cross clippy sets `ZSTD_SYS_USE_PKG_CONFIG=1` and uses the host zstd `.pc` from the dev shell (the default shell exports `PKG_CONFIG_PATH`). Clippy never links; the Rust code is still checked for the target. A build that needs the real macOS `libzstd` must run on macOS.
- `Layout::index_of` is O(cells); do not call it per row or per cell in a frame.
- `cargo update` only for the workspace (`cargo update --workspace`) unless a card says otherwise.
- The flake devShell named `gui` provides Xvfb and Mesa for GUI checks (`nix develop .#gui -c xvfb-run …`). Its name replaced the historical `spike` in T9.1.
