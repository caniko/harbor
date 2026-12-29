{
  pkgs,
  x86sim,
  harborX86sim,
}: let
  inherit (pkgs) lib;
  cli = lib.getExe' harborX86sim "harbor-x86sim";
  shell = import ../devshells/ios-simulator.nix {inherit pkgs harborX86sim;};
  manifest = "${x86sim}/share/x86sim/manifest.json";
  manifestSha256 = builtins.hashFile "sha256" ../packages/x86sim/manifest.json;
in
  pkgs.runCommand "x86sim-offline" {nativeBuildInputs = [pkgs.jq];} ''
    set -eu
    umask 077
    test -x ${lib.getExe' x86sim "x86sim"}
    test -x ${cli}
    printf '%s  %s\n' ${lib.escapeShellArg manifestSha256} ${lib.escapeShellArg manifest} | sha256sum --check --strict -

    export HOME="$TMPDIR/home"
    export XDG_DATA_HOME="$HOME/data" XDG_CONFIG_HOME="$HOME/config"
    export XDG_CACHE_HOME="$HOME/cache" XDG_RUNTIME_DIR="$HOME/run"
    mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"

    # Refuse to run against an existing host /opt, including a dangling link.
    noOpt() {
      test ! -e /opt
      test ! -L /opt
    }
    noOpt
    inspect() {
      local result=$1 expected=$2 status=0
      shift 2
      ${pkgs.strace}/bin/strace -f -qq -s 256 -o probes -e trace=socket,execve,unshare \
        ${cli} "$@" --json > "$result" || status=$?
      test "$status" = "$expected" || { cat "$result" >&2; exit 1; }
      if grep -Eq 'socket\(AF_INET|"(serve|setup|fetch|update|start)"' probes; then
        echo 'unexpected network, provisioning or service operation' >&2
        exit 1
      fi
      test "$(wc -l < "$result")" = 1
    }
    inspect doctor.json 0 doctor --offline
    # Both FHS launches must inherit a successfully isolated network namespace.
    # Match the unshare and execve in the same process, not merely a quiet trace.
    awk '
      /unshare\(.*CLONE_NEWNET.*\) += 0$/ { isolated[$1] = 1 }
      index($0, "execve(\"${lib.getExe x86sim}\",") && / = 0$/ {
        if (!isolated[$1]) exit 1
        if (index($0, "\"--version\"")) version++
        if (index($0, "\"check\", \"--json\"")) checks++
      }
      END { if (version != 1 || checks != 1) exit 1 }
    ' probes
    test ! -e "$XDG_DATA_HOME/harbor"
    test ! -e "$XDG_CACHE_HOME/harbor"
    test ! -e "$XDG_CONFIG_HOME/harbor"
    jq -es '
      length == 1 and (.[0] |
        .schema == 1 and (.version | type == "string" and length > 0) and
        .packageReady == true and .buildReady == false and
        .runtimeReady == false and .hubReady == false and
        [.checks[].id] == ["package", "toolchain", "sdk", "runtime", "hub"] and
        .checks[0].status == "ok" and
        (.checks[1].status == "ok" or .checks[1].status == "unavailable") and
        all(.checks[2:][]; .status == "unavailable") and
        .blockers == [.checks[] | select(.status != "ok").id])
    ' doctor.json >/dev/null

    inspect hub.json 3 hub status
    jq -es 'length == 1 and (.[0] | .schema == 1 and .hubReady == false and
      .blockers == ["runtime", "hub"])' hub.json >/dev/null
    inspect live.json 3 doctor
    inspect empty.json 0 device list
    jq -e '.devices == []' empty.json >/dev/null
    test ! -e "$XDG_DATA_HOME/harbor"
    test ! -e "$XDG_CACHE_HOME/harbor"
    test ! -e "$XDG_CONFIG_HOME/harbor"
    test ! -e "$XDG_RUNTIME_DIR/harbor-x86sim"

    # A missing authorization must stop setup before any download. Deny
    # sockets even in a non-sandboxed build and reject network attempts.
    credentials="$XDG_CONFIG_HOME/harbor/x86sim/credentials"
    mkdir -p "$(dirname "$credentials")"
    runtimeProbe() {
      status=0
      ${pkgs.strace}/bin/strace -f -qq -o sockets -e trace=socket -e inject=socket:error=EACCES \
        ${cli} setup runtime --build 22A1 >setup.out || status=$?
      test ! -s setup.out
      if grep -q 'socket(AF_INET' sockets; then
        echo 'runtime setup attempted network access without authorization' >&2
        exit 1
      fi
    }
    test ! -e "$credentials"
    runtimeProbe
    test "$status" = 3
    test ! -e "$credentials"

    # An unsafe file is broken configuration, not absent provisioning.
    install -m 0644 /dev/null "$credentials"
    runtimeProbe
    test "$status" = 2
    rm "$credentials"
    status=0
    ${cli} exec -- x86sim update || status=$?
    test "$status" = 2
    # Exercise the real FHS guard; the wrapper fixture alone cannot catch
    # overmatching a device name or allowing a nested installer.
    ${lib.getExe x86sim} device create --help --name update > /dev/null
    for args in "update" "aot update" "aot setup install-missing"; do
      status=0
      ${lib.getExe x86sim} $args || status=$?
      test "$status" = 2
    done
    test ! -e "$XDG_RUNTIME_DIR/harbor-x86sim-hub"
    # Check the real toolchain prerequisites, not the builder's host packages.
    unset PKG_CONFIG_PATH
    ${lib.getExe x86sim} dev status --json > dev.json
    jq -e '[.pieces[] | select(.id == "packages") | .state] == ["ok"]' dev.json

    # Exercise upstream's real device parser, metadata writer and inventory
    # without fetching an Apple image or booting a device.
    mkdir -p "$XDG_DATA_HOME/harbor/x86sim/runtimes/ios-26.1-23B1-arm64/RuntimeRoot"
    ${cli} device create --model "iPhone 17 Pro" --name "Test Phone" --runtime 23B1 --json > created.json
    data="$XDG_DATA_HOME/harbor/x86sim"
    printf 'unchanged' > "$data/.launch.lock"
    rm "$data/cli"
    ${cli} device list --json > devices.json
    test "$(cat "$data/.launch.lock")" = unchanged
    test ! -L "$data/cli"
    jq -es '.[0].device as $d | $d.name == "Test Phone" and $d.runtime == "23B1" and
      $d.state == "stopped" and ($d.udid | length == 36) and .[1].devices == [$d]' created.json devices.json

    # Clang --version requires the shell's SDK marker, not Apple contents.
    sdk="$XDG_CONFIG_HOME/harbor/x86sim/${harborX86sim.sdkRelativePath}"
    mkdir -p "$sdk/usr/lib"
    touch "$sdk/usr/lib/libSystem.tbd"
    export SDKROOT="$sdk" IPHONEOS_DEPLOYMENT_TARGET=15.0
    ${cli} exec -- ${shell.CC_aarch64_apple_ios_sim} --version > clang.txt
    grep -q 'clang version' clang.txt

    # AssetKit resolves these converters on the native launcher's FHS PATH.
    ${cli} exec -- /bin/sh -ec '
      export PATH=/usr/bin:/bin
      echo "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>" |
        rsvg-convert --format=pdf > asset.pdf
      pdftocairo -png -singlefile asset.pdf asset
      test -s asset.png
      command -v heif-dec || command -v heif-convert
    '

    # Like downloaded Swift, this ELF needs a conventional Linux loader.
    swift="$data/x86sim-dev/swift/usr/bin/swift"
    install -Dm755 ${pkgs.bash}/bin/bash "$swift"
    ${pkgs.patchelf}/bin/patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 "$swift"
    ${cli} exec -- swift -c 'printf "%s\n" "$1"' _ 'literal * ;' > argv.txt
    test "$(cat argv.txt)" = 'literal * ;'
    ${cli} exec -- x86sim --version > version.txt
    grep -Fx 'x86Sim ${x86sim.manifest.version}' version.txt
    status=0
    ${cli} exec -- env x86sim update || status=$?
    test "$status" = 2
    noOpt
    touch "$out"
  ''
