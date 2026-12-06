{
  self,
  inputs,
  pkgs,
}: let
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;
  lspLib = self.lib.lsp;
  inherit (lspLib) catalog;

  standaloneHome = modules:
    inputs.home-manager.lib.homeManagerConfiguration {
      inherit pkgs;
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

  integrated = inputs.nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      self.nixosModules.lsp
      inputs.home-manager.nixosModules.home-manager
      {
        nixpkgs.pkgs = pkgs;
        boot.isContainer = true;
        system.stateVersion = "26.05";
        programs.harbor.lsp.enable = true;
        home-manager.useGlobalPkgs = true;
        users.users.inherited.isNormalUser = true;
        home-manager.users.inherited = {
          imports = [self.homeManagerModules.lsp];
          home.stateVersion = "26.05";
          programs.harbor.lsp.inheritSystemSelection = true;
        };
        users.users.independent.isNormalUser = true;
        home-manager.users.independent = {
          imports = [self.homeManagerModules.lsp];
          home.stateVersion = "26.05";
        };
      }
    ];
  };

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

  # Prove submodule provenance: toolchain-owned LSPs resolve to the exact same
  # derivations produced by their owning Harbor submodule helpers.
  coreLsp = self.lib.core.mkCoreLsp {inherit pkgs;};
  rustLspNightly = self.lib.rust.mkRustLsp {
    inherit pkgs;
    toolchainProfile = "nightly";
  };
  rustLspStable = self.lib.rust.mkRustLsp {
    inherit pkgs;
    toolchainProfile = "stable";
  };
  pythonLsp = self.lib.python.mkPythonLsp {inherit pkgs;};
  jsLsp = self.lib.javascript.mkJsLsp {inherit pkgs;};
  texLsp = self.lib.tex.mkTexLsp {inherit pkgs;};

  # Small real environment built with mkEnv to verify PATH/bin wiring without
  # forcing realization of every heavy compiler/LSP in minimal CI runners.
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

  expectedDefaultCount =
    builtins.length (lib.filter (name: catalog.${name}.default && lspLib.supported system name) (builtins.attrNames catalog));

  result =
    {
      harborLspEnv = self.packages.${system}.harbor-lsp.drvPath;
      disabled = disabled.activationPackage.drvPath;
      homeEnabled = homeEnabled.activationPackage.drvPath;
      fromInputsHome = fromInputsHome.activationPackage.drvPath;
      homeCustomized = homeCustomized.activationPackage.drvPath;
      combinedHomeOverride = combinedHomeOverride.activationPackage.drvPath;
    }
    // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
      nixosEnabled = nixosEnabled.config.system.build.toplevel.drvPath;
      fromInputsNixos = fromInputsNixos.config.system.build.toplevel.drvPath;
      combinedNixos = combinedNixos.config.system.build.toplevel.drvPath;
      integrated = integrated.config.system.build.toplevel.drvPath;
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
  # Submodule provenance checks
  assert homeEnabled.config.programs.harbor.lsp.servers.nixd.package == coreLsp.nixd;
  assert homeEnabled.config.programs.harbor.lsp.servers.nil.package == coreLsp.nil;
  assert homeEnabled.config.programs.harbor.lsp.servers.taplo.package == coreLsp.taplo;
  assert homeEnabled.config.programs.harbor.lsp.servers.rust-analyzer.package == rustLspNightly.rust-analyzer;
  assert homeEnabled.config.programs.harbor.lsp.servers.crates-lsp.package == rustLspNightly.crates-lsp;
  assert homeEnabled.config.programs.harbor.lsp.servers.basedpyright.package == pythonLsp.basedpyright;
  assert homeEnabled.config.programs.harbor.lsp.servers.ruff.package == pythonLsp.ruff;
  assert homeEnabled.config.programs.harbor.lsp.servers.ty.package == pythonLsp.ty;
  assert homeEnabled.config.programs.harbor.lsp.servers.typescript-language-server.package == jsLsp.typescript-language-server;
  assert homeEnabled.config.programs.harbor.lsp.servers.vtsls.package == jsLsp.vtsls;
  assert homeEnabled.config.programs.harbor.lsp.servers.biome.package == jsLsp.biome;
  assert homeEnabled.config.programs.harbor.lsp.servers.oxlint.package == jsLsp.oxlint;
  assert homeEnabled.config.programs.harbor.lsp.servers.texlab.package == texLsp.texlab;
  assert !(lspLib.supported system "gopls") || homeEnabled.config.programs.harbor.lsp.servers.gopls.package == self.packages.${system}.go-gopls;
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
  # Source-only (`flake = false`) adapter parity
  assert assertGood fromInputsHome;
  assert builtins.attrNames fromInputsHome.config.programs.harbor.lsp.resolved == builtins.attrNames homeEnabled.config.programs.harbor.lsp.resolved;
  assert fromInputsHome.config.programs.harbor.lsp.servers.rust-analyzer.package == rustLspNightly.rust-analyzer;
  assert fromInputsHome.config.programs.harbor.lsp.servers.texlab.package == texLsp.texlab;
  assert !pkgs.stdenv.hostPlatform.isLinux
  || (
    assertGood fromInputsNixos
    && builtins.attrNames fromInputsNixos.config.programs.harbor.lsp.resolved == builtins.attrNames nixosEnabled.config.programs.harbor.lsp.resolved
  );
  # Linux NixOS standalone, combined, and integrated HM inheritance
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
    && (!(lspLib.supported system "gopls") || combinedNixos.config.programs.harbor.lsp.servers.gopls.package == combinedNixos.config.programs.harbor.tools.gopls.package)
    && integrated.config.home-manager.users.inherited.programs.harbor.lsp.enable
    && !integrated.config.home-manager.users.independent.programs.harbor.lsp.enable
  );
    pkgs.runCommand "harbor-lsp-contracts" {
      receipts = builtins.unsafeDiscardStringContext (builtins.toJSON result);
      passAsFile = ["receipts"];
    } ''
      mkdir -p "$out"
      cp "$receiptsPath" "$out/evaluation.json"
      test "$(${smokeEnv}/bin/nixd)" = harbor-nixd-override
      test "$(${smokeEnv}/bin/ruff)" = harbor-ruff-override
    ''
