# Declarative catalog of Harbor-curated system-level language servers.
#
# Ownership invariant:
# - `owner` naming a Harbor component (`core`, `rust`, `go`, `python`,
#   `javascript`, `tex`) MUST resolve its package through that submodule's
#   toolchain / `mk*Lsp` helper.
# - `owner = "standalone"` is reserved for language servers that have no
#   Harbor submodule home; those live directly in `nix/lsp/standalone.nix`.
let
  portable = ["x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin"];
  goSystems = ["x86_64-linux" "aarch64-linux" "aarch64-darwin"];
  server = owner: {
    binaries,
    systems ? portable,
    default ? true,
  }: {
    inherit owner binaries systems default;
  };
in {
  # --- Submodule-owned: core (harbor-meta) ---
  nixd = server "core" {binaries = ["nixd"];};
  nil = server "core" {binaries = ["nil"];};
  taplo = server "core" {binaries = ["taplo"];};

  # --- Submodule-owned: rust (harbor-rs) ---
  rust-analyzer = server "rust" {binaries = ["rust-analyzer"];};
  crates-lsp = server "rust" {binaries = ["crates-lsp"];};

  # --- Submodule-owned: go (harbor-go) ---
  gopls = server "go" {
    binaries = ["gopls"];
    systems = goSystems;
  };

  # --- Submodule-owned: python (harbor-py) ---
  basedpyright = server "python" {binaries = ["basedpyright" "basedpyright-langserver"];};
  ruff = server "python" {binaries = ["ruff"];};
  ty = server "python" {binaries = ["ty"];};
  pyright = server "python" {
    binaries = ["pyright" "pyright-langserver"];
    # basedpyright + ruff + ty are Harbor's defaults; pyright remains opt-in.
    default = false;
  };

  # --- Submodule-owned: javascript (harbor-js) ---
  typescript-language-server = server "javascript" {binaries = ["typescript-language-server"];};
  vtsls = server "javascript" {binaries = ["vtsls"];};
  biome = server "javascript" {binaries = ["biome"];};
  oxlint = server "javascript" {binaries = ["oxlint"];};

  # --- Submodule-owned: tex (harbor-tex) ---
  texlab = server "tex" {binaries = ["texlab"];};

  # --- Standalone (no Harbor submodule home) ---
  clangd = server "standalone" {binaries = ["clangd"];};
  zls = server "standalone" {binaries = ["zls"];};
  tinymist = server "standalone" {binaries = ["tinymist"];};
  marksman = server "standalone" {binaries = ["marksman"];};
  markdown-oxide = server "standalone" {binaries = ["markdown-oxide"];};
  yaml-language-server = server "standalone" {binaries = ["yaml-language-server"];};
  dockerfile-language-server = server "standalone" {binaries = ["docker-langserver"];};
  vscode-langservers-extracted = server "standalone" {
    binaries = [
      "vscode-json-language-server"
      "vscode-html-language-server"
      "vscode-css-language-server"
      "vscode-eslint-language-server"
      "vscode-markdown-language-server"
    ];
  };
  bash-language-server = server "standalone" {binaries = ["bash-language-server"];};
  lua-language-server = server "standalone" {binaries = ["lua-language-server"];};
  just-lsp = server "standalone" {binaries = ["just-lsp"];};
  terraform-ls = server "standalone" {binaries = ["terraform-ls"];};
  helm-ls = server "standalone" {binaries = ["helm_ls"];};
  postgres-language-server = server "standalone" {binaries = ["postgres-language-server"];};
  sqls = server "standalone" {binaries = ["sqls"];};
  pkl-lsp = server "standalone" {binaries = ["pkl-lsp"];};
}
