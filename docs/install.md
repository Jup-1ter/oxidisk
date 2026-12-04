# Installation

Disk Analyzer currently targets Linux. There are two supported ways to run it:
through the Nix flake (NixOS, Home Manager or any machine with Nix), or by
building the source tree on a non-Nix distribution. There is no `.deb`, `.rpm`,
AppImage or Flatpak yet.

## NixOS

Run the pushed flake without installing anything:

```sh
nix run github:Jup-1ter/oxidisk
```

Or build the local checkout and start the package (not the dev shell):

```sh
nix build .#default
./result/bin/disk-analyzer
```

For a permanent declarative install, add the flake as an input and enable the
NixOS module:

```nix
{
  inputs.oxidisk.url = "github:Jup-1ter/oxidisk";

  outputs = { self, nixpkgs, oxidisk, ... }: {
    nixosConfigurations.d = nixpkgs.lib.nixosSystem {
      modules = [
        ./hosts/d
        oxidisk.nixosModules.default
        ({ ... }: {
          programs.disk-analyzer.enable = true;
        })
      ];
    };
  };
}
```

The module installs the package into `environment.systemPackages`; the desktop
entry and icon come with the package, so the application appears in the
launcher. `programs.disk-analyzer.package` overrides the package if needed.

The file chooser uses the XDG desktop portal. On NixOS it must be enabled and
have a backend for the desktop:

```nix
xdg.portal.enable = true;
xdg.portal.extraPortals = [ pkgs.xdg-desktop-portal-gtk ];
```

Hyprland users usually add `pkgs.xdg-desktop-portal-hyprland` instead. The
package itself now ships `libdbus` for the portal and `zenity` as the fallback,
so a missing portal backend no longer leaves the button dead.

## Home Manager

The same module is exposed for Home Manager. With Home Manager as a NixOS
module:

```nix
{
  home-manager.sharedModules = [ inputs.oxidisk.homeManagerModules.default ];

  home-manager.users.u = {
    programs.disk-analyzer.enable = true;
  };
}
```

With a standalone Home Manager flake, import the module in the user's module
list instead. The module only adds the package to `home.packages`; portals are
system services and still need the NixOS configuration above.

## Non-Nix Linux

The only non-Nix path today is a source build:

```sh
git clone https://github.com/Jup-1ter/oxidisk
cd oxidisk
cargo build --release -p disk-gui
./target/release/disk-analyzer
```

The repository pins Rust 1.100.1 in `rust-toolchain.toml`; rustup installs that
toolchain automatically. The build needs a C compiler because `zstd-sys`
builds its bundled zstd unless the system provides it.

Install the binary and desktop files manually:

```sh
sudo install -Dm755 target/release/disk-analyzer /usr/local/bin/disk-analyzer
sudo install -Dm644 packaging/disk-analyzer.desktop \
  /usr/local/share/applications/disk-analyzer.desktop
sudo install -Dm644 packaging/disk-analyzer.svg \
  /usr/local/share/icons/hicolor/scalable/apps/disk-analyzer.svg
```

The runtime needs the usual desktop stack: Wayland or X11 client libraries,
`libxkbcommon`, a Vulkan loader and driver, `libGL`, Xcursor/Xi/Xrandr/xcb,
fontconfig, freetype and `libzstd` if the build linked it dynamically. For the
file chooser, either a working XDG portal or `zenity` must be installed.

## Build time on weak machines

`nix build` compiles the whole Rust dependency graph from source. Nix caches the
result in the store, so rebuilding the same commit is free, but the first build
on a slow laptop is not. The package skips its own test phase to avoid
compiling test targets; the full suite still runs in `scripts/check.sh`.

Use a stronger machine as the builder and copy the result:

```sh
# on the desktop, in the same checkout
nix build .#default --no-link --print-out-paths

# on the laptop
nix copy --from ssh://desktop /nix/store/<path>
```

Or configure the desktop as a remote builder for the laptop:

```sh
nix build .#default \
  --builders 'ssh://desktop x86_64-linux - 16 1 big-parallel'
```

A binary cache is the better long-term answer. With Cachix:

```sh
cachix create oxidisk
cachix push oxidisk $(nix build .#default --no-link --print-out-paths)
cachix use oxidisk
```

`cachix use` adds the substituter and its public key; on NixOS, put the same
values in `nix.settings.substituters` and
`nix.settings.trusted-public-keys` so the cache survives rebuilds.

Pin the flake input in the system flake (`flake.lock`) so a `nixos-rebuild`
does not pull a new revision and rebuild the package on every switch.
