# Standalone language servers that have no Harbor submodule home.
# Every attribute here MUST correspond 1-to-1 with `owner = "standalone"`
# entries in `nix/lsp/catalog.nix`.
{
  self,
  pkgs,
}: let
  rawPklLsp = self.inputs.nix-opencode-lsp.lib.mkPklLspReleasePackage {inherit pkgs;};
  # Older nix-opencode-lsp revisions copy the prebuilt Linux release binary
  # without repatching its foreign Nix store interpreter/RUNPATH. Repatch on
  # Linux against consumer glibc/libgcc so pkl-lsp runs in clean closures.
  pklLsp =
    if pkgs.stdenv.hostPlatform.isLinux
    then
      pkgs.stdenvNoCC.mkDerivation {
        pname = "pkl-lsp";
        version = rawPklLsp.version or "0.1.0";
        dontUnpack = true;
        nativeBuildInputs = [pkgs.autoPatchelfHook];
        buildInputs = [pkgs.stdenv.cc.cc.lib];
        installPhase = ''
          mkdir -p "$out/bin"
          cp "${rawPklLsp}/bin/pkl-lsp" "$out/bin/pkl-lsp"
          chmod 0755 "$out/bin/pkl-lsp"
        '';
        meta = (rawPklLsp.meta or {}) // {mainProgram = "pkl-lsp";};
      }
    else rawPklLsp;
  # Expose only `bin/clangd` from `clang-tools` so installing the LSP does not
  # export unrelated clang-* utilities onto system or user PATH.
  clangd =
    pkgs.runCommand "harbor-clangd-${pkgs.clang-tools.version or "0"}" {
      meta =
        (pkgs.clang-tools.meta or {})
        // {
          mainProgram = "clangd";
        };
      passthru.unwrapped = pkgs.clang-tools;
    } ''
      mkdir -p "$out/bin"
      ln -s "${pkgs.clang-tools}/bin/clangd" "$out/bin/clangd"
    '';
in {
  inherit clangd;
  inherit
    (pkgs)
    zls
    tinymist
    marksman
    markdown-oxide
    yaml-language-server
    dockerfile-language-server
    vscode-langservers-extracted
    bash-language-server
    lua-language-server
    just-lsp
    terraform-ls
    helm-ls
    postgres-language-server
    sqls
    ;
  pkl-lsp = pklLsp;
}
