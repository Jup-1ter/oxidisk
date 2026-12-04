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

      # Runtime libraries that the GUI frameworks load with dlopen (or link
      # directly) on Linux.
      guiRuntimeLibs =
        pkgs:
        pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux (
          with pkgs;
          [
            wayland
            libxkbcommon
            vulkan-loader
            libGL
            libx11
            libxcursor
            libxi
            libxrandr
            libxcb
            fontconfig
            freetype
            zstd
            # rfd loads libdbus with dlopen for the XDG desktop portal (T9.5).
            dbus
          ]
        );

      # Runtime programs the GUI calls by name: rfd falls back to zenity when
      # the desktop portal is unavailable (T9.5).
      guiRuntimeBins = pkgs: pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.zenity ];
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
            # The package is installed, not a CI gate: the full test suite runs
            # in scripts/check.sh. Skipping it here avoids compiling test
            # targets on weak machines (T9.6).
            doCheck = false;
            nativeBuildInputs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.makeWrapper ] ++ [
              pkgs.pkg-config
            ];
            # The Rust setup hook exports ZSTD_SYS_USE_PKG_CONFIG=1, so
            # zstd-sys probes pkg-config instead of building its bundled C
            # library; without the header and .pc file the package build dies
            # in the zstd build script (T9.3).
            buildInputs = [ pkgs.zstd.dev ];
            # wgpu and winit dlopen the graphics stack at run time, so the
            # libraries are not recorded as ELF dependencies; the wrapper makes
            # them resolvable outside a dev shell (only Linux needs this).
            postInstall = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              install -Dm644 ${./packaging/disk-analyzer.desktop} \
                $out/share/applications/disk-analyzer.desktop
              install -Dm644 ${./packaging/disk-analyzer.svg} \
                $out/share/icons/hicolor/scalable/apps/disk-analyzer.svg
              wrapProgram $out/bin/disk-analyzer \
                --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (guiRuntimeLibs pkgs)} \
                --prefix PATH : ${pkgs.lib.makeBinPath (guiRuntimeBins pkgs)}
            '';
            meta = {
              description = "Explore disk usage and clean up safely";
              license = with pkgs.lib.licenses; [
                mit
                asl20
              ];
              mainProgram = "disk-analyzer";
            };
          };
        }
      );

      nixosModules.default = import ./nix/nixos.nix self;
      homeManagerModules.default = import ./nix/home-manager.nix self;

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/disk-analyzer";
        };
      });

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
          # The darwin cross clippy type-checks zstd for a target this Linux
          # shell has no C toolchain for. zstd-sys then asks pkg-config for the
          # host library metadata instead of compiling its bundled C sources;
          # clippy never links, so the Rust code is still checked (testing.md §8).
          crossLint = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.pkg-config
            pkgs.zstd.dev
          ];
        in
        {
          default = pkgs.mkShell {
            packages = common ++ crossLint;
            shellHook = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              export PKG_CONFIG_PATH="${pkgs.zstd.dev}/lib/pkgconfig''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
            '';
          };

          # GUI checks under Xvfb with Mesa software rendering (T9.1; was `spike`).
          gui = pkgs.mkShell {
            packages =
              common
              ++ [ pkgs.pkg-config ]
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux (
                with pkgs;
                [
                  xvfb-run
                  mesa
                  xdotool
                  imagemagick
                  wayland.dev
                  libxkbcommon.dev
                  libxcb.dev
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
