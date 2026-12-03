#!/usr/bin/env bash
# Required checks (docs/testing.md §8). Run inside the dev shell:
#   nix develop -c scripts/check.sh            all checks
#   nix develop -c scripts/check.sh --quick    skip nix flake check and cargo-deny
# Both modes also run scripts/check-docs.sh (links, spec IDs, docs/tasks.md, ADR status lines).
set -euo pipefail

cd "$(dirname "$0")/.."

quick=false
for arg in "$@"; do
  case "$arg" in
    --quick) quick=true ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

step() { printf '\n==> %s\n' "$*"; }

# Cargo-level warnings (manifest lints, removed lints) do not fail `-D warnings`;
# fail on them explicitly ("no new warnings", AGENTS.md).
no_warnings() {
  local log
  log="$(mktemp)"
  "$@" 2>&1 | tee "$log"
  local status="${PIPESTATUS[0]}"
  if [[ "$status" -ne 0 ]]; then rm -f "$log"; return "$status"; fi
  if grep -E '^warning' "$log" | grep -qv 'Git tree .* is dirty'; then
    rm -f "$log"
    echo "error: warnings reported by: $*" >&2
    return 1
  fi
  rm -f "$log"
}

step "docs"
scripts/check-docs.sh

step "cargo fmt"
cargo fmt --all --check

step "cargo clippy (host)"
no_warnings cargo clippy --workspace --all-targets --locked -- -D warnings

if [[ "$(uname -s)" == "Linux" ]]; then
  # Cross-target lint: catches cfg and API mistakes in macOS code without a Mac.
  # zstd-sys would compile its bundled C library for the target, which needs a
  # macOS C toolchain and SDK this Linux shell does not have (the SDK is not
  # redistributable). Clippy does not link, so let zstd-sys use the host zstd
  # metadata through pkg-config; the Rust code is still type-checked for the
  # target.
  step "cargo clippy (aarch64-apple-darwin)"
  no_warnings env ZSTD_SYS_USE_PKG_CONFIG=1 PKG_CONFIG_ALLOW_CROSS=1 \
    cargo clippy --workspace --all-targets --locked --target aarch64-apple-darwin -- -D warnings
fi

step "cargo test"
no_warnings cargo test --workspace --locked

if [[ "$quick" == false ]]; then
  step "cargo deny"
  cargo deny --locked check

  step "nix flake check"
  nix flake check
fi

printf '\nAll checks passed on %s.\n' "$(uname -sm)"
