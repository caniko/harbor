# harbor-x86sim v1

Consumers pin Harbor by full Git revision using the [Simit–Harbor gitlink
profile](simit-harbor-contract.md). For example, the contract base is
`git+https://github.com/caniko/harbor.git?ref=feat/harbor-monorepo-components&rev=e5f75ce290dde92809e2eebc29019c3206bf625c&submodules=1`.
Pin the revision providing the needed component, not a moving branch or a
`github:` archive. Local checkouts use `git submodule update --init --recursive`.
A package pin does not supply an Apple SDK, runtime or credentials.

## Commands

```text
harbor-x86sim doctor [--offline] --json
harbor-x86sim setup toolchain
harbor-x86sim setup sdk --xip PATH
harbor-x86sim setup runtime --build BUILD
harbor-x86sim device create --name NAME --model MODEL --runtime BUILD --json
harbor-x86sim device list --json
harbor-x86sim hub status --json
harbor-x86sim exec -- COMMAND [ARG...]
```

`doctor`, `device list` and `hub status` inspect only. They never install,
start or repair anything. `--offline` verifies the package without network
access or a live hub probe. `setup` provisions exactly the named
component. `PATH` is a user-supplied Xcode XIP; `BUILD` is an exact runtime
build identifier, never `latest`. Repeating setup with the same verified
input succeeds without replacing device state. `create` registers a stopped
simulator, not a lease. Names are display labels, not identities.

`--json` writes one UTF-8 object and a newline to stdout. Diagnostics go to
stderr. On completed inspections, even with unmet prerequisites, return the
inspection object. Otherwise failures return `{"schema":1,"error":"CODE"}`
where `CODE` is `failed`, `invalid_request` or `provisioning_unavailable`
for exits 1, 2 or 3. Setup has no machine-readable stdout. `exec` runs the
literal argv after `--` in the provisioned environment without a shell. Once
started, the child owns stdin, stdout, stderr and exit status.

## Doctor schema 1

```json
{
  "schema": 1,
  "version": "1.0.0",
  "packageReady": true,
  "buildReady": true,
  "runtimeReady": false,
  "hubReady": false,
  "checks": [
    { "id": "package", "status": "ok" },
    { "id": "toolchain", "status": "ok" },
    { "id": "sdk", "status": "ok" },
    { "id": "runtime", "status": "unavailable" },
    { "id": "hub", "status": "unavailable" }
  ],
  "blockers": ["runtime", "hub"]
}
```

All keys are required. `schema` is the integer wire version; `version` is the
nonempty package version string. Report each check once, in the order shown.
`ok` means verified usable, `failed` means broken or a failed probe, and
`unavailable` means optional provisioning is absent or cannot be verified
offline. The package itself is required. `blockers` is the ordered list of
non-`ok` check IDs. Consumers branch on IDs and booleans, not diagnostics.

- `packageReady`: packaged tools pass their local checks.
- `buildReady`: `packageReady` and both toolchain and SDK checks pass.
- `runtimeReady`: `packageReady` and the simulator runtime check passes.
- `hubReady`: `runtimeReady` and the local hub answers a compatible status probe.

A build does not require a live hub. An installed runtime does not prove that
a build can run or that a device is available.

## Devices and hub

`device list` returns `{"schema":1,"devices":[...]}`; `create` returns
`{"schema":1,"device":{...}}`. Each record has nonempty string `udid`
(lowercase hyphenated UUID), `name`, `model`, `runtime` (build), `abi`
(`x86_64`), `provider` (`x86sim`) and `state` (`running`, `stopped` or
`unavailable`). The UDID is stable across boots and unique on the host.
Fragpipe adds the inventory host to form `x86sim:<host>:<udid>`; never use
an AVD name, hub endpoint or list index. `hub status` returns
`{"schema":1,"hubReady":false,"blockers":["hub"]}` with the same readiness
rule and only failing package, runtime and hub checks. An empty device list is
valid, not a probe failure.

## Exit status and state

| Exit | Meaning before child execution                                                                            |
| ---- | --------------------------------------------------------------------------------------------------------- |
| 0    | Requested operation satisfied. Offline doctor requires only the package; live doctor requires all checks. |
| 1    | Operation failed or a required prerequisite is broken.                                                    |
| 2    | Invalid arguments or configuration.                                                                       |
| 3    | Optional provisioning needed by the operation is unavailable.                                             |

Reject invalid input first. Broken checks take precedence over unavailable
ones. Only `doctor` aggregates all checks; other commands consider only their
prerequisites. A missing optional runtime must not block SDK setup.

| Directory                             | Contents                                                                            |
| ------------------------------------- | ----------------------------------------------------------------------------------- |
| `$XDG_DATA_HOME/harbor/x86sim/`       | Installed toolchain, runtimes and persistent devices                                |
| `$XDG_CACHE_HOME/harbor/x86sim/`      | Disposable downloads and extraction cache                                           |
| `$XDG_CONFIG_HOME/harbor/x86sim/`     | SwiftPM SDK bundle, configuration and separate `credentials` file                   |
| `$XDG_RUNTIME_DIR/harbor-x86sim/`     | Client process state and locks                                                      |
| `$XDG_RUNTIME_DIR/harbor-x86sim-hub/` | Private `x86sim-serve.json` and transient hub state, removed when the service stops |

Unset or empty data, cache and config roots default respectively to
`$HOME/.local/share`, `$HOME/.cache` and `$HOME/.config`. Require a private,
absolute runtime root for live operations; never substitute a shared temp
directory. Use owner-only directories (`0700`) and credentials (`0600`).
Reject unsafe credential ownership or permissions. Keep credentials, signed
URLs and archive contents out of Git, the Nix store, JSON and diagnostics.
