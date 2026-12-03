# Review verdicts (gate G3)

One file per reviewed card: `docs/reviews/<card>.md`, written by the independent reviewer (`docs/coordinator.md` §5, §6) before a safety-critical branch is merged. The coordinator merges only on `Verdict: approve` with no blocking items. The developer reads the verdicts before a release that contains them.

```markdown
# Review T5.3 — Remover

- Verdict: approve | changes
- Reviewer: <tool> (<model>), fresh context, not the worker
- Reviewed: branch work/T5.3 at <commit>, diff against main
- Card, ADRs and spec read: T5.3, ADR-0010, CLEAN-040…042

## Blocking
- (none) | file:line — what is wrong, why it can destroy data or break a requirement

## Non-blocking
- file:line — suggestion

## Checked
- [ ] every guard has a positive and a negative test
- [ ] identity is re-verified before deletion (CLEAN-041)
- [ ] no test touches a path outside a TempDir; `allowed_root` is set
- [ ] no symlink is followed; no shell is invoked; no silent trash → permanent fallback
- [ ] error paths report per item and never panic
- [ ] nothing is reachable in a macOS build (AGENTS.md "macOS is suspended")
```
