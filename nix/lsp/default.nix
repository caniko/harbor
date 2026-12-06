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
    system = pkgs.stdenv.hostPlatform.system;
    coreLsp = self.lib.core.mkCoreLsp {inherit pkgs;};
    rustLsp = self.lib.rust.mkRustLsp {
      inherit pkgs;
      toolchain =
        if rustToolchain != null
        then {rustToolchain = rustToolchain;}
        else null;
      toolchainProfile = rustProfile;
    };
    goLsp =
      if gopls != null
      then {inherit gopls;}
      else if (self.packages.${system} or {}) ? go-gopls
      then {gopls = self.packages.${system}.go-gopls;}
      else self.lib.go.mkGoLsp {inherit pkgs;};
    pythonLsp = self.lib.python.mkPythonLsp {inherit pkgs;};
    jsLsp = self.lib.javascript.mkJsLsp {inherit pkgs;};
    texLsp = self.lib.tex.mkTexLsp {inherit pkgs;};
    standaloneLsp = import ./standalone.nix {inherit self pkgs;};

    byOwner = {
      core = {inherit (coreLsp) nixd nil taplo;};
      rust = {inherit (rustLsp) rust-analyzer crates-lsp;};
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

  resolveSelection = {
    enable ? true,
    system,
    servers ? {},
  }:
    assert lib.assertMsg (lib.all (name: builtins.hasAttr name checkedCatalog) (builtins.attrNames servers))
    "harbor.lsp: unknown server selection"; let
      names = builtins.attrNames checkedCatalog;
      enabled = name: enable && (servers.${name}.enable or (checkedCatalog.${name}.default && supported system name));
      unsupported = lib.filter (name: enable && !(supported system name) && enabled name) names;
    in {
      selected = lib.filter (name: enabled name && supported system name) names;
      inherit unsupported;
      unavailable = lib.filter (name: enable && checkedCatalog.${name}.default && !(supported system name)) names;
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
    selection = resolveSelection {inherit enable system servers;};
    defaults = providers {inherit pkgs rustToolchain rustProfile gopls;};
    resolved = lib.genAttrs selection.selected (name: let
      entry = checkedCatalog.${name};
      package = servers.${name}.package or defaults.${name};
    in {
      inherit (entry) owner binaries command extensions;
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
  inherit supported providers resolveSelection resolve mkEnv;
}
