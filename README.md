# Seedling

![screenshot of the seedling interface with an app and a shell open](./docs/demo.png)

Seedling is a lightweight high-level container app management system.

## Goals

**Lightweight:** it's designed to run easily on single servers with few resources, and does not require setting up Kubernetes or complicated networking. You get three binaries, no kernel modules, and NAT64 for IPv6-only pods that Seedling sets up for you, in user space with [Tayga](https://github.com/apalrd/tayga), so it works on hardened hosts with kernel lockdown.

**High-level:** you write app definitions which include high level concerns such as parameters, secret management, HTTPS and certificates, advanced upgrade and maintenance workflows, custom shells, volumes, and snapshots... in a friendly and simple syntax that doesn't make you want to die (ie not YAML). A web UI and full CLI is included.

**Container:** everything except for Seedling itself (for bootstrapping reasons) is container-based. HTTP traffic routes through Caddy, which is itself containerised. DNS traffic uses CoreDNS, also containerised.

**Reasonably good performance:** it's Podman containers and almost all the networking is in the kernel. Seedling configures things but otherwise gets out of the way.

**Easy to upgrade:** your workloads keep running even if Seedling isn't, and won't be torn down when it comes back up. This makes it trivial to upgrade: install the new binary, restart the service. The web UI will reconnect and you probably won't even notice.

## Non-goals

Seedling is opinionated. It won't be everything for everyone. It was also written for our (BES International) purposes, which necessarily informs its design.

Running untrusted workloads or defending against malicious operators. [See our threat model](./docs/threat-model.md).

Cross-platform workloads. We rely on Linux features. That said, the CLI can run cross-platform and the web UI is accessible from any modern browser, and we're looking to integrate first-party support for WSL2 to run on Windows Server.

## Use it

Status: in production internally, but not an externally supported product.

Documentation is a bit sparse at the moment.

- [Deploying Seedling](./docs/deploying.md)
- [App scripting language guide](./docs/bsl-scripting.md)
- [Dynamic vs static resources](./docs/resource-context-rules.md)
- [Low-level networking docs](./docs/networking.md)
- [Comprehensive specifications](./.workhorse/specs/)

## Demos

The definitions in [demos/](./demos/) show and exercise Seedling's features, one area each; [its README](./demos/README.md) lists them.
