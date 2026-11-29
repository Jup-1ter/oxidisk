# Disk Analyzer

A desktop application to explore disk usage (Treemap, Tree View), analyze it, and clean up safely. Base platforms: Linux (FHS and NixOS) and macOS (Apple Silicon).

Status: early development (milestone M0). Nothing is usable yet.

- Requirements: [docs/spec.md](docs/spec.md)
- Architecture: [docs/architecture.md](docs/architecture.md)
- Plan and progress: [docs/plan.md](docs/plan.md)
- Testing: [docs/testing.md](docs/testing.md)
- Decisions: [docs/decisions/](docs/decisions/README.md)
- Contributor and agent rules: [AGENTS.md](AGENTS.md)

## Development

```sh
nix develop                 # or direnv with `use flake`
scripts/check.sh            # all required checks
scripts/check.sh --quick    # without nix flake check and cargo-deny
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
