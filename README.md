# Disk Analyzer

A desktop application to explore disk usage (Treemap, Tree View), analyze it, and clean up safely. Target: Linux (FHS and NixOS); macOS is suspended (ADR-0016).

Status: Linux MVP in progress. The scanner, the CLI, the read-only explorer GUI (`disk-analyzer`) and the cleanup flow work on Linux; packaging and desktop integration are in progress.

- Installation: [docs/install.md](docs/install.md)
- Requirements: [docs/spec.md](docs/spec.md)
- Architecture: [docs/architecture.md](docs/architecture.md)
- Plan: [docs/plan.md](docs/plan.md); task state: [docs/tasks.md](docs/tasks.md)
- Testing: [docs/testing.md](docs/testing.md)
- Decisions: [docs/decisions/](docs/decisions/README.md)
- Contributor and agent rules: [AGENTS.md](AGENTS.md)

## Development

```sh
nix develop                 # or direnv with `use flake`
scripts/check.sh            # all required checks
scripts/check.sh --quick    # without nix flake check and cargo-deny
scripts/status.sh           # where the work stopped (no dev shell needed)
```

With an AI agent (Claude Code, OpenCode): open the repository and say "continue". The agent becomes the coordinator, finds the state with `scripts/status.sh` and resumes ([docs/coordinator.md](docs/coordinator.md)).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
