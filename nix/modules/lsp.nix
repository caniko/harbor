# Composable NixOS / Home Manager module for Harbor's system-level LSP surface.
# Imported by `nixosModules.default` / `homeManagerModules.default` and also
# exported standalone as `nixosModules.lsp` / `homeManagerModules.lsp` so
# consumers (such as Canix) can enable system-wide Harbor LSPs without pulling
# unrelated Harbor service modules.
{
  self,
  kind,
}: {
  config,
  options,
  lib,
  pkgs,
  ...
}: let
  inherit (lib) mkOption types;
  cfg = config.programs.harbor.lsp;
  lspLib = self.lib.lsp;
  inherit (lspLib) catalog;
  toolingCatalog = import ../tooling/catalog.nix;
  system = pkgs.stdenv.hostPlatform.system;
  hasHarborTools = (options.programs.harbor or {}) ? tools;
  hasHarborSettings = (options.programs.harbor or {}) ? settings;

  # Share the exact tool derivations when `programs.harbor.tools` is present so
  # enabling both `programs.harbor` frameworks and `programs.harbor.lsp` never
  # causes duplicate binary providers or toolchain drift.
  sharedToolPackage = {
    rust-analyzer = "rust";
    gopls = "gopls";
    ruff = "ruff";
    pyright = "pyright";
    typescript-language-server = "typescript";
    texlab = "texlab";
    nixd = "nixd";
    taplo = "taplo";
  };

  toolSelected = toolName:
    hasHarborTools
    && config.programs.harbor.enable
    && builtins.elem toolName config.programs.harbor.resolved.selected;

  shareRustTool =
    toolSelected "rust"
    && pkgs.stdenv.hostPlatform.system == pkgs.stdenv.buildPlatform.system
    && cfg.rustProfile == config.programs.harbor.settings.rust.profile;

  providers = lspLib.providers {
    inherit pkgs;
    rustToolchain =
      if shareRustTool
      then config.programs.harbor.tools.rust.package
      else null;
    rustProfile = cfg.rustProfile;
  };

  # Check availability of the effective package (including overrides and shared
  # Harbor tool packages), short-circuiting on static `supported` when using the
  # default provider so platform-excluded providers (e.g. gopls on x86_64-darwin)
  # are never forced.
  packageOverridden = name: options.programs.harbor.lsp.servers.${name}.package.highestPrio < 1500;
  serverSupported = name:
    if packageOverridden name
    then lib.meta.availableOn pkgs.stdenv.hostPlatform cfg.servers.${name}.package
    else lspLib.supported system name && lib.meta.availableOn pkgs.stdenv.hostPlatform cfg.servers.${name}.package;

  enableExplicit = name: options.programs.harbor.lsp.servers.${name}.enable.highestPrio < 1500;
  selection = lspLib.resolveSelection {
    inherit system;
    inherit (cfg) enable;
    isSupported = serverSupported;
    servers = lib.mapAttrs (name: serverCfg:
      if enableExplicit name
      then {inherit (serverCfg) enable;}
      else {})
    cfg.servers;
  };

  resolvedServers = lib.genAttrs selection.selected (name: let
    entry = catalog.${name};
  in {
    inherit (entry) owner binaries;
    package = cfg.servers.${name}.package;
  });

  selectedPackages = lib.unique (map (name: cfg.servers.${name}.package) selection.selected);

  # Check binary collisions across selected LSPs (and against enabled Harbor
  # tools when `programs.harbor.tools` is active in the same evaluation).
  toolOwnersFor = binary:
    if hasHarborTools && config.programs.harbor.enable
    then
      map (name: toString config.programs.harbor.tools.${name}.package) (
        lib.filter (name: lib.elem binary toolingCatalog.tools.${name}.provides)
        config.programs.harbor.resolved.selected
      )
    else [];

  lspBinaries = lib.unique (lib.concatMap (name: catalog.${name}.binaries) selection.selected);
  conflicts = lib.filter (binary: let
    lspOwners = map (name: toString cfg.servers.${name}.package) (
      lib.filter (name: lib.elem binary catalog.${name}.binaries) selection.selected
    );
  in
    builtins.length (lib.unique (lspOwners ++ toolOwnersFor binary)) > 1)
  lspBinaries;
in {
  # Intentionally shared across flake and `from-inputs.nix` entrypoints so
  # importing both deduplicates cleanly without duplicate option errors.
  key = "harbor.${kind}Modules.lsp";
  options.programs.harbor.lsp = {
    enable = lib.mkEnableOption "Harbor curated system-level language servers";
    rustProfile = mkOption {
      type = types.enum ["stable" "nightly"];
      default =
        if hasHarborSettings
        then config.programs.harbor.settings.rust.profile
        else "nightly";
      defaultText = lib.literalExpression ''config.programs.harbor.settings.rust.profile or "nightly"'';
      description = "harbor-rs toolchain profile used when resolving rust-analyzer.";
    };
    servers =
      lib.mapAttrs (name: entry: {
        enable = mkOption {
          type = types.bool;
          default = cfg.enable && entry.default && serverSupported name;
          defaultText = lib.literalExpression "enabled when programs.harbor.lsp.enable is set, server is in the default set, and supported on this system";
          description = "Install ${name} (owner: ${entry.owner}); explicit values override defaults.";
        };
        package = mkOption {
          type = types.package;
          default =
            if name == "rust-analyzer"
            then providers.rust-analyzer
            else if builtins.hasAttr name sharedToolPackage && toolSelected sharedToolPackage.${name}
            then config.programs.harbor.tools.${sharedToolPackage.${name}}.package
            else providers.${name};
          defaultText = lib.literalExpression "Harbor's ${entry.owner}-owned provider for ${name}";
          description = "Package providing ${name}.";
        };
      })
      catalog;
    resolved = mkOption {
      type = types.attrsOf types.anything;
      readOnly = true;
      description = "Resolved metadata ({ owner, binaries, package }) for every enabled LSP server.";
    };
    packages = mkOption {
      type = types.listOf types.package;
      readOnly = true;
      description = "Deduplicated list of packages providing all enabled Harbor LSP servers.";
    };
    unavailable = mkOption {
      type = types.listOf types.str;
      readOnly = true;
      description = "Default LSP servers skipped because they are unsupported on this host platform.";
    };
    unsupported = mkOption {
      type = types.listOf types.str;
      readOnly = true;
      description = "Explicitly enabled LSP servers that are unsupported on this host platform.";
    };
  };

  config = lib.mkMerge [
    {
      programs.harbor.lsp = {
        resolved = resolvedServers;
        packages = selectedPackages;
        inherit (selection) unavailable unsupported;
      };
      assertions = [
        {
          assertion = selection.unsupported == [];
          message = "harbor.lsp: unsupported on ${system}: ${lib.concatStringsSep ", " selection.unsupported}";
        }
        {
          assertion = conflicts == [];
          message = "harbor.lsp: conflicting executable providers: ${lib.concatStringsSep ", " conflicts}. Disable one provider or override packages to share the same derivation.";
        }
      ];
    }
    (lib.mkIf cfg.enable (
      if kind == "nixos"
      then {environment.systemPackages = cfg.packages;}
      else {home.packages = cfg.packages;}
    ))
  ];
}
