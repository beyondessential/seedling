# Development setup

The daemon needs Linux. On anything else, or to work on the system Seedling is deployed on, use a [dev VM](docs/dev-vm.md).

There's no need to set up NAT64 yourself: Seedling runs Tayga from a container image when it needs it.

You'll need podman >=5.0 installed, and for your OS to be on systemd.

Watchexec is recommended. `just` is used to run common tasks — see the `justfile` at the repo root.

`seedling-core` builds on Linux, macOS and Windows, since `seedling-ctl` ships on all three; CI lints it on each.
Code that reaches the host (Podman, systemd, the journal, nftables, routes, BTRFS, the NAT64 device) goes in `seedling-linux`, behind the traits in `seedling_core::system`, and the daemon wires it up.
`seedling-linux` and the daemon are Linux-only, so off Linux, build packages by name with `-p` rather than the whole workspace.

## Building and running

Two terminal windows (or tmux panes):

```
just watch-build
```
```
just watch-run
```

`watch-run` restarts the daemon whenever the binary changes. It logs to `seedling.log` and writes TLS keys to `/tmp/seedling.keylog` (configure Wireshark to read from there when debugging the OI protocol). The data dir defaults to `/opt/seedling`; override with `just watch-run data_dir=~/seedling-data`. Verbosity defaults to `-v`; override with `just watch-run verbosity=-vvv`.

## Web UI

The web UI is a React/Vite SPA served by `seedling-web`. In production it is embedded directly into the binary via `rust-embed`. For development, run three terminals alongside `just watch-build`:

```
just watch-web
```
```
just frontend
```

Open **`http://localhost:7890/`** (Vite's port, not the Rust server's). Vite's dev server is configured to proxy `/connect` and `/healthz` to the Rust server, so API calls work and HMR is fully functional. `watch-web` restarts the Rust server automatically whenever `watch-build` produces a new binary.

`SKIP_FRONTEND_BUILD=1` is set automatically by `just build` so that cargo does not run `npm run build` on every compile. You need a `frontend/dist/` to exist for the Rust binary to compile in this mode — run `just frontend-build` once if it doesn't, or run `just build-release` for a full embedded production build.

If you add npm dependencies, run `just frontend-install` first.

## Licences

Releases list every third-party package in them with its licence, in the web UI's About page, `seedling-ctl about packages`, `seedling --licences` and the Debian package's copyright file.
`just licences` generates that listing from the lockfiles into `crates/licences/generated/`, and the next build embeds it.
A development build without one, or with one generated for other lockfiles, says that it carries none. A `--release` build fails instead, so `just build-release` generates it first.

A dependency that declares no licence, or one that isn't an SPDX expression, fails the generation, in CI as well as in a release.
The programs and platforms it covers are read from the build matrix in `.github/workflows/release.yml`, so a target added there is listed without any other change.

## Controlling

Use `just ctl <args>` to invoke `seedling-ctl`, e.g. `just ctl app list`. You'll need to follow the bootstrap guide in the README on first start to authenticate.

Keep `just events` running in a spare window to tail the live event feed.

## Principles

- Restart and reboot resilience: if Seedling stops, workloads should continue unimpeded (for the most part, some things might not be possible); when it starts again, it must take back control with the least possible disruption. This makes restarting/upgrading Seedling painless. When the server as a whole reboots, Seedling must restore all workloads to their desired state, so there's minimal downtime.
- Quiet and lightweight: Seedling is designed to use few resources, to leave as much as possible to the actual workloads. When there are no active workloads, it even stops infrastructure services to reduce its footprint further.
- Feels like Kubernetes: while Seedling is higher level than Kubernetes, someone familiar with K8s should feel reasonable comfortable: terminology is similar, behaviour is comparable. At the same time, Seedling is more opinionated, we don't want to emulate K8s 1:1.
- Comfy interfaces: CLI/API/Web UI/etc should be comfy, and not frustrate operators. Have consistent command design, don't have a million options, don't require arcane invocations. If we can make it easier for the user without surprising them, do so.
