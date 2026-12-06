# Entrypoint for source-only (`flake = false`) consumers (such as Canix) that
# pin Harbor component flakes individually instead of evaluating Harbor's full
# monorepo flake graph.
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
  texLib =
    if harbor-tex != null
    then harbor-tex.lib
    else import ../../components/tex/lib {inherit nixpkgs harbor-meta;};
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
