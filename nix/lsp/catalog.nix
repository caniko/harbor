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
    command,
    extensions,
    systems ? portable,
    default ? true,
  }: {
    inherit owner binaries command extensions systems default;
  };
in {
  # --- Submodule-owned: core (harbor-meta) ---
  nixd = server "core" {
    binaries = ["nixd"];
    command = ["nixd"];
    extensions = [".nix"];
  };
  nil = server "core" {
    binaries = ["nil"];
    command = ["nil"];
    extensions = [".nix"];
  };
  taplo = server "core" {
    binaries = ["taplo"];
    command = ["taplo" "lsp" "stdio"];
    extensions = [".toml"];
  };

  # --- Submodule-owned: rust (harbor-rs) ---
  rust-analyzer = server "rust" {
    binaries = ["rust-analyzer"];
    command = ["rust-analyzer"];
    extensions = [".rs"];
  };
  crates-lsp = server "rust" {
    binaries = ["crates-lsp"];
    command = ["crates-lsp"];
    extensions = ["Cargo.toml"];
  };

  # --- Submodule-owned: go (harbor-go) ---
  gopls = server "go" {
    binaries = ["gopls"];
    command = ["gopls"];
    extensions = [".go" ".gomod" ".gowork" ".gotmpl"];
    systems = goSystems;
  };

  # --- Submodule-owned: python (harbor-py) ---
  basedpyright = server "python" {
    binaries = ["basedpyright" "basedpyright-langserver"];
    command = ["basedpyright-langserver" "--stdio"];
    extensions = [".py" ".pyi"];
  };
  ruff = server "python" {
    binaries = ["ruff"];
    command = ["ruff" "server"];
    extensions = [".py" ".pyi"];
  };
  ty = server "python" {
    binaries = ["ty"];
    command = ["ty" "server"];
    extensions = [".py" ".pyi"];
  };
  pyright = server "python" {
    binaries = ["pyright" "pyright-langserver"];
    command = ["pyright-langserver" "--stdio"];
    extensions = [".py" ".pyi"];
    # basedpyright + ruff + ty are Harbor's defaults; pyright remains opt-in.
    default = false;
  };

  # --- Submodule-owned: javascript (harbor-js) ---
  typescript-language-server = server "javascript" {
    binaries = ["typescript-language-server"];
    command = ["typescript-language-server" "--stdio"];
    extensions = [".ts" ".tsx" ".mts" ".cts" ".js" ".jsx" ".mjs" ".cjs"];
  };
  vtsls = server "javascript" {
    binaries = ["vtsls"];
    command = ["vtsls" "--stdio"];
    extensions = [".ts" ".tsx" ".mts" ".cts" ".js" ".jsx" ".mjs" ".cjs"];
  };
  biome = server "javascript" {
    binaries = ["biome"];
    command = ["biome" "lsp-proxy"];
    extensions = [".ts" ".tsx" ".js" ".jsx" ".json" ".jsonc" ".css"];
  };
  oxlint = server "javascript" {
    binaries = ["oxlint"];
    command = ["oxlint" "--lsp"];
    extensions = [".ts" ".tsx" ".mts" ".cts" ".js" ".jsx" ".mjs" ".cjs"];
  };

  # --- Submodule-owned: tex (harbor-tex) ---
  texlab = server "tex" {
    binaries = ["texlab"];
    command = ["texlab"];
    extensions = [".tex" ".bib"];
  };

  # --- Standalone (no Harbor submodule home) ---
  clangd = server "standalone" {
    binaries = ["clangd"];
    command = ["clangd"];
    extensions = [".c" ".h" ".cc" ".cpp" ".cxx" ".hh" ".hpp" ".hxx"];
  };
  zls = server "standalone" {
    binaries = ["zls"];
    command = ["zls"];
    extensions = [".zig" ".zon"];
  };
  tinymist = server "standalone" {
    binaries = ["tinymist"];
    command = ["tinymist"];
    extensions = [".typ"];
  };
  marksman = server "standalone" {
    binaries = ["marksman"];
    command = ["marksman" "server"];
    extensions = [".md" ".markdown"];
  };
  markdown-oxide = server "standalone" {
    binaries = ["markdown-oxide"];
    command = ["markdown-oxide"];
    extensions = [".md" ".markdown"];
  };
  yaml-language-server = server "standalone" {
    binaries = ["yaml-language-server"];
    command = ["yaml-language-server" "--stdio"];
    extensions = [".yaml" ".yml"];
  };
  dockerfile-language-server = server "standalone" {
    binaries = ["docker-langserver"];
    command = ["docker-langserver" "--stdio"];
    extensions = ["Dockerfile"];
  };
  vscode-langservers-extracted = server "standalone" {
    binaries = [
      "vscode-json-language-server"
      "vscode-html-language-server"
      "vscode-css-language-server"
      "vscode-eslint-language-server"
      "vscode-markdown-language-server"
    ];
    command = ["vscode-json-language-server" "--stdio"];
    extensions = [".json" ".jsonc" ".html" ".css" ".scss" ".less"];
  };
  bash-language-server = server "standalone" {
    binaries = ["bash-language-server"];
    command = ["bash-language-server" "start"];
    extensions = [".sh" ".bash"];
  };
  lua-language-server = server "standalone" {
    binaries = ["lua-language-server"];
    command = ["lua-language-server"];
    extensions = [".lua"];
  };
  just-lsp = server "standalone" {
    binaries = ["just-lsp"];
    command = ["just-lsp"];
    extensions = ["justfile" ".just"];
  };
  terraform-ls = server "standalone" {
    binaries = ["terraform-ls"];
    command = ["terraform-ls" "serve"];
    extensions = [".tf" ".tfvars"];
  };
  helm-ls = server "standalone" {
    binaries = ["helm_ls"];
    command = ["helm_ls" "serve"];
    extensions = [".yaml" ".yml" ".tpl"];
  };
  postgres-language-server = server "standalone" {
    binaries = ["postgres-language-server"];
    command = ["postgres-language-server" "lsp-proxy"];
    extensions = [".sql"];
  };
  sqls = server "standalone" {
    binaries = ["sqls"];
    command = ["sqls"];
    extensions = [".sql"];
  };
  pkl-lsp = server "standalone" {
    binaries = ["pkl-lsp"];
    command = ["pkl-lsp" "--stdio"];
    extensions = [".pkl"];
  };
}
