---
id: CTR
---

# Containers

Applies to the BSL `Container` interface: the builder methods and semantics every container workload shares.

## Borrowed terms

| term | meaning |
| --- | --- |
| entrypoint, command arguments | the `Entrypoint` and `Cmd` of an image's configuration, as defined by the [OCI Image Format Specification](https://github.com/opencontainers/image-spec/blob/main/config.md) |
| capability | a Linux capability, as defined by [capabilities(7)](https://man7.org/linux/man-pages/man7/capabilities.7.html) |
| signal | a POSIX signal, as defined by [signal(7)](https://man7.org/linux/man-pages/man7/signal.7.html) |

## Container interface

`Container` is an interface, and no value has the type `Container`.
[Deployments](deployment.md) and [Jobs](job.md) implement it, through the [Pod](pod.md) interface.
Every method in this spec is a [builder method](overview.md#builder-method) available on each type that implements `Container`.

## Image

`container.image(uri: string)` sets the container's image reference.
A reference MUST have the form `registry/path`, followed by `:tag`, `@digest`, or both, and any other reference MUST throw.

| part | form |
| --- | --- |
| `registry` | the text before the first `/`, containing at least one `.` or `:` |
| `path` | one or more segments separated by `/`, each non-empty and of lowercase ASCII letters, digits, `.`, `_` and `-` |
| `tag` | the text after the last `:` following `registry/`, non-empty and of ASCII letters, digits, `.`, `_` and `-` |
| `digest` | `algorithm:hex`, where `algorithm` is non-empty and of lowercase ASCII letters and digits, and `hex` is at least 32 lowercase hexadecimal digits |

A reference with neither a tag nor a digest MUST throw.
A definition that declares a container on which `image` is never called MUST fail to evaluate, with an error naming the container's resource.

## Registry allowlist

Each host holds a [registry allowlist](../interface/images.md#registry-allowlist), which operators edit through the [Operator Interface](../overview.md#operator-interface).
A new host's allowlist MUST hold `docker.io` and `ghcr.io`.

Each time the runtime evaluates an app's definition, it MUST compare the registry of every Deployment and Job image against the allowlist.
While any image's registry is absent from the allowlist, the runtime MUST hold a [`disallowed_registry`](../runtime/faults.md#app-faults) fault against the app.
If the runtime cannot read the allowlist, it MUST NOT file or clear the fault.
The runtime MUST pull an image and start its containers whether or not the image's registry is on the allowlist.

## Command and arguments

`container.command(entrypoint: array)` sets the container's [entrypoint](#borrowed-terms) to `entrypoint`, replacing the image's.
`container.command(name: string)` is equivalent to `command([name])`.
A container whose entrypoint is set to an empty array MUST be run as though `command` had never been called.

`container.arg(vars: array)` appends `vars` to the container's [command arguments](#borrowed-terms).
`container.arg(var: string)` is equivalent to `arg([var])`.
A container on which `arg` is called at least once MUST be run with the appended arguments in place of the image's.
A container whose entrypoint is set to a non-empty array and on which `arg` is never called MUST be run with no command arguments, discarding the image's.

> [!NOTE]
> Setting `command` replaces the image's entrypoint and its default arguments together, so a script that sets it supplies any arguments with `arg`.

An array element that is not a string MUST throw.

## Environment

`container.env(name: string, value: string)` sets the environment variable `name` to `value`.
`container.env(entries: array)` sets one variable for each entry, a map of the form `#{ name: string, value: string }`.
An entry missing `name` or `value`, or carrying any other key, MUST throw.

Setting a variable already set MUST replace its value.

A name MUST be non-empty, MUST consist of ASCII letters, digits and `_`, and MUST NOT begin with a digit.
The names `PATH`, `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT`, `LD_DEBUG` and `LD_PROFILE` MUST throw.
A value containing a NUL character MUST throw.

## Volume mounts

`container.mount(mountpoint: string, volume: Volume)` mounts a [volume](volume.md) into the container's filesystem at `mountpoint`.
`container.mount(mountpoint: string, volume: ExternalVolume)` mounts an [External Volume](volume.md#external-volumes) in the same way.
A mount at a mountpoint whose canonical form matches that of a mountpoint already mounted MUST replace the earlier mount.

A `mountpoint` MUST be an absolute path beginning with `/`, and MUST NOT contain a NUL character.
A mountpoint whose canonical form is `/`, `/proc`, `/sys`, `/dev`, `/etc`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/usr`, `/boot` or `/run` MUST throw.
The canonical form resolves `.` and `..` segments and collapses repeated `/`, without reference to any filesystem.

## Exit strategy

`container.on_exit(strategy: OnExit)` sets the strategy the runtime follows when the container's command exits.
The default is [`OnExit.Restart`](constants.md#onexit) for a Deployment and [`OnExit.Terminate`](constants.md#onexit) for a Job.

## Resource limits

`container.memory(limit: string | int)` sets the container's memory limit, in bytes.
A string `limit` MUST be a [quantity](action.md#quantities) that `std::parse_quantity` accepts, and the limit is its amount.
A `limit` of less than 1, or of any other type, MUST throw.

`container.cpus(limit: float)` sets the container's CPU limit, in CPU cores.
A `limit` MUST be finite and greater than zero, and MAY be fractional.

A container with no memory limit or no CPU limit is not constrained in that resource.

`container.pids_limit(limit: number)` sets the most processes the container may hold at once.
A `limit` MUST be an integer from 1 to 4294967295.
The default is 256.

## Privileges

The runtime starts every container with the restricted privileges [container hardening](../runtime/actuation.md#container-hardening) specifies.

`container.cap_add(capability: string)` grants the container one [capability](#borrowed-terms), within the container's [user namespace](../runtime/actuation.md#user-namespaces).
A `capability` MUST be one of `CHECKPOINT_RESTORE`, `CHOWN`, `DAC_OVERRIDE`, `DAC_READ_SEARCH`, `FOWNER`, `FSETID`, `IPC_LOCK`, `IPC_OWNER`, `KILL`, `NET_ADMIN`, `NET_BIND_SERVICE`, `NET_BROADCAST`, `NET_RAW`, `SETFCAP`, `SETGID`, `SETPCAP`, `SETUID`, `SYS_ADMIN`, `SYS_BOOT`, `SYS_CHROOT`, `SYS_NICE`, `SYS_PTRACE` or `SYS_RESOURCE`, compared case-insensitively, and any other name MUST throw.
Granting a capability already granted has no further effect.

A granted capability acts on what the container's own namespaces govern, such as its network, its mounts and its processes, and on files whose owner and group fall within the container's IDs 0 to 65535.
It does not act on the host as a whole.

> [!NOTE]
> The capabilities left out, such as those for loading kernel modules, setting the clock, raw device access, creating device nodes, reading the kernel log, auditing, BPF, performance monitoring and taking leases on files the container does not own, only ever act on the host as a whole, so a container in a user namespace could hold them to no effect.
> Refusing them makes a definition that expects one fail when it is loaded, rather than run without what it asked for.
> Some accepted capabilities, such as `SYS_NICE` and `SYS_RESOURCE`, also have host-wide uses, which do not take effect; their uses within the container's namespaces do.

`container.writable_rootfs()` makes the container's root filesystem writable.
A container on which it is never called MUST have a read-only root filesystem, with a writable temporary filesystem at `/tmp`.

`container.user(spec: string)` sets the user, and optionally the group, the container's process runs as.
A `spec` is a numeric user id, a `uid:gid` pair, or a name defined in the image.
A `spec` that is empty or contains whitespace MUST throw.
A numeric user or group id greater than 65535 MUST throw.
A container on which `user` is never called runs as the user its image names.

> [!NOTE]
> A container that must run as a non-root user needs `user`, since [container user](../runtime/actuation.md#container-hardening) prevents an entrypoint from dropping privileges itself.

## Working directory

`container.workdir(path: string)` sets the working directory of the container's process.
A `path` not beginning with `/` MUST throw.
A container on which `workdir` is never called uses the working directory its image names.

## Stopping

`container.stop_signal(name: string)` sets the [signal](#borrowed-terms) the runtime sends to the container's main process to stop it.
A `name` MUST be one of `HUP`, `INT`, `QUIT`, `ILL`, `TRAP`, `ABRT`, `BUS`, `FPE`, `KILL`, `USR1`, `SEGV`, `USR2`, `PIPE`, `ALRM`, `TERM`, `STKFLT`, `CHLD`, `CONT`, `STOP`, `TSTP`, `TTIN`, `TTOU`, `URG`, `XCPU`, `XFSZ`, `VTALRM`, `PROF`, `WINCH`, `IO`, `POLL`, `PWR` or `SYS`, optionally prefixed with `SIG`.
A `name` MUST be compared case-insensitively, ignoring leading and trailing whitespace, and any other name MUST throw.
If a container sets no stop signal, the runtime MUST send `SIGTERM`.

`container.stop_timeout(timeout: duration)` sets how long the runtime waits after sending the stop signal before sending `SIGKILL`.
A `timeout` MUST be a [duration in whole seconds](duration.md#duration-arguments) from 1 second to 4294967295 seconds.
If a container sets no stop timeout, the runtime SHOULD wait 90 seconds.
