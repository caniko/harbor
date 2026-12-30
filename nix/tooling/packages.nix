{
  self,
  pkgs,
  config,
}: let
  cfg = config.programs.harbor;
  system = pkgs.stdenv.hostPlatform.system;
  coreLsp = self.lib.core.mkCoreLsp {inherit pkgs;};
  pythonLsp = self.lib.python.mkPythonLsp {inherit pkgs;};
  jsLsp = self.lib.javascript.mkJsLsp {inherit pkgs;};
  texLsp = self.lib.tex.mkTexLsp {inherit pkgs;};
  rust =
    (self.lib.rust.mkRustLsp {
      inherit pkgs;
      toolchainProfile = cfg.settings.rust.profile;
    }).toolchain;
  goLsp = self.lib.go.mkGoLsp {inherit pkgs;};
  android = assert pkgs.lib.assertMsg
  (cfg.settings.android.platformVersions != [] && cfg.settings.android.buildToolsVersions != [] && cfg.settings.android.ndkVersions != [])
  "harbor: configure settings.android platformVersions, buildToolsVersions and ndkVersions, or override tools.android.package";
    self.lib.android.mkAndroidSdk ({inherit pkgs;} // cfg.settings.android);
  ntt = assert pkgs.lib.assertMsg
  (cfg.settings.ntt.pinsFile != null && cfg.settings.ntt.rustToolchain != null)
  "harbor: configure settings.ntt.pinsFile and rustToolchain, or override tools.ntt.package";
    self.lib.blockchain.ntt.mkNtt {
      inherit pkgs;
      pins = builtins.fromJSON (builtins.readFile cfg.settings.ntt.pinsFile);
      anchorRustToolchain = cfg.settings.ntt.rustToolchain;
    };
in {
  harbor-opencode = self.lib.core.opencode.mkCli {
    inherit pkgs;
    profiles = pkgs.lib.optionalAttrs cfg.tools.rust.enable self.lib.rust.opencodeRust.profiles;
  };
  inherit (pkgs) treefmt sccache uv nodejs bun gradle pandoc mdbook foundry solc;
  inherit (coreLsp) nixd taplo;
  inherit (pythonLsp) ruff pyright;
  inherit (texLsp) texlab;
  rust = rust.rustToolchain;
  harbor-rs = self.packages.${system}.rust-harbor-rs;
  harbor-ci = self.packages.${system}.rust-harbor-ci;
  python = pkgs.python313;
  node = pkgs.nodejs;
  pnpm =
    (self.lib.javascript.node.mkNodeToolchain {
      inherit pkgs;
      nodejs = cfg.tools.node.package;
      # The retained Intel package set predates pnpm's security fixes. Reuse
      # the shared pin's maintained builder with the consumer's native Node.
      pnpm = (pkgs.callPackage (self.inputs.nixpkgs + "/pkgs/development/tools/pnpm") {}).pnpm_10.override {
        nodejs-slim = cfg.tools.node.package;
      };
    }).pnpm;
  typescript = jsLsp.typescript-language-server;
  go = self.packages.${system}.go-go;
  gopls = goLsp.gopls;
  golangci-lint = self.packages.${system}.go-golangci-lint;
  android = android.androidsdk;
  android-device = self.lib.android.mkAndroidDeviceTools {
    inherit pkgs;
    adbPackage =
      if cfg.tools.android.enable
      then cfg.tools.android.package
      else null;
  };
  cargo-ndk = pkgs.cargo-ndk;
  jdk = pkgs.jdk21;
  texlive = self.lib.tex.mkTexlive {
    inherit pkgs;
    profile = cfg.settings.tex.profile;
  };
  anx-pandoc = self.packages.${system}.tex-anx-plugin-pandoc;
  anx-zenodo = self.packages.${system}.tex-anx-plugin-zenodo;
  database = self.packages.${system}.database-harbor-db;
  anchor = self.packages.${system}.solana-anchor;
  solana = self.packages.${system}.solana-solana-cli;
  cargo-build-sbf = self.packages.${system}.solana-cargo-build-sbf;
  ntt = pkgs.buildEnv {
    name = "harbor-ntt-toolchain";
    paths = ntt.fragment.packages;
    pathsToLink = ["/bin"];
  };
  llm = self.packages.${system}.llm-default;
  cad = self.packages.${system}.cad-default;
  freecad = self.packages.${system}.cad-gui;
  blender = pkgs.blender;
  openpencil = self.packages.${system}.open-pencil-cli;
  inherit (self.packages.${system}) x86sim harbor-x86sim;
  macos-sdk = pkgs.callPackage ../../components/rust/nix/validate-macos-sdk.nix {};
}
