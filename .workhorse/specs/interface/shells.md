---
id: SHL
---

# Shell sessions

Applies to interactive terminal sessions that operators open through the [Operator Interface](../overview.md#operator-interface), on an [app](../overview.md#app)'s shells, on volumes and on Postgres clusters.

## Borrowed terms

| term | meaning |
| --- | --- |
| bidirectional stream, unidirectional stream, stream ID | as defined by QUIC, [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) section 2 |
| bestool's PostgreSQL client | [`bestool-psql`](https://github.com/beyondessential/bestool/tree/main/crates/psql), a PostgreSQL client that starts read-only and records every statement it runs |
| bestool's audit log | the record `bestool-psql` keeps of the statements it runs, in the form its [audit log specification](https://github.com/beyondessential/bestool/blob/main/.workhorse/specs/psql/audit/overview.md) defines |

## Terminology

### Shell session

An interactive terminal an operator holds open on a job the server runs for it, from the request that opens it until it ends.

### Session stream

The client-initiated bidirectional stream that carries a shell session's opening request, its stdin, its handshake response and its exit frame.

## Opening an app shell

A client opens a [shell session](#shell-session) on one of an app's [shells](../language/action.md#shells) by sending `/shells/start` on a new [session stream](#session-stream), framed as [shell stream framing](wire.md#shell-sessions) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `name` | string | yes | the shell's name |
| `rows` | integer, 0 to 65535 | yes | the terminal's initial height in rows |
| `cols` | integer, 0 to 65535 | yes | the terminal's initial width in columns |
| `params` | object | no | parameter values for the shell, keyed by parameter name, each of a type [action parameters](actions.md#action-parameters) allows |

The server MUST reject a request naming an app that is not registered with `not_found`.
The server MUST reject the request with `not_installed` unless the app's [install phase](../overview.md#install-phase) is `Installed`.
If the app has an active `evaluation_runaway` [fault](../runtime/faults.md#app-faults) with an empty subject, the server MUST reject the request with `evaluation_runaway`, and if it has an active `script_error` fault, with `script_error`.
The server MUST reject a request naming a shell the app does not declare with `not_found`.
A `params` key ending in `_volume` or `_filename` is [reserved](../language/action.md#param-delivery), and the server MUST reject a request carrying one with `requirements_invalid`.
Where the shell declares parameters, the server MUST validate `params` and fill in defaults as for [action parameters](actions.md#action-parameters).
If the shell's [breaker](../runtime/engine-limits.md#breakers) is tripped for the definition and inputs the session would evaluate it with, the server MUST reject the request with `evaluation_runaway`.

On success the handshake response's result is:

| member | type | meaning |
| --- | --- | --- |
| `session_id` | string | the session's identifier, a UUID in its hyphenated text form |
| `stdout_stream_id` | integer | the stdout stream's QUIC stream ID shifted right by two bits |
| `stderr_stream_id` | integer | the stderr stream's QUIC stream ID shifted right by two bits |

> [!NOTE]
> A stream ID shifted right by two bits is the stream's sequence number among the server-initiated unidirectional streams of its connection.

The server MUST open the stdout and stderr streams as server-initiated unidirectional streams before it writes the handshake response.
The server MUST write the session terminal's output to the stdout stream.
The server MAY write its own diagnostics about the session to the stderr stream.

The server MUST treat every byte the client sends on the session stream after the [opening line](wire.md#opening-line) as stdin for the session's job.

The server MUST NOT write any other frame on the session stream between the handshake response and the [exit frame](#session-end).

## Session startup

The server MUST register a session under its `session_id` before it writes the handshake response carrying that identifier.
The session MUST stay registered while its shell starts, which can include running the shell's script, pulling its image and creating its network.

From the time the client holds the identifier, the session MUST appear in [`/shells/list`](#listing-sessions), and [`/shells/stop`](#stopping-a-session) MUST end it without waiting for the shell to start.
A [`/shells/resize`](#resizing-a-terminal) received before the terminal exists MUST take effect as soon as the terminal exists.

A session stopped before its job runs MUST end without the job having started, and the server MUST remove every container and network the session had created.
A session stopped while the shell's script runs MUST end only once the script has stopped, so that the script creates nothing after the session has ended.

A session that fails after its handshake response MUST end with an `exit_code` of `-1`.
Such a failure includes the shell's script failing, before or after its attachment ends, the script calling `shell.error`, the image failing to pull, the session's [ID range](../runtime/actuation.md#id-range) failing to be allocated or published, a [user namespace facility](../runtime/actuation.md#user-namespace-facilities) being missing or not established, the job mounting a volume whose storage cannot be [mounted through an ID mapping](../runtime/actuation.md#volume-mounts) or whose storage's filesystem cannot be established, and the job failing to start.
The server MUST write the reason for such a failure to the stderr stream before closing it.
A reason for a volume that cannot be mounted MUST name the volume's mount point and its storage, and, where the storage cannot be mounted through an ID mapping, the type of filesystem it is on.

## Session end

A session's [attachment](../language/action.md#shell-control) to its job ends when any of the following occurs:

- the session's job exits;
- the client finishes its sending side of the session stream;
- the stdout stream cannot be written;
- the connection is lost;
- an operator stops the session with `/shells/stop`;
- the app whose shell the session runs leaves `Installed`.

When the attachment ends, the server MUST terminate the job if it is still running, and MUST finish the stdout stream.
The shell's script then runs on until it returns, and the session ends when it does.
A session an operator stops MUST end only once the script has stopped, whether the attachment has ended or not.
When an app leaves `Installed`, the server MUST stop every session on the app's shells as `/shells/stop` does.

When a session ends, the server MUST write the exit frame `{ "exit_code": <integer> }` to the session stream and then finish its sending side of the session stream.
The server MUST finish the stderr stream when the session ends.

Where the job ended, `exit_code` MUST be its exit status, as [`Executed`](../language/rt.md#executed) defines exit statuses.
An `exit_code` of `-1` MUST mean only that the session failed, as [session startup](#session-startup) specifies.

However the session ends, the server MUST terminate the session's job and remove the network created for it, including when the stdin sent with the request could not be delivered to the job.
The runtime MUST clean up resources created within the session as [shell resources](../runtime/operations.md#shell-sessions) specifies.

## Session events

When the server has written a session's handshake response, it MUST emit a `ShellStarted` [event](events.md#session-events).
Every session that emitted `ShellStarted` MUST emit a `ShellExited` event when it ends, including a session that ends before its job has started.

## Resizing a terminal

`/shells/resize` changes a running session's terminal dimensions.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `session_id` | string | yes | the session's identifier |
| `rows` | integer, 0 to 65535 | yes | the terminal's height in rows |
| `cols` | integer, 0 to 65535 | yes | the terminal's width in columns |

On success the result is `{}`.
The server MUST reject a `session_id` that is not a UUID with `requirements_invalid`.
The server MUST reject a `session_id` that names no registered session with `not_found`.

## Listing sessions

`/shells/list` lists the registered shell sessions.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | no | restricts the list to that app's sessions |

The result is `{ "shells": [ ... ] }`, an array of shell records.
Without `app` the server MUST list every registered session on the host.

| member | type | meaning |
| --- | --- | --- |
| `session_id` | string | the session's identifier |
| `app` | string | the app the session belongs to, `"_volumes"` for a [volume shell](#volume-shells), or a Postgres cluster's key for a [database shell](#database-shells) |
| `name` | string | the shell's name, or for a volume shell its mounts' display names |
| `opened_at` | string | when the session was opened, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |
| `actor` | object | the [actor](wire.md#actor-attribution) the opening request is attributed to |

## Stopping a session

`/shells/stop` ends a registered session.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `session_id` | string | yes | the session's identifier |

On success the result is `{}`.
The server MUST let any operator stop any session, whichever connection opened it.
The server MUST reject a `session_id` that is not a UUID with `requirements_invalid`.
The server MUST reject a `session_id` that names no registered session with `not_found`.
A stopped session MUST end as [session end](#session-end) specifies.

## Concurrency

The server MUST allow shell sessions to run concurrently with lifecycle operations and with other shell sessions.

## Volume shells

`/volumes/shell` opens a shell session in a container with one or more volumes mounted, on a new session stream framed as for `/shells/start`.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `volumes` | array of [volume references](volumes.md#volume-reference) | yes | the volumes to mount; a reference of any kind |
| `rows` | integer, 0 to 65535 | yes | the terminal's initial height in rows |
| `cols` | integer, 0 to 65535 | yes | the terminal's initial width in columns |
| `read_only` | boolean | no, default `false` | when `true`, every volume is mounted read-only |

The server MUST reject an empty `volumes` with `requirements_invalid`.
The server MUST reject a request referencing a volume that does not exist, or whose storage does not exist, with `not_found`.
The server MUST reject a request referencing a volume whose storage cannot be [mounted through an ID mapping](../runtime/actuation.md#volume-mounts) with `requirements_invalid`, naming the volume and the type of filesystem its storage is on.
If the server cannot establish whether a volume's storage can be mounted that way, it MUST answer with `internal` in place of the handshake response, saying so.
If the server cannot prepare the volume shell's image, network or [ID range](../runtime/actuation.md#id-range), it MUST answer with `internal` in place of the handshake response.
While a [user namespace facility](../runtime/actuation.md#user-namespace-facilities) is missing or cannot be established, the server MUST answer with `internal` in place of the handshake response, naming the facility and whether it is missing or could not be established.

The server MUST mount each volume at `/mnt/<display name>`.
A site volume's display name is its `name`.
An app volume's display name is `<app>.<volume>`.
A held volume's display name is `held-<app>-<volume>`, naming the app and volume it was held from, or `held-<id>` where those are unknown.
Before use, the server MUST replace each character of a display name that is not an ASCII letter, ASCII digit, `-` or `.` with `_`, and then remove leading and trailing `-` and `.` characters.
The server MUST reject a request in which two volumes' display names are the same once replaced and trimmed this way, with `requirements_invalid`.

The server MUST mount a snapshot site volume read-only.
The server MUST mount every other volume read-write unless `read_only` is `true`.
The session's working directory SHOULD be the mount point when one volume is mounted, and `/mnt` when several are.

A volume shell is a shell session in every other respect: its handshake response, streams, startup, end, `ShellStarted` and `ShellExited` events, listing, resizing and stopping are as for an app shell.
The server MUST register a volume shell under the app name `"_volumes"`, which no app can hold, with the display names of its mounts joined by `", "` as its name.
A volume shell's `ShellStarted` event MUST carry `app` `"_volumes"` and the name it is registered under.

### Volume shell privileges

The root user in a volume shell MUST be able to read and traverse every file on a mounted volume whose owner and group fall within IDs 0 to 65535.
On a volume mounted read-write, the root user MUST also be able to modify every such file, change its mode, and change its owner and group to any IDs within that range.

> [!NOTE]
> Workload containers drop every Linux capability by default, which leaves root inside them subject to file permission checks.
> A volume shell restores `CAP_DAC_OVERRIDE`, `CAP_DAC_READ_SEARCH`, `CAP_CHOWN` and `CAP_FOWNER`; without them root cannot enter a directory such as a database's `0700` data directory owned by another user.
> The shell's container runs in a [user namespace](../runtime/actuation.md#user-namespaces) like any other, so those capabilities reach the files whose IDs that namespace maps.
> A file owned by an ID outside 0 to 65535 appears as owned by an unmapped user, as for any container's [volume mounts](../runtime/actuation.md#volume-mounts), and cannot be repaired from a volume shell.

### Volume shell image

The volume shell's image MUST provide an interactive shell, terminal text editors, file-transfer and archive utilities, and a pager.
The server MAY build the image on the host when it is first needed rather than pull it from a registry.

## Database shells

`/postgres/shell` opens a shell session running a PostgreSQL client connected to a [Postgres cluster](../overview.md#postgres-cluster), on a new session stream framed as for `/shells/start`.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `cluster` | string | yes | the cluster's name |
| `app` | string | no | with `database`, the app whose Postgres database to connect to |
| `database` | string | no | with `app`, the Postgres database to connect to |
| `role` | string | yes | `superuser`, or `owner` for the Postgres database's owner role |
| `client` | string | no, default `bestool-psql` | `bestool-psql` or `psql` |
| `rows` | integer, 0 to 65535 | yes | the terminal's initial height in rows |
| `cols` | integer, 0 to 65535 | yes | the terminal's initial width in columns |

The server MUST reject a request carrying only one of `app` and `database`, or carrying `role` `owner` without them, with `requirements_invalid`.
The server MUST reject a request naming a Postgres database that is not mapped to `cluster` with `requirements_invalid`.
The server MUST reject a request with `requirements_invalid` while the cluster is not running.

The session MUST connect to the named Postgres database's database, or, where none is named, to the cluster's `postgres` database, as the chosen role.

A `psql` session MUST run PostgreSQL's own interactive client.
A `bestool-psql` session MUST run bestool's PostgreSQL client.
A `bestool-psql` session MUST start read-only, and MUST let the operator turn on write mode only on naming an over-the-shoulder supervisor, as bestool's client does.

### Database shell audit

A `bestool-psql` session MUST record every statement it runs into the runtime's database shell audit, a directory in the [data directory](../runtime/actuation.md#data-directory) in the format of bestool's PostgreSQL client audit log, readable by the runtime's user alone.
Each record MUST name the [actor](wire.md#actor-attribution) who opened the session where bestool's format names the operating-system user, and the role the session connects as.
A statement MUST run whether or not its record could be written, and records that could not be written are kept and written later, or accounted for as lost, as bestool's client does.

> [!NOTE]
> A `psql` session has neither the read-only start nor the statement audit, which is why a client's safety mode for a superuser `psql` session is its highest; its opening and end are in the audit log as any shell's are.
The runtime MUST back up the database shell audit as [BKP](../runtime/backups.md#database-shell-audit) specifies.

### Database shell sessions

A database shell is a shell session in every other respect: its handshake response, streams, startup, end, `ShellStarted` and `ShellExited` events, listing, resizing and stopping are as for an app shell.
The server MUST register a database shell under the app name that is the cluster's [key](../runtime/postgres/clusters.md#cluster-key), with the client, the role and the database name joined as `<client> <role>@<database name>` as its name, the database name being `postgres` where no Postgres database is named.

The server MUST stop every database shell on a cluster, as `/shells/stop` does, when the cluster is deleted, restarted or stopped for an upgrade, and every database shell connected to a Postgres database when that database is held.
