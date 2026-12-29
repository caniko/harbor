#!/usr/bin/env bash
set -euo pipefail
umask 077
wrapper=$(dirname -- "$0")/harbor-x86sim.sh
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
export HOME=$root/home raw_root=$root/raw package_version=1.0.0
export exec_env=$raw_root/bin/x86sim-exec
export sdk_relative_path=swiftpm/test.sdk
export XDG_DATA_HOME=$root/data XDG_CONFIG_HOME=$root/config XDG_CACHE_HOME=$root/cache
export X86SIM_DATA=$root/ordinary SWIFTLY_HOME_DIR=$root/ordinary SDKROOT=$root/ordinary
export PATH=$raw_root/bin:$PATH trace=$root/trace
unset XDG_RUNTIME_DIR
mkdir -p "$raw_root/bin" "$raw_root/share/x86sim"
cat > "$raw_root/bin/unshare" <<'STUB'
#!/usr/bin/env bash
[[ $1 == --user && $2 == --map-current-user && $3 == --net && $4 == -- ]] || exit 1
shift 4
export isolated=yes
exec "$@"
STUB
cat > "$exec_env" <<'STUB'
#!/usr/bin/env bash
export PATH=$raw_root/bin:$HARBOR_EXEC_PATH
exec -- "$@"
STUB
cat > "$raw_root/bin/x86sim" <<'STUB'
#!/usr/bin/env bash
set -eu
printf '%s %s\n' "${isolated-live}" "$*" >> "$trace"
if [[ $* == 'device create --name update --model Phone --runtime 22A1 --json' ]]; then exit 23; fi
if [[ $1 == install && $# == 2 && $2 == 'My App.app' ]]; then exit 24; fi
echo secret-marker >&2
case "$*" in
    --version) echo "x86Sim ${version:-1.0.0}" ;;
    'check --json')
        runtime='{"name":"Runtime iOS 18.0","level":"ok"}'
        case ${runtime_level-ok} in
            fail) runtime='{"name":"Runtimes","level":"fail"}' ;;
            warn) runtime='{"name":"Runtime iOS 18.0","level":"warn"}' ;;
            mixed) runtime+=',{"name":"Runtime iOS 26.1","level":"warn"}' ;;
        esac
        printf '{"schema":1,"checks":[{"name":"Programs","level":"ok"},{"name":"Translator","level":"ok"},{"name":"Darling","level":"%s"},{"name":"Graphics (Vulkan)","level":"%s"},%s]}\n' "${ns-ok}" "${vk-ok}" "$runtime"
        exit "${check_rc-0}" ;;
    'dev status --json')
        packages=',{"id":"packages","state":"ok"}'
        if [[ ${omit_packages-no} == yes ]]; then packages=; fi
        printf '{"schema":%s,"pieces":[{"id":"swift","state":"%s"},{"id":"xtool","state":"%s"}%s,{"id":"sdk","state":"%s"}],"url":"secret-marker"}\n' \
            "${schema-2}" "${tool-ok}" "${xtool_state-ok}" "$packages" "${sdk_state-ok}"
        exit "${status_rc-0}" ;;
    'device list --json')
        if [[ -v inventory ]]; then echo "$inventory"
        elif [[ -d $X86SIM_DATA/var/device-a64-test-phone ]]; then
            jq -cn --arg path "$X86SIM_DATA/var/device-a64-test-phone" --arg state "${phone_state-off}" \
                '{schema:1,phones:[{id:"device-a64-test-phone",path:$path,name:"Test Phone",model:"Phone",os:"iOS 18",state:$state,kind:"simulator"}]}'
        else echo '{"schema":1,"phones":[]}'; fi ;;
    'device create --model Phone --ios 22A1 Test Phone')
        [[ ${!#} == 'Test Phone' ]] || exit 2
        dev=$X86SIM_DATA/var/device-a64-test-phone
        mkdir -p "$dev"
        printf 'SIMULATOR_UDID=ABCDE123-1234-1234-1234-000000000000\n' > "$dev/sim.env"
        echo "ios-18.0-${selected_build-22A1}-arm64" > "$dev/runtime"
        printf 'cache progress\n%s\n' "$dev" ;;
    'serve status')
        [[ -f $XDG_RUNTIME_DIR/x86sim-serve.json ]] || exit 99
        echo secret-marker; exit "${serve_rc-0}" ;;
    'dev setup '*|'runtime fetch '*) echo secret-marker; exit "${setup_rc-0}" ;;
    *) exit 99 ;;
esac
STUB
chmod +x "$raw_root/bin/"*
export integrity=$root/integrity
manifest=$raw_root/share/x86sim/manifest.json
echo '{"version":"1.0.0"}' > "$manifest"
(cd "$raw_root" && sha256sum bin/x86sim share/x86sim/manifest.json) > "$integrity"

count=0
bad() { printf 'FAIL %d: %s\n' "$count" "$1" >&2; exit 1; }
check() { jq -es "length == 1 and (.[0] | ($1))" "$root/out" >/dev/null || bad "$1"; }
run() {
    local expected=$1 rc=0
    shift
    ((++count))
    : > "$trace"
    bash "$wrapper" "$@" > "$root/out" 2> "$root/err" || rc=$?
    [[ $rc == "$expected" ]] || bad "$*: expected exit $expected, got $rc"
    if grep -q secret-marker "$root/out" "$root/err"; then bad 'raw diagnostic leaked'; fi
    if [[ $1 == doctor && $rc != 2 ]]; then
        check '.schema == 1 and .version == "1.0.0" and
            ([.checks[].id] == ["package","toolchain","sdk","runtime","hub"]) and
            all(.checks[]; .status == "ok" or .status == "unavailable" or .status == "failed") and
            (.blockers == [.checks[] | select(.status != "ok").id]) and
            (.packageReady == (.checks[0].status == "ok")) and
            (.buildReady == (.packageReady and all(.checks[1:3][]; .status == "ok"))) and
            (.runtimeReady == (.packageReady and .checks[3].status == "ok")) and
            (.hubReady == (.runtimeReady and .checks[4].status == "ok"))'
    fi
    if [[ $1 != setup ]] && grep -q ' setup ' "$trace"; then bad 'implicit provisioning'; fi
}

run 0 doctor --offline --json
check '.packageReady and (.buildReady or .runtimeReady or .hubReady | not) and .blockers == ["toolchain","sdk","runtime","hub"]'
[[ $(<"$trace") == $'yes --version\nyes check --json' && ! -e $root/data && ! -e $root/cache && ! -e $root/config ]] || bad 'offline side effects'
vk=failed run 1 doctor --offline --json
ns=failed run 1 doctor --offline --json
version=2.0.0 run 1 doctor --offline --json
check '.checks[0].status == "failed"'
cp "$manifest" "$root/original"
echo '{}' > "$manifest"
run 1 doctor --offline --json
[[ ! -s $trace ]] || bad 'executed mismatched manifest'
cp "$root/original" "$manifest"
cp "$raw_root/bin/x86sim" "$root/original"
printf '\n' >> "$raw_root/bin/x86sim"
run 1 doctor --offline --json
[[ ! -s $trace ]] || bad 'executed mismatched launcher'
cp "$root/original" "$raw_root/bin/x86sim"
vk=warn runtime_level=fail check_rc=1 run 0 doctor --offline --json
run 2 doctor --json
check '. == {schema:1,error:"invalid_request"}'
export XDG_RUNTIME_DIR=$root/run
mkdir "$XDG_RUNTIME_DIR"
sdk_state=missing runtime_level=fail check_rc=1 run 3 doctor --json
check '.blockers == ["sdk","runtime","hub"] and (.buildReady | not)'
runtime_level=warn run 3 doctor --json
check '(.runtimeReady | not) and .blockers == ["runtime","hub"]'
runtime_level=mixed run 3 doctor --json
check '.runtimeReady and .blockers == ["hub"]'
run 3 hub status --json
check '. == {schema:1,hubReady:false,blockers:["hub"]}'
run 3 doctor --json
check '.buildReady and .runtimeReady and .blockers == ["hub"]'
omit_packages=yes run 3 doctor --json
check '.buildReady and .blockers == ["hub"]'
omit_packages=yes xtool_state=missing run 1 doctor --json
check '(.buildReady | not) and .checks[1].status == "failed"'
tool=failed sdk_state=missing run 1 doctor --json
schema=1 run 1 doctor --json
inventory='{"schema":2,"phones":[]}' run 1 doctor --json
run 0 device list --json
check '. == {schema:1,devices:[]}'
inventory='{"schema":1,"phones":[{"id":"device-a64-test","path":"/outside","state":"off"}]}' run 1 device list --json
check '. == {schema:1,error:"failed"}'
run 2 device create --name Phone --model Phone --runtime 22A1
run 2 device create --name Phone --model Phone --json
run 2 device create --model Phone --name 'Test Phone'
check '. == {schema:1,error:"invalid_request"}'
[[ ! -s $trace ]] || bad 'unpinned create reached payload'
run 3 setup runtime --build 22A1
if [[ -s $trace ]]; then bad 'unauthorized runtime request reached payload'; fi
run 2 setup runtime --build latest
run 2 setup sdk --xip "$root/missing"
run 2 exec -- x86sim update
run 2 exec -- "$raw_root/bin/x86sim" self-install
run 2 exec -- self-update
run 2 exec -- x86sim --verbose self install
[[ ! -s $trace && ! -e $root/data ]] || bad 'invalid request touched state'

run 0 setup toolchain
if [[ -s $root/out ]] || ! grep -qx 'live dev setup toolchain' "$trace"; then bad 'toolchain setup'; fi
setup_rc=1 sdk_state=missing omit_packages=yes run 0 setup toolchain
setup_rc=1 xtool_state=missing sdk_state=missing run 1 setup toolchain
setup_rc=0 tool=failed run 1 setup toolchain
touch "$root/Xcode archive.xip"
run 0 setup sdk --xip "$root/Xcode archive.xip"
cred=$XDG_CONFIG_HOME/harbor/x86sim/credentials
echo secret-marker > "$cred"
chmod 0644 "$cred"
run 2 doctor --json
[[ ! -s $trace ]] || bad 'unsafe credentials reached payload'
chmod 0600 "$cred"
run 0 setup runtime --build 22A1
[[ $(tail -1 "$trace") == 'live runtime fetch 22A1' ]] || bad 'runtime build selection'
setup_rc=42 run 1 setup runtime --build 22A1
run 0 device create --name 'Test Phone' --model Phone --runtime 22A1 --json
check '.device.udid == "abcde123-1234-1234-1234-000000000000" and .device.abi == "x86_64" and .device.provider == "x86sim"'
check '.device.runtime == "22A1" and .device.state == "stopped"'
grep -qx 'live device create --model Phone --ios 22A1 Test Phone' "$trace" || bad 'missing runtime selector'
phone_state=running run 0 device list --json
check '.devices == [{name:"Test Phone",model:"Phone",runtime:"22A1",state:"running",udid:"abcde123-1234-1234-1234-000000000000",abi:"x86_64",provider:"x86sim"}]'
selected_build=22A2 run 1 device create --name 'Test Phone' --model Phone --runtime 22A1 --json
data=$XDG_DATA_HOME/harbor/x86sim
mkdir -p "$data/x86sim-dev/swift/usr/bin" "$data/home/.local/bin"
printf '#!/usr/bin/env bash\nexit 25\n' > "$data/x86sim-dev/swift/usr/bin/swift"
printf '#!/usr/bin/env bash\nexit 26\n' > "$data/home/.local/bin/xtool"
chmod +x "$data/x86sim-dev/swift/usr/bin/swift" "$data/home/.local/bin/xtool"
run 25 exec -- swift --version
run 26 exec -- xtool --version
cat > "$root/assert-env" <<'CHILD'
[[ $X86SIM_DATA == "$1/data/harbor/x86sim" && $X86SIM_CACHE == "$1/cache/harbor/x86sim" &&
   $XDG_CONFIG_HOME == "$1/config/harbor/x86sim" && $XDG_RUNTIME_DIR == "$1/run/harbor-x86sim" &&
   $SWIFTLY_HOME_DIR == "$X86SIM_DATA/toolchain" && -z ${SDKROOT-} && $2 == "* ;" ]] && exit 27
CHILD
run 27 exec -- bash "$root/assert-env" "$root" '* ;'
sdk=$XDG_CONFIG_HOME/harbor/x86sim/$sdk_relative_path
mkdir -p "$sdk/usr/lib"
touch "$sdk/usr/lib/libSystem.tbd"
run 0 exec -- printenv SDKROOT
[[ $(<"$root/out") == "$sdk" ]] || bad 'exec lost managed SDK'
run 23 exec -- x86sim device create --name update --model Phone --runtime 22A1 --json
run 24 exec -- x86sim install 'My App.app'
[[ ! -e $root/ordinary && ! -e $HOME ]] || bad 'ordinary state modified'
mkdir "$root/run/harbor-x86sim-hub"
echo '{}' > "$root/run/harbor-x86sim-hub/x86sim-serve.json"
serve_rc=1 run 3 hub status --json
check '.hubReady == false and .blockers == ["hub"]'
run 0 doctor --json
check '.blockers == [] and .hubReady'
sdk_state=missing run 0 hub status --json
check '. == {schema:1,hubReady:true,blockers:[]}'
tool=failed status_rc=1 run 0 hub status --json
check '.hubReady and .blockers == []'
tool=failed status_rc=1 run 1 doctor --json
check '.hubReady and .blockers == ["toolchain"]'
printf 'harbor-x86sim: %d cases passed\n' "$count"
