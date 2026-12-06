# Standalone LSP package providers for language servers that have no Harbor
# submodule toolchain home. Submodule-owned LSPs (rust-analyzer, gopls,
# basedpyright, ruff, ty, pyright, typescript-language-server, vtsls, biome,
# oxlint, texlab, nixd, nil, taplo, crates-lsp) MUST NOT be defined here.
{
  self,
  pkgs,
}: {
  clangd = pkgs.clang-tools;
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
  pkl-lsp = self.inputs.nix-opencode-lsp.lib.mkPklLspReleasePackage {inherit pkgs;};
}
