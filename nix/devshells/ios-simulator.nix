{
  pkgs,
  harborX86sim,
  sdkRelativePath ? "swiftpm/swift-sdks/darwin.artifactbundle/Developer/Platforms/iPhoneSimulator.platform/Developer/SDKs/iPhoneSimulator.sdk",
}: let
  inherit (pkgs.llvmPackages) clang-unwrapped llvm lld;
  target = "aarch64-apple-ios-sim";
  wrapper = tool: command:
    pkgs.writeShellScriptBin "${target}-${tool}" ''
      if [[ -z "''${SDKROOT:-}" || ! -f "$SDKROOT/usr/lib/libSystem.tbd" ]]; then
        echo 'iPhoneSimulator SDK unavailable; run harbor-x86sim setup sdk --xip PATH' >&2
        exit 3
      fi
      exec ${command} "$@"
    '';
  compiler = tool:
    wrapper tool ''      ${clang-unwrapped}/bin/${tool} \
            --target="arm64-apple-ios''${IPHONEOS_DEPLOYMENT_TARGET}-simulator" \
            -isysroot "$SDKROOT" -fuse-ld=${pkgs.lib.getBin lld}/bin/ld64.lld'';
  cc = compiler "clang";
  cxx = compiler "clang++";
  ar = wrapper "ar" "${pkgs.lib.getBin llvm}/bin/llvm-ar";
in
  assert pkgs.stdenv.hostPlatform.system == "x86_64-linux";
    pkgs.mkShellNoCC {
      packages = [harborX86sim clang-unwrapped llvm lld cc cxx ar];

      CC_aarch64_apple_ios_sim = "${cc}/bin/${target}-clang";
      CXX_aarch64_apple_ios_sim = "${cxx}/bin/${target}-clang++";
      AR_aarch64_apple_ios_sim = "${ar}/bin/${target}-ar";
      CARGO_TARGET_AARCH64_APPLE_IOS_SIM_LINKER = "${cc}/bin/${target}-clang";

      shellHook = ''
        export SDKROOT="''${XDG_CONFIG_HOME:-$HOME/.config}/harbor/x86sim/"${pkgs.lib.escapeShellArg sdkRelativePath}
        export IPHONEOS_DEPLOYMENT_TARGET="''${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
        export CFLAGS_aarch64_apple_ios_sim="--target=arm64-apple-ios''${IPHONEOS_DEPLOYMENT_TARGET}-simulator"
        export CXXFLAGS_aarch64_apple_ios_sim="$CFLAGS_aarch64_apple_ios_sim"
        printf -v BINDGEN_EXTRA_CLANG_ARGS_aarch64_apple_ios_sim '%s -isysroot %q' "$CFLAGS_aarch64_apple_ios_sim" "$SDKROOT"
        export BINDGEN_EXTRA_CLANG_ARGS_aarch64_apple_ios_sim
      '';
    }
