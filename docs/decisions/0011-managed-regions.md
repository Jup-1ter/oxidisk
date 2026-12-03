# 0011 — Managed region detection

- Status: accepted (macOS list to verify on the Mac; deferred, ADR-0016)
- Date: 2026-11-29
- Requirements: CLEAN-043, MAC-005, PKG-001, PKG-003
- Supersedes / superseded by: -

## Decision

1. **Data, not code.** `disk_core::managed::ManagedRegion { prefix: PathBuf, owner: String, hint: String, except: Vec<PathBuf> }` and `ManagedRegions` (a list) with `fn owner_of(&self, path: &Path) -> Option<&ManagedRegion>`. A path is managed if it equals or is below `prefix` (component-wise) and is not equal to or below any `except` entry.
2. **Comparison.** Raw-byte component comparison on Linux. On macOS compare with ASCII case folding (APFS default is case-insensitive); folding errs on the side of refusing more. Both sides are compared as produced by the scanner under the canonicalized scan root (architecture §9).
3. **Built-in set** from the platform crate, `fn builtin_managed_regions() -> ManagedRegions`:
   - Linux: `/nix/store` (owner "Nix", hint "use nix-collect-garbage"); `/nix/var/nix` (Nix); `/usr` except `/usr/local`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/boot`, `/etc`, `/var/lib/dpkg`, `/var/lib/rpm`, `/var/lib/pacman` (owner "system package manager"); `/run/current-system` (NixOS).
   - macOS: `/System`, `/usr` except `/usr/local`, `/bin`, `/sbin` (owner "macOS (SIP)"); Homebrew: `/opt/homebrew` if `/opt/homebrew/bin/brew` exists, else `/usr/local/Homebrew`, `/usr/local/Cellar`, `/usr/local/Caskroom` if `/usr/local/Homebrew` exists (owner "Homebrew", hint "use brew cleanup"); `/opt/local` (MacPorts); `/nix/store`, `/nix/var/nix` if `/nix` exists.
   Detection does at most a few `lstat` calls at startup, never during the scan.
4. **User extension** (PKG-003): extra regions from the config file (`[[managed_region]]` tables, same fields). Users can add regions, not remove built-in ones in v1.
5. **Enforcement:** `disk-cleanup` refuses marks inside managed regions with `owner` and `hint` in the reason. M7 hand-off uses `owner` to find catalog hand-off rules.

## Consequences

Tests: prefix and `except` matching, component boundaries (`/usrx` not managed), case folding only on macOS, Homebrew detection on a fake root (detection takes a root path parameter for tests).
