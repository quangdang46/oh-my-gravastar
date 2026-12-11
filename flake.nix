{
  description = "oh-my-gravastar: agent-first CLI for GravaStar keyboards and mice";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  # NOTE: no flake.lock is committed yet — it could not be generated in
  # the environment this flake was authored in (no nix available), and
  # fabricating lock hashes would be worse than omitting it. The first
  # `nix build` / `nix flake check` on a Nix machine generates
  # flake.lock; commit that file. Until then this flake is
  # syntax-reviewed but build-unverified.
  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      packageFor =
        pkgs:
        pkgs.callPackage (
          {
            lib,
            rustPlatform,
            pkg-config,
            installShellFiles,
            udev,
            alsa-lib,
          }:
          rustPlatform.buildRustPackage {
            pname = "oh-my-gravastar";
            version = (lib.importTOML ./Cargo.toml).workspace.package.version;
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
                ./examples
                ./packaging
                ./schemas
                ./LICENSE
                ./README.md
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;

            # Only the CLI ships; omg-tui is a frozen, incomplete
            # interface (see README "Limitations").
            cargoBuildFlags = [
              "-p"
              "omg"
            ];
            cargoTestFlags = [ "--workspace" ];

            nativeBuildInputs = [
              pkg-config
              installShellFiles
            ];
            buildInputs = [
              udev
              alsa-lib
            ];

            postInstall = ''
              # uaccess must be tagged before systemd's
              # 73-seat-late.rules applies seat ACLs, hence the 70-
              # prefix (see packaging/70-gravastar.rules).
              install -Dm644 packaging/70-gravastar.rules \
                "$out/lib/udev/rules.d/70-gravastar.rules"
              mkdir -p "$out/share/oh-my-gravastar/examples"
              cp examples/*.json "$out/share/oh-my-gravastar/examples/"
              installShellCompletion --cmd omg \
                --bash <("$out/bin/omg" completions bash) \
                --zsh <("$out/bin/omg" completions zsh) \
                --fish <("$out/bin/omg" completions fish)
              "$out/bin/omg" man --output "$TMPDIR/omg-man"
              installManPage "$TMPDIR/omg-man"/*.1
            '';

            doInstallCheck = true;
            installCheckPhase = ''
              runHook preInstallCheck
              # Exercise the installed binary away from the source tree.
              cd "$TMPDIR"
              "$out/bin/omg" --version
              "$out/bin/omg" config validate \
                "$out/share/oh-my-gravastar/examples/desired-state.json"
              set +e
              "$out/bin/omg" devices
              code=$?
              set -e
              if [ "$code" -ne 2 ]; then
                echo "omg devices with no hardware must exit 2, got $code" >&2
                exit 1
              fi
              runHook postInstallCheck
            '';

            meta = {
              description = "Configure GravaStar keyboards and mice from a local CLI, with JSON output for scripts and agents";
              homepage = "https://github.com/quangdang46/oh-my-gravastar";
              license = lib.licenses.mit;
              platforms = lib.platforms.linux;
              mainProgram = "omg";
            };
          }
        ) { };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        rec {
          oh-my-gravastar = packageFor pkgs;
          default = oh-my-gravastar;
        }
      );

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.oh-my-gravastar}/bin/omg";
        };
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              clippy
              rustfmt
              pkg-config
              nodejs_22
              python3
            ];
            buildInputs = with pkgs; [
              udev
              alsa-lib
            ];
          };
        }
      );

      # NixOS: `programs.oh-my-gravastar.enable = true;` installs the
      # CLI and its udev rules (uaccess for the logged-in seat user).
      # It does not start any daemon or lighting session.
      nixosModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          cfg = config.programs.oh-my-gravastar;
        in
        {
          options.programs.oh-my-gravastar = {
            enable = lib.mkEnableOption "oh-my-gravastar (omg) CLI and udev rules";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.oh-my-gravastar;
              description = "The oh-my-gravastar package to install.";
            };
          };
          config = lib.mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ];
            services.udev.packages = [ cfg.package ];
          };
        };
    };
}
