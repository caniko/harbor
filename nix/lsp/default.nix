# Harbor unified LSP surface: composes submodule-owned LSPs (wired through
# their respective Harbor toolchains) with standalone LSPs that have no
# Harbor submodule home.
{
  lib,
  self,
}: let
  catalog = import ./catalog.nix;
  validOwners = ["core" "rust" "go" "python" "javascript" "tex" "standalone"];
  supported = system: name: lib.elem system catalog.${name}.systems;

  # Validate catalog ownership invariants at evaluation time.
  checkedCatalog = assert lib.assertMsg
  (lib.all (entry: lib.elem entry.owner validOwners) (builtins.attrValues catalog))
  "harbor.lsp: catalog entry declares an unknown owner";
  assert lib.assertMsg
  (lib.all (entry: builtins.isList entry.binaries && entry.binaries != []) (builtins.attrValues catalog))
  "harbor.lsp: every catalog entry must declare non-empty binaries"; catalog;

  providers = {
    pkgs,
    rustToolchain ? null,
    rustProfile ? "nightly",
    gopls ? null,
  }: let
    coreLsp = self.lib.core.mkCoreLsp {inherit pkgs;};
    rustLsp = self.lib.rust.mkRustLsp {
      inherit pkgs;
      toolchainProfile = rustProfile;
    };
    # When sharing an active `programs.harbor.tools.rust` derivation, reuse it
    # directly so both surfaces point to the same store path; standalone mode
    # uses `mkRustLsp`'s `bin/rust-analyzer`-only wrapper.
    rustAnalyzer =
      if rustToolchain != null
      then rustToolchain
      else rustLsp.rust-analyzer;
    goLsp =
      if gopls != null
      then {inherit gopls;}
      else self.lib.go.mkGoLsp {inherit pkgs;};
    pythonLsp = self.lib.python.mkPythonLsp {inherit pkgs;};
    jsLsp = self.lib.javascript.mkJsLsp {inherit pkgs;};
    texLsp = self.lib.tex.mkTexLsp {inherit pkgs;};
    standaloneLsp = import ./standalone.nix {inherit self pkgs;};

    byOwner = {
      core = {inherit (coreLsp) nixd nil taplo;};
      rust = {
        rust-analyzer = rustAnalyzer;
        inherit (rustLsp) crates-lsp;
      };
      go = {inherit (goLsp) gopls;};
      python = {inherit (pythonLsp) basedpyright ruff ty pyright;};
      javascript = {inherit (jsLsp) typescript-language-server vtsls biome oxlint;};
      tex = {inherit (texLsp) texlab;};
      standalone = standaloneLsp;
    };
    standaloneCatalogNames = lib.sort builtins.lessThan (builtins.attrNames (lib.filterAttrs (_: entry: entry.owner == "standalone") checkedCatalog));
    standaloneProviderNames = lib.sort builtins.lessThan (builtins.attrNames standaloneLsp);
  in
    assert lib.assertMsg (standaloneCatalogNames == standaloneProviderNames)
    "harbor.lsp: standalone.nix keys (${lib.concatStringsSep ", " standaloneProviderNames}) must match standalone catalog entries (${lib.concatStringsSep ", " standaloneCatalogNames})";
      lib.mapAttrs (name: entry: byOwner.${entry.owner}.${name}) checkedCatalog;

  available = pkgs: providerSet: name:
    supported pkgs.stdenv.hostPlatform.system name
    && lib.meta.availableOn pkgs.stdenv.hostPlatform providerSet.${name};

  resolveSelection = {
    enable ? true,
    system,
    servers ? {},
    isSupported ? supported system,
  }:
    assert lib.assertMsg (lib.all (name: builtins.hasAttr name checkedCatalog) (builtins.attrNames servers))
    "harbor.lsp: unknown server selection"; let
      names = builtins.attrNames checkedCatalog;
      explicitDisable = name: (servers ? ${name}) && (servers.${name} ? enable) && !servers.${name}.enable;
      enabled = name: enable && !(explicitDisable name) && (servers.${name}.enable or (checkedCatalog.${name}.default && isSupported name));
      unsupported = lib.filter (name: enable && !(explicitDisable name) && enabled name && !(isSupported name)) names;
    in {
      selected = lib.filter (name: enabled name && isSupported name) names;
      inherit unsupported;
      unavailable = lib.filter (name: enable && !(explicitDisable name) && checkedCatalog.${name}.default && !(isSupported name)) names;
    };

  resolve = {
    pkgs,
    enable ? true,
    servers ? {},
    rustToolchain ? null,
    rustProfile ? "nightly",
    gopls ? null,
  }: let
    system = pkgs.stdenv.hostPlatform.system;
    defaults = providers {inherit pkgs rustToolchain rustProfile gopls;};
    isSupported = name:
      if servers ? ${name} && servers.${name} ? package
      then lib.meta.availableOn pkgs.stdenv.hostPlatform servers.${name}.package
      else available pkgs defaults name;
    selection = resolveSelection {inherit enable system servers isSupported;};
    resolved = lib.genAttrs selection.selected (name: let
      entry = checkedCatalog.${name};
      package = servers.${name}.package or defaults.${name};
    in {
      inherit (entry) owner binaries;
      inherit package;
    });
  in
    selection
    // {
      inherit resolved;
      packages = lib.unique (map (name: resolved.${name}.package) selection.selected);
    };

  mkEnv = {
    pkgs,
    name ? "harbor-lsp",
    servers ? {},
    rustToolchain ? null,
    rustProfile ? "nightly",
    gopls ? null,
  }: let
    res = resolve {
      inherit pkgs servers rustToolchain rustProfile gopls;
      enable = true;
    };
  in
    assert lib.assertMsg (res.unsupported == [])
    "harbor.lsp: unsupported on ${pkgs.stdenv.hostPlatform.system}: ${lib.concatStringsSep ", " res.unsupported}";
      pkgs.buildEnv {
        inherit name;
        paths = res.packages;
        pathsToLink = ["/bin"];
      };
in {
  catalog = checkedCatalog;
  inherit supported available providers resolveSelection resolve mkEnv;
}
