# Entrypoint for source-only (`flake = false`) consumers (such as Canix) that
# pin Harbor component flakes individually instead of evaluating Harbor's full
# monorepo flake graph.
#
# Pass `harbor-tex` explicitly, or fetch the `harbor` source with
# `submodules = true` (`&submodules=1`) so `components/tex/lib` is present.
{
  lib,
  nixpkgs,
  harbor-meta,
  harbor-rs,
  harbor-py,
  harbor-js,
  harbor-go,
  nix-opencode-lsp,
  harbor-tex ? null,
}: let
  texLibPath = ../../components/tex/lib;
  texLib =
    if harbor-tex != null
    then harbor-tex.lib
    else
      assert lib.assertMsg (builtins.pathExists texLibPath)
      "harbor.lsp/from-inputs: pass harbor-tex explicitly or fetch harbor with submodules = true";
        import texLibPath {inherit nixpkgs harbor-meta;};
  harborSelf = {
    lib = {
      core = harbor-meta.lib;
      rust = harbor-rs.lib;
      python = harbor-py.lib;
      javascript = harbor-js.lib;
      go = harbor-go.lib;
      tex = texLib;
      lsp = import ./. {
        inherit lib;
        self = harborSelf;
      };
    };
    inputs = {inherit nix-opencode-lsp;};
    packages = {};
  };
in {
  lib = harborSelf.lib.lsp;
  nixosModule = import ../modules/lsp.nix {
    self = harborSelf;
    kind = "nixos";
  };
  homeManagerModule = import ../modules/lsp.nix {
    self = harborSelf;
    kind = "home";
  };
}
