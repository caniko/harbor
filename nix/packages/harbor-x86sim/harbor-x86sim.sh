#!/usr/bin/env bash
set -euo pipefail
umask 077
: "${raw_root:?}" "${exec_env:?}" "${package_version:?}" "${integrity:?}" "${sdk_relative_path:?}"

fail() {
    local code
    case $1 in
        2) code=invalid_request ;;
        3) code=provisioning_unavailable ;;
        *) code=failed; set -- 1 ;;
    esac
    if [[ $json == yes ]]; then
        printf '{"schema":1,"error":"%s"}\n' "$code"
    else
        printf 'harbor-x86sim: %s\n' "$code" >&2
    fi
    exit "$1"
}

valid_build() { [[ $1 =~ ^[[:alnum:]][[:alnum:]._-]*$ && ${1,,} != latest ]]; }

json=yes
offline=no
op=${1-}
if (($#)); then shift; fi
case $op in
    doctor)
        if [[ ${1-} == --offline ]]; then offline=yes; shift; fi
        [[ $# == 1 && $1 == --json ]] || fail 2 ;;
    setup)
        json=no
        case ${1-} in
            toolchain) [[ $# == 1 ]] || fail 2 ;;
            sdk) [[ $# == 3 && $2 == --xip && -f $3 && -r $3 ]] || fail 2 ;;
            runtime) [[ $# == 3 && $2 == --build ]] || fail 2; valid_build "$3" || fail 2 ;;
            *) fail 2 ;;
        esac ;;
    device)
        case ${1-} in
            list) [[ $# == 2 && $2 == --json ]] || fail 2; op=list ;;
            create)
                op=create
                shift
                name='' model='' build='' format=''
                while (($#)); do
                    case $1 in
                        --json) [[ -z $format ]] || fail 2; format=json ;;
                        --name|--model|--runtime)
                            [[ -n ${2-} && $2 != -* ]] || fail 2
                            case $1 in
                                --name) [[ -z $name ]] || fail 2; name=$2 ;;
                                --model) [[ -z $model ]] || fail 2; model=$2 ;;
                                --runtime) [[ -z $build ]] || fail 2; valid_build "$2" || fail 2; build=$2 ;;
                            esac
                            shift ;;
                        *) fail 2 ;;
                    esac
                    shift
                done
                [[ -n $name && -n $model && -n $build && -n $format ]] || fail 2
                set -- create --model "$model" --ios "$build" "$name" ;;
            *) fail 2 ;;
        esac ;;
    hub) [[ $# == 2 && $1 == status && $2 == --json ]] || fail 2 ;;
    exec)
        json=no
        [[ $# -ge 2 && $1 == -- && -n $2 ]] || fail 2
        shift
        # No shell interpretation. Guard direct updater commands and raw CLI verbs.
        case ${1##*/} in
            update|upgrade|install|self|self-update|self-install) fail 2 ;;
            x86sim)
                for arg in "${@:2}"; do
                    case $arg in
                        update|upgrade|self|self-update|self-install|setup|--update|--self-update|--self-install) fail 2 ;;
                        -*) continue ;;
                        *) break ;;
                    esac
                done ;;
        esac ;;
    *) fail 2 ;;
esac

private_dir() {
    [[ -d $1 && ! -L $1 && -O $1 && $(stat -c %a -- "$1") == 700 ]]
}

# Compute all defaults before changing HOME. No mkdir or permission repair on inspection.
data=${XDG_DATA_HOME:-${HOME-}/.local/share}/harbor/x86sim
cache=${XDG_CACHE_HOME:-${HOME-}/.cache}/harbor/x86sim
config=${XDG_CONFIG_HOME:-${HOME-}/.config}/harbor/x86sim
[[ -n ${HOME-} || ( -n ${XDG_DATA_HOME-} && -n ${XDG_CACHE_HOME-} && -n ${XDG_CONFIG_HOME-} ) ]] || fail 2
runtime=${XDG_RUNTIME_DIR:-}
if [[ $offline == no ]]; then
    [[ $runtime == /* ]] || fail 2
    private_dir "$runtime" || fail 2
else
    runtime=
fi
unset "${!X86SIM_@}" "${!SWIFT_@}" "${!SWIFTLY_@}" SDKROOT DEVELOPER_DIR TOOLCHAINS
export X86SIM_DATA=$data X86SIM_CACHE=$cache X86SIM_CONFIG=$config
export XDG_DATA_HOME=$data XDG_CACHE_HOME=$cache XDG_CONFIG_HOME=$config
export HOME=$data/home XDG_STATE_HOME=$data/state
export SWIFTLY_HOME_DIR=$data/toolchain SWIFTLY_BIN_DIR=$data/toolchain/bin
dirs=("$data" "$cache" "$config" "$HOME" "$XDG_STATE_HOME" "$SWIFTLY_HOME_DIR" "$SWIFTLY_BIN_DIR")
if [[ -n $runtime ]]; then
    export XDG_RUNTIME_DIR=$runtime/harbor-x86sim
    dirs+=("$XDG_RUNTIME_DIR")
else
    unset XDG_RUNTIME_DIR
fi
for dir in "${dirs[@]}"; do
    [[ $dir == /* ]] || fail 2
    if [[ -e $dir || -L $dir ]]; then private_dir "$dir" || fail 2; fi
done
credentials=$config/credentials
if [[ -e $credentials || -L $credentials ]]; then
    [[ -f $credentials && ! -L $credentials && -O $credentials && -r $credentials &&
       $(stat -c %a -- "$credentials") == 600 ]] || fail 2
    export X86SIM_CREDENTIALS=$credentials
fi

if [[ $op == setup && $1 == runtime && ! -s $credentials ]]; then fail 3; fi

raw=("$raw_root/bin/x86sim")
case $op in
    doctor|hub|list)
        # The launcher prepares links and locks even for status commands. Give
        # it a disposable view, retaining live runtime, SDK and device reads.
        scratch=$(mktemp -d) || fail 1
        trap 'rm -rf -- "$scratch"' EXIT
        cd "$scratch" || fail 1
        export X86SIM_CACHE=$scratch/cache XDG_CACHE_HOME=$scratch/cache
        if [[ $offline == yes || ! -d $data ]]; then
            data=$scratch/data
            export X86SIM_DATA=$data XDG_DATA_HOME=$data HOME=$data/home XDG_STATE_HOME=$data/state
            export SWIFTLY_HOME_DIR=$data/toolchain SWIFTLY_BIN_DIR=$data/toolchain/bin
        else
            raw=(bwrap --dev-bind / / --overlay-src "$data" --tmp-overlay "$data" -- "${raw[@]}")
        fi
        if [[ $offline == yes ]]; then
            export X86SIM_CONFIG=$scratch/config XDG_CONFIG_HOME=$scratch/config
            unset X86SIM_CREDENTIALS
            raw=(unshare --user --map-current-user --net -- "${raw[@]}")
        fi ;;
esac
verify_package() {
    local version rc=0
    (cd "$raw_root" && sha256sum --status -c "$integrity") || return 1
    # The FHS version probe verifies the pinned payload tree and native launcher.
    version=$("${raw[@]}" --version) || return 1
    [[ $version == "x86Sim $package_version" ]] || return 1
    # v0.23 exits 1 on aggregate failure (including no installed runtime).
    report=$("${raw[@]}" check --json) || rc=$?
    ((rc <= 1)) || return 1
    jq -se '
        def passes($name): [.checks[] | select(.name == $name) | .level] == ["ok"];
        length == 1 and (.[0] | .schema == 1 and passes("Programs") and
          passes("Darling") and passes("Translator") and
          # A sandbox can have the loader but no GPU driver.
          ([.checks[] | select(.name == "Graphics (Vulkan)") | .level] as $vk
           | $vk == ["ok"] or $vk == ["warn"]))
    ' <<< "$report" >/dev/null
}

# Project only contract fields. Raw diagnostics may contain authorization or signed URLs.
devices() {
    local created='' result records phone path
    if [[ $1 == create ]]; then
        created=$("${raw[@]}" device "$@" 2>/dev/null) || return $?
        # A first-time cache build can print progress before the directory.
        created=${created##*$'\n'}
        [[ -n $created ]] || return 1
    fi
    result=$("${raw[@]}" device list --json 2>/dev/null) || return $?
    records=$(jq -cse --arg created "$created" '
        select(length == 1) | .[0] | select(.schema == 1 and (.phones | type == "array"))
        | [.phones[] | select(.kind != "retail" and ($created == "" or .path == $created))]
        | select($created == "" or length == 1)
    ' <<< "$result" 2>/dev/null) || return 1
    # Never source sim.env. Read only the identity and selected runtime marker
    # from direct children of the private device directory.
    result=$(jq -c '.[]' <<< "$records" | while IFS= read -r phone; do
        path=$(jq -er --arg root "$data/var/" '
            select(.id | test("\\Adevice-a64[^/\\x00-\\x1f]*\\z"))
            | select(.path == $root + .id) | .path
        ' <<< "$phone") || exit 1
        [[ -d $path && ! -L $path && -f $path/sim.env && ! -L $path/sim.env &&
           -f $path/runtime && ! -L $path/runtime ]] || exit 1
        jq -ce --rawfile env "$path/sim.env" --rawfile marker "$path/runtime" '
            [$env | split("\n")[] | select(startswith("SIMULATOR_UDID=")) | ltrimstr("SIMULATOR_UDID=")] as $ids
            | select(($ids | length) == 1 and ($ids[0] | test("\\A[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\\z")))
            | ($marker | capture("\\A[^/\\n-]+-[^-\\n]+-(?<build>[A-Za-z0-9._]+)-arm64\\n?\\z")) as $runtime
            | {udid:($ids[0] | ascii_downcase),name,model,runtime:$runtime.build,
               state:(if .state == "off" then "stopped"
                      elif .state == "running" or .state == "on" or .state == "booted" then "running"
                      else "unavailable" end),abi:"x86_64",provider:"x86sim"}
            | select(all(.[]; type == "string" and length > 0))
        ' <<< "$phone" || exit 1
    done) 2>/dev/null || return 1
    jq -cse --arg action "$1" --arg build "${build-}" '
        select(length == (unique_by(.udid) | length))
        | if $action == "create" then
            select(length == 1 and .[0].state == "stopped" and .[0].runtime == $build)
            | {schema:1,device:.[0]}
          else {schema:1,devices:.} end
    ' <<< "$result" 2>/dev/null || return 1
}

package=failed toolchain=unavailable sdk=unavailable sim=unavailable hub=unavailable
if verify_package 2>/dev/null; then package=ok; fi
case $op in
    doctor|hub) ;;
    *) [[ $package == ok ]] || fail 1 ;;
esac
case $op in
    setup|create|exec)
        mkdir -p -- "${dirs[@]}" || fail 1 ;;
esac
case $op in
    exec)
        if [[ -f $config/$sdk_relative_path/usr/lib/libSystem.tbd ]]; then
            export SDKROOT=$config/$sdk_relative_path
        fi
        export HARBOR_EXEC_PATH=$data/x86sim-dev/swift/usr/bin:$data/home/.local/bin:$SWIFTLY_BIN_DIR:$PATH
        shopt -s execfail
        exec -- "$exec_env" "$@" || fail 1 ;;
    setup)
        if [[ $1 == toolchain ]]; then
            # The installer also checks the SDK, which is provisioned separately.
            rc=0
            "${raw[@]}" dev setup toolchain >/dev/null 2>&1 || rc=$?
            ((rc <= 1)) || fail "$rc"
        else
            if [[ $1 == runtime ]]; then set -- runtime fetch "$3"; else set -- dev setup "$@"; fi
            "${raw[@]}" "$@" >/dev/null 2>&1 || fail "$?"
            exit 0
        fi ;;
    list|create) devices "$@" || fail "$?"; exit 0 ;;
esac

if [[ $package == ok && $offline == no ]]; then
    # Preserve independent component results when the aggregate status is nonzero.
    rc=0
    status=$("${raw[@]}" dev status --json 2>/dev/null) || rc=$?
    if fields=$(jq -ser --argjson rc "$rc" '
        def states($id): [.pieces[] | select(.id == $id) | .state];
        def status($pieces):
            if all($pieces[]; . == ["ok"]) then "ok"
            elif all($pieces[]; . == ["ok"] or . == ["missing"]) then "unavailable"
            else "failed" end;
        select(length == 1) | .[0] | select(.schema == 2 and ($rc == 0 or $rc == 1))
        # Upstream checks build prerequisites only when xtool needs building.
        | states("xtool") as $xtool | states("packages") as $packages
        | [states("swift"), $xtool,
           (if $xtool == ["ok"] and $packages == [] then empty else $packages end)] as $tools
        | [status($tools),status([states("sdk")])]
        | @tsv' <<< "$status" 2>/dev/null); then
        read -r toolchain sdk <<< "$fields"
    else
        toolchain=failed sdk=failed
    fi
    if [[ $op == setup ]]; then
        [[ $toolchain == ok ]] || fail 1
        exit 0
    fi
    # "Runtimes" is the absence diagnostic. Incomplete images also get
    # individual reports, but only a successful runtime check counts.
    if jq -e 'any(.checks[]; (.name | startswith("Runtime ")) and .level == "ok")' <<< "$report" >/dev/null; then
        sim=ok
    fi
    if [[ $sim == ok ]]; then
        rc=0
        devices list --json >/dev/null || rc=$?
        case $rc in 0) ;; 3) sim=unavailable ;; *) sim=failed ;; esac
    fi
    # The server records its chosen loopback port and token privately. Let
    # the matching CLI interpret that state; never expose its diagnostic output.
    hub_dir=$runtime/harbor-x86sim-hub
    server=$hub_dir/x86sim-serve.json
    if private_dir "$hub_dir" && [[ -f $server && ! -L $server && -O $server ]]; then
        rc=0
        XDG_RUNTIME_DIR=$hub_dir "${raw[@]}" serve status >/dev/null 2>&1 || rc=$?
        case $rc in 0) hub=ok ;; 1) hub=unavailable ;; *) hub=failed ;; esac
    fi
fi

checks=(package "$package" runtime "$sim" hub "$hub")
if [[ $op == doctor ]]; then
    checks=(package "$package" toolchain "$toolchain" sdk "$sdk" runtime "$sim" hub "$hub")
fi
jq -cn --arg version "$package_version" --arg op "$op" --args '
    $ARGS.positional as $a
    | [range(0; $a|length; 2) | {id:$a[.],status:$a[.+1]}] as $checks
    | [$checks[] | select(.status != "ok").id] as $blockers
    | def ready($id): ($blockers | index($id)) == null;
      (ready("package") and ready("runtime")) as $runtime
    | {schema:1,hubReady:($runtime and ready("hub")),blockers:$blockers}
    | if $op == "doctor" then . + {version:$version,checks:$checks,packageReady:ready("package"),
        buildReady:(ready("package") and ready("toolchain") and ready("sdk")),runtimeReady:$runtime}
      else . end' "${checks[@]}"
for check in "${checks[@]}"; do [[ $check != failed ]] || exit 1; done
if [[ $offline == no ]]; then
    for check in "${checks[@]}"; do [[ $check != unavailable ]] || exit 3; done
fi
