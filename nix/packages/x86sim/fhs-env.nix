{
  pkgs,
  lib,
  manifest,
  payload,
  launcher,
}: let
  native = pkgs.writeShellScriptBin "x86sim" ''
    set -euo pipefail
    export PATH=${payload}/bin:/usr/bin:/bin
    unset APPIMAGE APPDIR ARGV0 OWD APPIMAGE_EXTRACT_AND_RUN APPIMAGE_UPDATE_INFORMATION \
      X86SIM_APPIMAGE X86SIM_UPDATE_TARGET X86SIM_REFRESH_PAYLOAD \
      X86SIM_DARLING_STAGE X86SIM_DARLING_ROOT X86SIM_DARLING X86SIM_DARLING_BUILD
    case "''${X86SIM_DARLING_MODE:-userns}" in
      userns|auto) ;;
      *) echo 'x86sim: only unprivileged userns Darling is supported' >&2; exit 2 ;;
    esac
    export X86SIM_DARLING_MODE=userns A64_PREFIX_HEAL=0
    # Inspect the command path, not operands such as a device named "update".
    skipValue=false
    for arg in "$@"; do
      if $skipValue; then skipValue=false; continue; fi
      case "$arg" in
        update|upgrade|self-update|self-install|--update|--self-update|--self-install|install-desktop|uninstall-desktop|--install-desktop)
          echo 'x86sim: updates and desktop installation are disabled by Harbor' >&2; exit 2 ;;
        install-darling|darling-install|install-missing|--install-darling)
          echo 'x86sim: privileged installation is disabled by Harbor' >&2; exit 2 ;;
        --jc|--device) skipValue=true ;;
        -*|aot|setup|serve|dev|self) ;;
        *) break ;;
      esac
    done

    export X86SIM_APP=${payload} X86SIM_VERSION=${manifest.version}
    (
      cd "$X86SIM_APP"
      test "$(cat VERSION)" = "$X86SIM_VERSION"
      # The version probe checks the full payload; normal calls verify only the CLI.
      case "''${1:-}" in
        version|--version|-V)
          echo '${manifest.payloadSha256}  payload.sha256' | sha256sum --quiet -c -
          sha256sum --quiet -c payload.sha256 ;;
        *) echo '${manifest.launcherSha256}  ${launcher}' | sha256sum --quiet -c - ;;
      esac
    )
    # Package inspection must not create user state or run the installer.
    case "''${1:-}" in
      version|--version|-V) exec "$X86SIM_APP/${launcher}" "$@" ;;
      check) test -r /usr/lib/libvulkan.so.1 ;;
    esac
    X86SIM_DARLING_ID=$(cat "$X86SIM_APP/DARLING_ID")
    export X86SIM_DARLING_ID
    export X86SIM_ROOT="''${X86SIM_DATA:-''${XDG_DATA_HOME:-$HOME/.local/share}/harbor/x86sim}"
    export X86SIM_SCRATCH="''${X86SIM_CACHE:-''${XDG_CACHE_HOME:-$HOME/.cache}/harbor/x86sim}"
    umask 077
    mkdir -p "$X86SIM_ROOT"/{runtimes,var} "$X86SIM_SCRATCH"
    # Darling resolves relative links below /Volumes/SystemRoot.
    (
      cd "$X86SIM_ROOT"
      flock 9
      for name in cli host linux tools tests darling-prefix; do
        target=$X86SIM_APP/$name
        if [[ $name == darling-prefix ]]; then target=$X86SIM_APP/darling-userns; fi
        if [[ -e $name && ! -L $name ]]; then
          echo "x86sim: refusing to replace $X86SIM_ROOT/$name" >&2; exit 1
        fi
        if [[ ! $name -ef $target ]]; then ln -srfT "$target" "$name"; fi
      done
    ) 9>"$X86SIM_ROOT/.launch.lock"
    exec "$X86SIM_APP/${launcher}" "$@"
  '';
  fhs = {
    inherit (manifest) version;
    # Reserve /opt in the FHS tree so bwrap never imports the host directory.
    extraBuildCommands = ''mkdir -p "$out/opt"'';
    extraBwrapArgs = ["--tmpfs /opt"];
    targetPkgs = p:
      with p; [
        bash
        coreutils
        findutils
        gnugrep
        gnused
        gawk
        util-linux
        iproute2
        procps
        file
        git
        curl
        cacert
        zip
        unzip
        gnutar
        gzip
        rsync
        python3
        (lib.getDev python3)
        gcc
        stdenv.cc.cc.lib
        glibc.dev
        linuxHeaders
        binutils
        clang
        llvm
        lld
        gnumake
        cmake
        ninja
        pkg-config
        libimobiledevice
        libimobiledevice-glue
        libplist
        libusbmuxd
        libx11
        libxext
        libxrender
        libxrandr
        libxcursor
        libxi
        libxtst
        libxfixes
        libxcb
        libxcomposite
        libxdamage
        libxinerama
        libxkbcommon
        libGL
        vulkan-loader
        alsa-lib
        openssl
        zlib
        zstd
        xz
        bzip2
        libxml2
        libxslt
        (lib.getBin librsvg)
        (lib.getBin poppler-utils)
        (lib.getBin libheif)
        libedit
        ncurses
        sqlite
        icu
        libuuid
        libbsd
        libunwind
        libffi
        z3
        tzdata
      ];
    extraOutputsToInstall = ["dev"];
  };
  mkFHS = attrs: pkgs.buildFHSEnv (fhs // attrs);
  execEnv = mkFHS {
    pname = "x86sim-exec";
    runScript = pkgs.writeShellScript "x86sim-exec" ''
      set -eu
      # Use the guarded native command without nesting a second FHS sandbox.
      export PATH=${native}/bin:$HARBOR_EXEC_PATH:/usr/bin:/bin
      unset HARBOR_EXEC_PATH
      exec -- "$@"
    '';
  };
in
  mkFHS {
    pname = "x86sim";
    runScript = "${native}/bin/x86sim";
    extraInstallCommands = ''
      install -Dm644 ${./manifest.json} "$out/share/x86sim/manifest.json"
    '';
    passthru = {inherit payload manifest execEnv;};
    meta = {
      description = "Pinned x86Sim launcher with unprivileged Darling";
      mainProgram = "x86sim";
      platforms = ["x86_64-linux"];
      sourceProvenance = [lib.sourceTypes.binaryNativeCode];
    };
  }
