---
purpose: >-
  The web UI, the operator interface and the CLI against a daemon on in-memory backend stubs. For
  front-end work and features above the host layer; not for anything that depends on containers
  running, networking, systemd, the installed package or web authentication, which a VM rig has.
description: >-
  The daemon on in-memory stubs with the web UI, no sign-in and demo apps installed. Quick to
  build, and nothing really runs.
default: true
deps:
  lockfiles: [crates/web/frontend/package-lock.json]
  link: [crates/web/frontend/node_modules]
needs:
  memoryMb: { deps: 1024, build: 6144, serve: 512 }
serve:
  ready: { path: /healthz, timeoutSeconds: 120 }
env:
  fromPerson: [RUSTUP_HOME, CARGO_HOME, RUSTC_WRAPPER, SCCACHE_DIR, SCCACHE_CACHE_SIZE, CARGO_BUILD_JOBS]
  personHome: true
provides:
  baseUrl: http://127.0.0.1:{port}
  accounts:
    - name: operator
      how: >-
        no sign-in: the web UI runs with authentication off, as a full operator; switch the safety
        mode to Write to act
  fixtures:
    - "the daemon on in-memory backend stubs: no containers, proxy or host networking exist, so resources never become reachable"
    - "demo apps registered and installed: hello-world, http-tour, workloads-tour, actions-and-gates, paired-provider, paired-consumer"
    - params-tour registered and not installed, missing its required parameter
    - "info.ctl: a seedling-ctl wrapper already pointed at the lease's daemon and authorised; info.daemonLog: the daemon's log"
---

# Stub-backend rig

A lease is the daemon and `seedling-web` at the commit, on 127.0.0.1, with the web UI at the base URL.

- The daemon runs on in-memory backend stubs, the mode the Playwright e2e fixture and the DAST stack use: no podman, systemd, nftables, Caddy or NAT64, so it needs no root. The operator interface, database, scheduler and event feed are real. Workloads never actually run. For those, lease `vm-x86_64` or `vm-aarch64`, whichever matches the machine.
- `seedling-web` runs with authentication off, so there is no login screen. It refuses that mode on any address but loopback.
- `build`: the frontend bundle, then a debug build of the daemon, web server and CLI (`--trust-any` exists only in debug builds). The target directory is removed once the binaries are copied out.
- `serve`: in a directory of the lease's own under the build, generates a client key, authorises it, starts the daemon, runs `fixtures.sh` through the CLI, then runs the web server in the foreground. `teardown` removes that directory. The lease's `info.ctl` is a CLI wrapper pointed at that daemon: `"$ctl" apps show hello-world`.

Needs `cargo` and `node`/`npm` on the PATH the manager runs with. Recipe steps run with a home of the rig's own, so `lib.sh` points rustup and cargo at the person's `~/.rustup` and `~/.cargo`, unless `RUSTUP_HOME` or `CARGO_HOME` is set, so a build shares the person's toolchain, crate cache and compiler wrapper.

There is no Postgres, so `rig reset` does nothing: release the lease and take another for a fresh daemon.

The web UI's sidebar shows the host's name, the CLI records the person's OS username against what it pushes, and fault messages name paths in the lease's data directory. Before committing a snapshot captured from a lease, replace them with placeholders (`host-01`, `operator`, `/var/lib/seedling`).
