{
  self,
  inputs,
  pkgs,
}: let
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;
  lspLib = self.lib.lsp;
  inherit (lspLib) catalog;

  standaloneHomeWith = targetPkgs: modules:
    inputs.home-manager.lib.homeManagerConfiguration {
      pkgs = targetPkgs;
      modules =
        [
          self.homeManagerModules.lsp
          {
            home = {
              username = "fixture";
              homeDirectory = "/home/fixture";
              stateVersion = "26.05";
            };
          }
        ]
        ++ modules;
    };

  standaloneHome = standaloneHomeWith pkgs;

  fullHome = modules:
    inputs.home-manager.lib.homeManagerConfiguration {
      inherit pkgs;
      modules =
        [
          self.homeManagerModules.default
          {
            home = {
              username = "fixture";
              homeDirectory = "/home/fixture";
              stateVersion = "26.05";
            };
          }
        ]
        ++ modules;
    };

  standaloneNixos = modules:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules =
        [
          self.nixosModules.lsp
          {
            nixpkgs.pkgs = pkgs;
            boot.isContainer = true;
            system.stateVersion = "26.05";
          }
        ]
        ++ modules;
    };

  fullNixos = modules:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules =
        [
          self.nixosModules.default
          {
            nixpkgs.pkgs = pkgs;
            boot.isContainer = true;
            system.stateVersion = "26.05";
          }
        ]
        ++ modules;
    };

  assertGood = c: lib.all (a: a.assertion) c.config.assertions;
  rejected = c: !(builtins.tryEval c.activationPackage.drvPath).success;

  customNixd = pkgs.writeShellScriptBin "nixd" ''printf '%s\n' harbor-nixd-override'';
  customRuff = pkgs.writeShellScriptBin "ruff" ''printf '%s\n' harbor-ruff-override'';

  disabled = standaloneHome [{}];
  masterOff = standaloneHome [{programs.harbor.lsp.servers.nixd.enable = true;}];
  homeEnabled = standaloneHome [{programs.harbor.lsp.enable = true;}];
  homeCustomized = standaloneHome [
    {
      programs.harbor.lsp = {
        enable = true;
        rustProfile = "stable";
        servers = {
          marksman.enable = false;
          pyright.enable = true;
          nixd.package = customNixd;
        };
      };
    }
  ];

  # Caller pkgs where a default server is unavailable on this host platform
  # (e.g. crates-lsp/vscode-langservers-extracted excluded on x86_64-darwin
  # in a newer nixpkgs pin): default skips into `unavailable`, explicit enable
  # fails the `unsupported` assertion.
  unavailableCratesPkg = pkgs.crates-lsp.overrideAttrs (old: {
    meta = (old.meta or {}) // {platforms = [];};
  });
  unavailableCratesPkgs = pkgs.extend (_: _: {
    crates-lsp = unavailableCratesPkg;
  });
  compatibleCratesOverride = pkgs.writeShellScriptBin "crates-lsp" ''exit 0'';
  homeUnavailableDefault = standaloneHomeWith unavailableCratesPkgs [{programs.harbor.lsp.enable = true;}];
  homeUnavailableExplicit = standaloneHomeWith unavailableCratesPkgs [
    {
      programs.harbor.lsp = {
        enable = true;
        servers.crates-lsp.enable = true;
      };
    }
  ];
  homeUnavailableWithCompatibleOverride = standaloneHomeWith unavailableCratesPkgs [
    {
      programs.harbor.lsp = {
        enable = true;
        servers.crates-lsp = {
          enable = true;
          package = compatibleCratesOverride;
        };
      };
    }
  ];
  homeIncompatibleOverride = standaloneHome [
    {
      programs.harbor.lsp = {
        enable = true;
        servers.crates-lsp = {
          enable = true;
          package = unavailableCratesPkg;
        };
      };
    }
  ];

  # Explicitly disabling a server must not force/probe its provider package
  # even if caller pkgs lacks or throws on that attribute.
  missingJustLspPkgs = pkgs.extend (_: _: {
    just-lsp = throw "just-lsp intentionally absent from caller pkgs";
  });
  homeDisabledMissingServer = standaloneHomeWith missingJustLspPkgs [
    {
      programs.harbor.lsp = {
        enable = true;
        servers.just-lsp.enable = false;
      };
    }
  ];
  envDisabledMissingServer = lspLib.mkEnv {
    pkgs = missingJustLspPkgs;
    name = "harbor-lsp-disabled-missing";
    servers.just-lsp.enable = false;
  };

  # Cross-compiled host configuration (x86_64-linux -> aarch64-linux) with both
  # the Rust framework and Harbor LSP enabled must share a host-runnable Rust
  # toolchain with zero binary collision.
  crossCombinedHome = lib.optionalAttrs (system == "x86_64-linux") {
    eval = inputs.home-manager.lib.homeManagerConfiguration {
      pkgs = pkgs.pkgsCross.aarch64-multiplatform;
      modules = [
        self.homeManagerModules.default
        {
          home = {
            username = "fixture";
            homeDirectory = "/home/fixture";
            stateVersion = "26.05";
          };
          programs.harbor = {
            enable = true;
            frameworks = ["rust"];
            lsp = {
              enable = true;
              servers = lib.mapAttrs (name: _: {enable = name == "rust-analyzer";}) catalog;
            };
          };
        }
      ];
    };
  };

  # Standalone NixOS module (used by consumers such as Canix that do not import
  # nixosModules.default).
  nixosEnabled = standaloneNixos [{programs.harbor.lsp.enable = true;}];

  # Combined with nixosModules.default + frameworks: LSPs must share exact
  # derivations with enabled Harbor tools and produce zero binary conflicts.
  combinedNixos = fullNixos [
    {
      programs.harbor = {
        enable = true;
        frameworks =
          ["core" "rust" "python" "javascript" "tex"]
          ++ lib.optional (lspLib.supported system "gopls") "go";
        lsp.enable = true;
      };
    }
  ];

  # Standalone rust-analyzer exposes only bin/rust-analyzer (no cargo/rustc),
  # so combining Harbor LSP with an independent NTT toolchain causes no clash.
  combinedNttHome = fullHome [
    {
      programs.harbor = {
        enable = true;
        frameworks = ["ntt"];
        tools.ntt.package = pkgs.hello;
        lsp.enable = true;
      };
    }
  ];

  combinedHomeOverride = fullHome [
    {
      programs.harbor = {
        enable = true;
        frameworks = ["python"];
        tools.ruff.package = customRuff;
        lsp.enable = true;
      };
    }
  ];

  combinedHomeConflict = fullHome [
    {
      programs.harbor = {
        enable = true;
        frameworks = ["python"];
        tools.ruff.package = pkgs.writeShellScriptBin "ruff" ''printf '%s\n' tool-ruff'';
        lsp = {
          enable = true;
          servers.ruff.package = customRuff;
        };
      };
    }
  ];

  darwinDefaultSelection = lspLib.resolveSelection {
    system = "x86_64-darwin";
    enable = true;
  };
  darwinExplicitGopls = lspLib.resolveSelection {
    system = "x86_64-darwin";
    enable = true;
    servers.gopls.enable = true;
  };
  unsupportedHome = standaloneHome [
    {
      programs.harbor.lsp = {
        enable = true;
        servers.gopls.enable = true;
      };
    }
  ];

  rustLspNightly = self.lib.rust.mkRustLsp {
    inherit pkgs;
    toolchainProfile = "nightly";
  };
  rustLspStable = self.lib.rust.mkRustLsp {
    inherit pkgs;
    toolchainProfile = "stable";
  };

  # Source-only (`flake = false`) adapter used by consumers that pin Harbor
  # component flakes individually.
  fromInputs = import ../../lsp/from-inputs.nix {
    inherit lib;
    inherit (inputs) nixpkgs nix-opencode-lsp;
    harbor-meta = self.legacy.harbor-meta;
    harbor-rs = self.legacy.harbor-rs;
    harbor-py = self.legacy.harbor-py;
    harbor-js = self.legacy.harbor-js;
    harbor-go = {lib = self.lib.go;};
  };
  fromInputsHome = inputs.home-manager.lib.homeManagerConfiguration {
    inherit pkgs;
    modules = [
      fromInputs.homeManagerModule
      {
        home = {
          username = "fixture";
          homeDirectory = "/home/fixture";
          stateVersion = "26.05";
        };
        programs.harbor.lsp.enable = true;
      }
    ];
  };
  # Composing the raw-input module alongside `homeManagerModules.default` shares
  # the module key; collision checks must still work without `self.lib.tooling`.
  rawWithDefaultHome = inputs.home-manager.lib.homeManagerConfiguration {
    inherit pkgs;
    modules = [
      fromInputs.homeManagerModule
      self.homeManagerModules.default
      {
        home = {
          username = "fixture";
          homeDirectory = "/home/fixture";
          stateVersion = "26.05";
        };
        programs.harbor = {
          enable = true;
          frameworks = ["python"];
          lsp.enable = true;
        };
      }
    ];
  };
  fromInputsNixos = inputs.nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      fromInputs.nixosModule
      {
        nixpkgs.pkgs = pkgs;
        boot.isContainer = true;
        system.stateVersion = "26.05";
        programs.harbor.lsp.enable = true;
      }
    ];
  };

  # Overlay parity across flake and raw-input entrypoints: both must honor
  # consumer `pkgs` overlays through the owning submodule `mk*Lsp` helpers.
  overlayPkgs = pkgs.extend (_: prev:
    {
      nixd = prev.nixd.overrideAttrs (_: {pname = "harbor-overlay-nixd";});
      crates-lsp = prev.crates-lsp.overrideAttrs (_: {pname = "harbor-overlay-crates-lsp";});
      basedpyright = prev.basedpyright.overrideAttrs (_: {pname = "harbor-overlay-basedpyright";});
      typescript-language-server = prev.typescript-language-server.overrideAttrs (_: {pname = "harbor-overlay-tsls";});
      texlab = prev.texlab.overrideAttrs (_: {pname = "harbor-overlay-texlab";});
    }
    // lib.optionalAttrs (lspLib.supported system "gopls") {
      gopls = prev.gopls.overrideAttrs (_: {pname = "harbor-overlay-gopls";});
    });
  flakeOverlayResolved = (lspLib.resolve {pkgs = overlayPkgs;}).resolved;
  rawOverlayResolved = (fromInputs.lib.resolve {pkgs = overlayPkgs;}).resolved;
  overlayCheckedServers =
    ["nixd" "crates-lsp" "basedpyright" "typescript-language-server" "texlab"]
    ++ lib.optional (lspLib.supported system "gopls") "gopls";

  # Small real environment built with mkEnv to verify PATH/bin wiring, repatched
  # pkl-lsp execution on Linux, and minimal-surface wrappers for rust-analyzer,
  # gopls, and clangd.
  minimalDisable = lib.mapAttrs (_: _: {enable = false;}) catalog;
  smokeEnv = lspLib.mkEnv {
    inherit pkgs;
    name = "harbor-lsp-smoke";
    servers =
      minimalDisable
      // {
        nixd = {
          enable = true;
          package = customNixd;
        };
        ruff = {
          enable = true;
          package = customRuff;
        };
      };
  };
  pklLspPkg = homeEnabled.config.programs.harbor.lsp.servers.pkl-lsp.package;
  clangdPkg = homeEnabled.config.programs.harbor.lsp.servers.clangd.package;
  goplsPkg = homeEnabled.config.programs.harbor.lsp.servers.gopls.package;

  expectedDefaultCount =
    builtins.length (lib.filter (name: catalog.${name}.default && lspLib.supported system name) (builtins.attrNames catalog));

  result =
    {
      harborLspEnv = self.packages.${system}.harbor-lsp.drvPath;
      disabled = disabled.activationPackage.drvPath;
      homeEnabled = homeEnabled.activationPackage.drvPath;
      homeUnavailableDefault = homeUnavailableDefault.activationPackage.drvPath;
      homeUnavailableWithCompatibleOverride = homeUnavailableWithCompatibleOverride.activationPackage.drvPath;
      homeDisabledMissingServer = homeDisabledMissingServer.activationPackage.drvPath;
      envDisabledMissingServer = envDisabledMissingServer.drvPath;
      fromInputsHome = fromInputsHome.activationPackage.drvPath;
      rawWithDefaultHome = rawWithDefaultHome.activationPackage.drvPath;
      homeCustomized = homeCustomized.activationPackage.drvPath;
      combinedHomeOverride = combinedHomeOverride.activationPackage.drvPath;
    }
    // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
      nixosEnabled = nixosEnabled.config.system.build.toplevel.drvPath;
      fromInputsNixos = fromInputsNixos.config.system.build.toplevel.drvPath;
      combinedNixos = combinedNixos.config.system.build.toplevel.drvPath;
    }
    // lib.optionalAttrs (system == "x86_64-linux") {
      combinedNttHome = combinedNttHome.activationPackage.drvPath;
    };
in
  # Disabled & master-switch behavior
  assert disabled.config.programs.harbor.lsp.resolved == {};
  assert disabled.config.programs.harbor.lsp.packages == [];
  assert masterOff.config.programs.harbor.lsp.resolved == {};
  assert masterOff.config.programs.harbor.lsp.packages == [];
  # Default selection installs every platform-supported default server, skips opt-in pyright
  assert assertGood homeEnabled;
  assert builtins.length (builtins.attrNames homeEnabled.config.programs.harbor.lsp.resolved) == expectedDefaultCount;
  assert !(homeEnabled.config.programs.harbor.lsp.resolved ? pyright);
  assert homeEnabled.config.programs.harbor.lsp.resolved ? basedpyright;
  assert homeEnabled.config.programs.harbor.lsp.resolved ? rust-analyzer;
  assert homeEnabled.config.programs.harbor.lsp.resolved ? pkl-lsp;
  assert homeEnabled.config.programs.harbor.lsp.resolved ? clangd;
  # Caller pkgs platform availability checks (including package overrides)
  assert assertGood homeUnavailableDefault;
  assert lib.elem "crates-lsp" homeUnavailableDefault.config.programs.harbor.lsp.unavailable;
  assert !(homeUnavailableDefault.config.programs.harbor.lsp.resolved ? crates-lsp);
  assert rejected homeUnavailableExplicit;
  assert assertGood homeUnavailableWithCompatibleOverride;
  assert homeUnavailableWithCompatibleOverride.config.programs.harbor.lsp.resolved ? crates-lsp;
  assert !(lib.elem "crates-lsp" homeUnavailableWithCompatibleOverride.config.programs.harbor.lsp.unavailable);
  assert homeUnavailableWithCompatibleOverride.config.programs.harbor.lsp.servers.crates-lsp.package == compatibleCratesOverride;
  assert rejected homeIncompatibleOverride;
  assert assertGood homeDisabledMissingServer;
  assert !(homeDisabledMissingServer.config.programs.harbor.lsp.resolved ? just-lsp);
  assert !(lib.elem "just-lsp" homeDisabledMissingServer.config.programs.harbor.lsp.unavailable);
  # Toolchain & overlay parity across flake and raw-input entrypoints
  assert homeEnabled.config.programs.harbor.lsp.servers.rust-analyzer.package == rustLspNightly.rust-analyzer;
  assert lib.all (name: let
    flakePkg = flakeOverlayResolved.${name}.package;
    rawPkg = rawOverlayResolved.${name}.package;
    unwrapped = flakePkg.passthru.unwrapped or flakePkg;
  in
    flakePkg.drvPath
    == rawPkg.drvPath
    && lib.hasPrefix "harbor-overlay-" unwrapped.pname)
  overlayCheckedServers;
  # Opt-out, opt-in, package override, rustProfile override
  assert assertGood homeCustomized;
  assert !(homeCustomized.config.programs.harbor.lsp.resolved ? marksman);
  assert homeCustomized.config.programs.harbor.lsp.resolved ? pyright;
  assert homeCustomized.config.programs.harbor.lsp.servers.nixd.package == customNixd;
  assert lib.elem customNixd homeCustomized.config.home.packages;
  assert homeCustomized.config.programs.harbor.lsp.servers.rust-analyzer.package == rustLspStable.rust-analyzer;
  assert rustLspStable.rust-analyzer != rustLspNightly.rust-analyzer;
  # Unsupported-platform selection contract
  assert darwinDefaultSelection.unsupported == [];
  assert lib.elem "gopls" darwinDefaultSelection.unavailable;
  assert !(lib.elem "gopls" darwinDefaultSelection.selected);
  assert darwinExplicitGopls.unsupported == ["gopls"];
  assert system != "x86_64-darwin" || rejected unsupportedHome;
  # Combined Harbor tools + LSP derivation sharing & conflict detection
  assert assertGood combinedHomeOverride;
  assert combinedHomeOverride.config.programs.harbor.lsp.servers.ruff.package == customRuff;
  assert rejected combinedHomeConflict;
  assert system != "x86_64-linux" || assertGood combinedNttHome;
  # Source-only (`flake = false`) adapter parity & default composition
  assert assertGood fromInputsHome;
  assert assertGood rawWithDefaultHome;
  assert builtins.attrNames fromInputsHome.config.programs.harbor.lsp.resolved == builtins.attrNames homeEnabled.config.programs.harbor.lsp.resolved;
  assert fromInputsHome.config.programs.harbor.lsp.servers.rust-analyzer.package == rustLspNightly.rust-analyzer;
  assert !pkgs.stdenv.hostPlatform.isLinux
  || (
    assertGood fromInputsNixos
    && builtins.attrNames fromInputsNixos.config.programs.harbor.lsp.resolved == builtins.attrNames nixosEnabled.config.programs.harbor.lsp.resolved
  );
  # Linux NixOS standalone and combined Harbor tools derivation sharing
  assert !pkgs.stdenv.hostPlatform.isLinux
  || (
    assertGood nixosEnabled
    && lib.all (pkg: lib.elem pkg nixosEnabled.config.environment.systemPackages) nixosEnabled.config.programs.harbor.lsp.packages
    && assertGood combinedNixos
    && combinedNixos.config.programs.harbor.lsp.servers.rust-analyzer.package == combinedNixos.config.programs.harbor.tools.rust.package
    && combinedNixos.config.programs.harbor.lsp.servers.ruff.package == combinedNixos.config.programs.harbor.tools.ruff.package
    && combinedNixos.config.programs.harbor.lsp.servers.typescript-language-server.package == combinedNixos.config.programs.harbor.tools.typescript.package
    && combinedNixos.config.programs.harbor.lsp.servers.texlab.package == combinedNixos.config.programs.harbor.tools.texlab.package
    && combinedNixos.config.programs.harbor.lsp.servers.nixd.package == combinedNixos.config.programs.harbor.tools.nixd.package
    && combinedNixos.config.programs.harbor.lsp.servers.taplo.package == combinedNixos.config.programs.harbor.tools.taplo.package
    && (!(lspLib.supported system "gopls") || (combinedNixos.config.programs.harbor.lsp.servers.gopls.package == combinedNixos.config.programs.harbor.tools.gopls.package && combinedNixos.config.programs.harbor.tools.gopls.package == goplsPkg))
  );
  assert system
  != "x86_64-linux"
  || (
    assertGood crossCombinedHome.eval
    && crossCombinedHome.eval.config.programs.harbor.lsp.servers.rust-analyzer.package == crossCombinedHome.eval.config.programs.harbor.tools.rust.package
    && crossCombinedHome.eval.config.programs.harbor.tools.rust.package.stdenv.hostPlatform.system == "aarch64-linux"
  );
    pkgs.runCommand "harbor-lsp-contracts" {
      receipts = builtins.unsafeDiscardStringContext (builtins.toJSON result);
      passAsFile = ["receipts"];
    } (''
        mkdir -p "$out"
        cp "$receiptsPath" "$out/evaluation.json"
        test "$(${smokeEnv}/bin/nixd)" = harbor-nixd-override
        test "$(${smokeEnv}/bin/ruff)" = harbor-ruff-override

        # Standalone rust-analyzer exposes only bin/rust-analyzer (no cargo/rustc).
        test "$(ls -1 ${rustLspNightly.rust-analyzer}/bin)" = "rust-analyzer"
        ${rustLspNightly.rust-analyzer}/bin/rust-analyzer --version

        # Standalone clangd exposes only bin/clangd (no clang-format/clang-tidy).
        test "$(ls -1 ${clangdPkg}/bin)" = "clangd"
        ${clangdPkg}/bin/clangd --version
      ''
      + lib.optionalString (lspLib.supported system "gopls") ''
        # gopls exposes only bin/gopls and suffixes harbor-go's Go onto PATH.
        test "$(ls -1 ${goplsPkg}/bin)" = "gopls"
        ${goplsPkg}/bin/gopls version
      ''
      + lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
        # Repatched Linux pkl-lsp runs cleanly and records consumer glibc.
        grep -q -- '-glibc-' ${pkgs.writeClosure [pklLspPkg]}
        ${pklLspPkg}/bin/pkl-lsp --version
      '')
