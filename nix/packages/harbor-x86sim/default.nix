{
  pkgs,
  lib,
  x86sim,
}: let
  sdkRelativePath = "swiftpm/swift-sdks/darwin.artifactbundle/Developer/Platforms/iPhoneSimulator.platform/Developer/SDKs/iPhoneSimulator.sdk";
  # The upstream launcher hash covers the native binary, not the FHS wrapper.
  integrity = pkgs.runCommand "x86sim-integrity" {} ''
    cd ${x86sim}
    sha256sum bin/x86sim share/x86sim/manifest.json > "$out"
  '';
in
  pkgs.writeShellApplication {
    name = "harbor-x86sim";
    runtimeInputs = [pkgs.bubblewrap pkgs.coreutils pkgs.jq pkgs.util-linux];
    passthru = {inherit sdkRelativePath;};
    text = ''
      readonly raw_root=${lib.escapeShellArg (toString x86sim)}
      readonly exec_env=${lib.getExe' x86sim.execEnv "x86sim-exec"}
      readonly integrity=${integrity}
      readonly package_version=${lib.escapeShellArg x86sim.manifest.version}
      readonly sdk_relative_path=${lib.escapeShellArg sdkRelativePath}
      ${lib.removePrefix "#!/usr/bin/env bash\n" (builtins.readFile ./harbor-x86sim.sh)}
    '';
    meta = {
      description = "Isolated x86sim provisioning and readiness checks";
      platforms = ["x86_64-linux"];
    };
  }
