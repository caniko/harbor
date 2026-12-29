{
  pkgs,
  lib ? pkgs.lib,
  ...
}: let
  manifest = builtins.fromJSON (builtins.readFile ./manifest.json);
  inherit (manifest) version artifact;
  launcher = "tools/launcher/target/release/x86sim";
  src = pkgs.fetchurl {
    url = "https://github.com/x86sim/x86sim/releases/download/v${version}/${artifact}";
    sha256 = manifest.appimageSha256;
  };
  payload =
    pkgs.runCommand "x86sim-payload-${version}" {
      nativeBuildInputs = [pkgs.squashfsTools];
    } ''
      set -euo pipefail
      unsquashfs -no-progress -no-xattrs -processors "$NIX_BUILD_CORES" \
        -offset ${toString manifest.squashfsOffset} -d unpack ${src} usr/share/x86sim
      s=$PWD/unpack/usr/share/x86sim
      test "$(cat "$s/VERSION")" = '${version}'
      chmod -R u+w,ug-s "$s"
      mv "$s/payload" "$out"

      # Hash the original payload before adding the other AppDir resources.
      cd "$out"
      find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > "$s/payload.sha256"
      echo '${manifest.payloadSha256}  '"$s/payload.sha256" | sha256sum -c -
      echo '${manifest.launcherSha256}  ${launcher}' | sha256sum -c -
      mv "$s"/{payload.sha256,VERSION,DARLING_ID,NOTICE,bin,licenses,webinspector,darling} .

      # Reproduce only AppRun's userns layout. Never ship the system installer.
      mkdir -p darling-userns/bin
      install -m755 "$s/darling-userns.sh" darling-userns/bin/darling
      ln -s ../../darling/bin/darlingserver darling-userns/bin/darlingserver
      ln -s ../darling/libexec darling-userns/libexec
      cp DARLING_ID darling-userns/.x86sim-complete
      touch darling-userns/.x86sim-userns
    '';
in
  if pkgs.stdenv.hostPlatform.system != "x86_64-linux"
  then throw "x86sim supports only x86_64-linux"
  else import ./fhs-env.nix {inherit pkgs lib manifest payload launcher;}
