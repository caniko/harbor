{self}: {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.harbor-x86sim-hub;
  runHub = pkgs.writeShellScript "harbor-x86sim-hub" ''
    # Keep provisioning visible to Harbor, but give the server a transient home.
    # Its startup output may contain both the selected fallback port and a token.
    exec ${pkgs.coreutils}/bin/env -i \
      PATH="${pkgs.coreutils}/bin" HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
      XDG_DATA_HOME="''${XDG_DATA_HOME:-$HOME/.local/share}" \
      XDG_CONFIG_HOME="''${XDG_CONFIG_HOME:-$HOME/.config}" \
      XDG_CACHE_HOME="''${XDG_CACHE_HOME:-$HOME/.cache}" \
      ${lib.getExe' cfg.package "harbor-x86sim"} exec -- \
      ${pkgs.coreutils}/bin/env HOME="$PWD" XDG_RUNTIME_DIR="$PWD" XDG_CONFIG_HOME="$PWD" XDG_STATE_HOME="$PWD" \
      x86sim serve run --listen 127.0.0.1:7380 --require-token >hub.state 2>&1
  '';
in {
  options.services.harbor-x86sim-hub = {
    enable = lib.mkEnableOption "the local Harbor x86sim hub";
    package = lib.mkPackageOption self.packages.${pkgs.stdenv.hostPlatform.system} "harbor-x86sim" {
      pkgsText = "harbor.packages.\${system}";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.user.services.harbor-x86sim-hub = {
      Unit = {
        Description = "Harbor x86sim hub";
        StartLimitIntervalSec = 60;
        StartLimitBurst = 3;
      };
      Service = {
        Type = "exec";
        ExecStart = "${runHub}";
        UMask = "0077";
        RuntimeDirectory = "harbor-x86sim-hub";
        RuntimeDirectoryMode = "0700";
        RuntimeDirectoryPreserve = "no";
        WorkingDirectory = "%t/harbor-x86sim-hub";
        StandardOutput = "null";
        StandardError = "null";
        Restart = "on-failure";
        RestartSec = 5;
      };
      Install.WantedBy = ["default.target"];
    };
  };
}
