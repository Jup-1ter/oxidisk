{
  description = "Disk Analyzer: explore disk usage and clean up safely";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );

      # Single source of truth for the toolchain: rust-toolchain.toml.
      toolchainFor = pkgs: pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

      # Runtime libraries that GUI frameworks load with dlopen on Linux.
      guiRuntimeLibs =
        pkgs:
        pkgs.lib.optionals pkgs.stdenv.isLinux (
          with pkgs;
          [
            wayland
            libxkbcommon
            vulkan-loader
            libGL
            xorg.libX11
            xorg.libXcursor
            xorg.libXi
            xorg.libXrandr
            xorg.libxcb
            fontconfig
            freetype
          ]
        );
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          toolchain = toolchainFor pkgs;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain;
            rustc = toolchain;
          };
        in
        {
          default = rustPlatform.buildRustPackage {
            pname = "disk-analyzer";
            version = "0.0.0";
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;
            # Tests touching the real filesystem need a writable temp dir; the build sandbox provides one.
            meta = {
              description = "Explore disk usage and clean up safely";
              license = with pkgs.lib.licenses; [
                mit
                asl20
              ];
              mainProgram = "disk-cli";
            };
          };
        }
      );

      checks = forAllSystems (
        pkgs:
        let
          toolchain = toolchainFor pkgs;
        in
        {
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          fmt =
            pkgs.runCommand "cargo-fmt-check"
              {
                nativeBuildInputs = [ toolchain ];
              }
              ''
                cp -r ${./.} src && chmod -R u+w src && cd src
                cargo fmt --all --check
                touch $out
              '';
          nixfmt = pkgs.runCommand "nixfmt-check" { nativeBuildInputs = [ pkgs.nixfmt ]; } ''
            nixfmt --check ${./flake.nix}
            touch $out
          '';
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          toolchain = toolchainFor pkgs;
          common = [
            toolchain
            pkgs.cargo-deny
            pkgs.nixfmt
            # GNU du as the test oracle on both platforms (testing.md §3).
            pkgs.coreutils
            # cargo-deny shells out to git for its advisory database; on macOS
            # /usr/bin/git is an xcrun shim and the dev shell's xcrun does not
            # resolve it, so this must be the Nix git.
            pkgs.git
          ];
        in
        {
          default = pkgs.mkShell { packages = common; };

          # GUI framework spike (architecture §10). Not used by the workspace.
          spike = pkgs.mkShell {
            packages =
              common
              ++ [ pkgs.pkg-config ]
              ++ pkgs.lib.optionals pkgs.stdenv.isLinux (
                with pkgs;
                [
                  xvfb-run
                  mesa
                  xdotool
                  imagemagick
                  wayland.dev
                  libxkbcommon.dev
                  xorg.libxcb.dev
                  fontconfig.dev
                  freetype.dev
                  alsa-lib.dev
                  openssl.dev
                  zstd.dev
                ]
              );
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (guiRuntimeLibs pkgs);
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
